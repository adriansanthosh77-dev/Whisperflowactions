"""
agent_reach_executor.py - Media transcription & platform reading via
agent-reach (https://github.com/Panniantong/Agent-Reach) and its backends.

agent-reach is a router/skill layer; the actual work is done by:
  - `agent-reach transcribe <url|file>`  -> Whisper via Groq/OpenAI
  - yt-dlp                              -> YouTube metadata, subtitles, comments
  - bili (bili-cli)                     -> Bilibili search/details/audio
  - Jina Reader (r.jina.ai)             -> arbitrary web page -> markdown
  - mcporter/exa                        -> web search

Division of labor across JARVIS's three CLI backends:
  - agent-desktop -> OS windows & native app UI (accessibility tree)
  - opencli       -> inside web pages of the real browser (DOM)
  - agent-reach   -> media transcription + cross-platform reading
                     (YouTube/B站/podcasts/RSS/V2EX/Xueqiu/web)

Requires: agent-reach on PATH (uv tool), yt-dlp for YouTube,
          Groq/OpenAI key for `transcribe` (`agent-reach configure groq-key ...`)
"""

import json
import logging
import os
import re
import shutil
import subprocess
import tempfile
from typing import Any, Optional

logger = logging.getLogger(__name__)

DEFAULT_TIMEOUT = 60
TRANSCRIBE_TIMEOUT = 300  # media download + Whisper can be slow


def _resolve(name: str) -> Optional[str]:
    env = os.getenv(f"{name.upper().replace('-', '_')}_BIN")
    if env and (os.path.isfile(env) or shutil.which(env)):
        return env
    for cand in (name, f"{name}.cmd", f"{name}.exe"):
        path = shutil.which(cand)
        if path:
            return path
    return None


def _needs_shell(path: str) -> bool:
    return path and path.lower().endswith((".cmd", ".bat"))


class AgentReachExecutor:
    def __init__(self):
        self._reach = _resolve("agent-reach")
        self._ytdlp = _resolve("yt-dlp")
        self._bili = _resolve("bili")

    # ── availability ──────────────────────────────────────────────────

    def is_available(self) -> bool:
        return self._reach is not None

    def doctor(self) -> dict:
        return self._run([self._reach, "doctor"], timeout=90) \
            if self._reach else {"ok": False, "error": "agent-reach not found"}

    def status(self) -> str:
        parts = []
        parts.append(f"agent-reach={'yes' if self._reach else 'no'}")
        parts.append(f"yt-dlp={'yes' if self._ytdlp else 'no'}")
        parts.append(f"bili={'yes' if self._bili else 'no'}")
        return ", ".join(parts)

    # ── core runner ───────────────────────────────────────────────────

    def _run(self, cmd: list[str], timeout: int = DEFAULT_TIMEOUT,
             cwd: Optional[str] = None) -> dict:
        env_vars = {**os.environ, "PYTHONIOENCODING": "utf-8"}
        try:
            proc = subprocess.run(
                cmd, capture_output=True, text=True,
                encoding="utf-8", errors="replace",
                timeout=timeout, cwd=cwd, env=env_vars,
            )
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": f"timed out after {timeout}s"}
        except Exception as e:
            return {"ok": False, "error": str(e)}
        out = (proc.stdout or "").strip()
        err = (proc.stderr or "").strip()
        if proc.returncode != 0 and not out:
            return {"ok": False, "error": (err or out or "command failed")[:400]}
        return {"ok": proc.returncode == 0, "stdout": out, "stderr": err}

    # ── transcription ─────────────────────────────────────────────────

    def transcribe(self, source: str, output: str = "",
                   provider: str = "auto") -> tuple[bool, str]:
        """
        Transcribe a media URL or local audio file via agent-reach
        (Whisper on Groq, falling back to OpenAI). Needs a configured key.
        """
        if not self._reach:
            return False, "agent-reach not installed"
        if not re.match(r"^(https?://|[A-Za-z]:[\\/]|/|\./|\.\./)", source or ""):
            return False, "source must be a URL or file path"
        with tempfile.TemporaryDirectory() as td:
            out_file = output or os.path.join(td, "transcript.txt")
            env = self._run(
                [self._reach, "transcribe", source,
                 "--provider", provider, "-o", out_file],
                timeout=TRANSCRIBE_TIMEOUT)
            if not env.get("ok"):
                return False, env.get("error", "transcribe failed")[:300]
            text = ""
            if os.path.isfile(out_file):
                with open(out_file, encoding="utf-8", errors="replace") as f:
                    text = f.read()
            if not text:
                text = env.get("stdout", "")
            text = text.strip()
            if not text:
                return False, "transcription produced no text"
            return True, text

    # ── YouTube via yt-dlp ─────────────────────────────────────────────

    _YOUTUBE_RE = re.compile(r"(?:youtube\.com|youtu\.be)", re.I)

    def is_youtube(self, url: str) -> bool:
        return bool(self._YOUTUBE_RE.search(url or ""))

    def video_info(self, url: str) -> tuple[bool, dict]:
        """Metadata for a YouTube (or other yt-dlp-supported) URL."""
        if not self._ytdlp:
            return False, {"error": "yt-dlp not installed"}
        env = self._run(
            [self._ytdlp, "--dump-json", "--no-playlist", url],
            timeout=45)
        if not env.get("ok"):
            return False, {"error": env.get("error", "yt-dlp failed")[:300]}
        try:
            info = json.loads(env["stdout"])
        except json.JSONDecodeError:
            return False, {"error": "unparseable yt-dlp output"}
        subs = list((info.get("subtitles") or {}).keys())
        auto = list((info.get("automatic_captions") or {}).keys())
        return True, {
            "title": info.get("title"),
            "uploader": info.get("uploader"),
            "duration": info.get("duration"),
            "url": info.get("webpage_url"),
            "description": (info.get("description") or "")[:2000],
            "has_subtitles": bool(subs),
            "subtitle_langs": subs[:10],
            "has_auto_captions": bool(auto),
        }

    def subtitles(self, url: str, langs: str = "en,zh-Hans,zh",
                  max_chars: int = 12000) -> tuple[bool, str]:
        """
        Download subtitles (manual preferred, auto-generated fallback) for a
        video URL and return plain text. Returns (ok, transcript_or_error).
        """
        if not self._ytdlp:
            return False, "yt-dlp not installed"
        with tempfile.TemporaryDirectory() as td:
            # try manual subs first, then auto
            for sub_flag in (["--write-sub"], ["--write-auto-sub"]):
                out_tmpl = os.path.join(td, "vid")
                env = self._run(
                    [self._ytdlp, "--skip-download",
                     "--sub-lang", langs, "--sub-format", "vtt",
                     *sub_flag, "-o", out_tmpl, url],
                    timeout=90)
                if not env.get("ok"):
                    continue
                vtts = [f for f in os.listdir(td) if f.endswith(".vtt")]
                if not vtts:
                    continue
                text = self._vtt_to_text(os.path.join(td, vtts[0]))
                if text:
                    if len(text) > max_chars:
                        text = text[:max_chars] + "\n…[truncated]"
                    return True, text
            return False, "no subtitles available for this video/language"

    @staticmethod
    def _vtt_to_text(path: str) -> str:
        """Strip VTT timestamps/tags -> readable transcript text."""
        lines = []
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                for line in f:
                    line = line.strip()
                    if not line or line.startswith(("WEBVTT", "Kind:", "Language:",
                                                     "NOTE")):
                        continue
                    if re.match(r"^\d{2}:\d{2}", line) or " --> " in line:
                        continue
                    line = re.sub(r"<[^>]+>", "", line)
                    if line and (not lines or lines[-1] != line):
                        lines.append(line)
        except OSError:
            return ""
        return "\n".join(lines)

    # ── Bilibili via bili-cli ──────────────────────────────────────────

    def bili_search(self, query: str, count: int = 5) -> tuple[bool, str]:
        if not self._bili:
            return False, "bili-cli not installed"
        env = self._run([self._bili, "search", query, "--type", "video",
                         "-n", str(count)], timeout=45)
        if not env.get("ok"):
            return False, env.get("error", "bili search failed")[:300]
        return True, env.get("stdout", "")[:4000]

    def bili_info(self, bvid: str) -> tuple[bool, str]:
        if not self._bili:
            return False, "bili-cli not installed"
        env = self._run([self._bili, "video", bvid], timeout=45)
        if not env.get("ok"):
            return False, env.get("error", "bili video failed")[:300]
        return True, env.get("stdout", "")[:3000]

    # ── generic web via Jina Reader ────────────────────────────────────

    def read_url(self, url: str, max_chars: int = 8000) -> tuple[bool, str]:
        """Fetch any page as clean markdown via r.jina.ai."""
        if not re.match(r"^https?://", url or ""):
            return False, "need an http(s) URL"
        env = self._run(
            ["curl", "-s", "--max-time", "30", f"https://r.jina.ai/{url}"],
            timeout=45)
        text = (env.get("stdout") or "").strip()
        if not env.get("ok") or not text or len(text) < 40:
            return False, (env.get("error") or "empty reader response")[:200]
        if len(text) > max_chars:
            text = text[:max_chars] + "\n…[truncated]"
        return True, text


_reach: Optional[AgentReachExecutor] = None


def get_agent_reach() -> AgentReachExecutor:
    global _reach
    if _reach is None:
        _reach = AgentReachExecutor()
    return _reach
