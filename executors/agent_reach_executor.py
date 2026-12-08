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
  - hex           -> local on-device transcription (Parakeet/Whisper,
                     no API key) + recorded-meeting search; used as the
                     offline fallback inside `transcribe`

Requires: agent-reach on PATH (uv tool), yt-dlp for YouTube,
          Groq/OpenAI key for `transcribe` (`agent-reach configure groq-key ...`),
          hex CLI (anomalyco/hex) optional for local transcription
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


def _resolve_hex() -> Optional[str]:
    """hex CLI: PATH first, then the per-user Windows install location."""
    env = os.getenv("HEX_BIN")
    if env and os.path.isfile(env):
        return env
    found = _resolve("hex")
    if found:
        return found
    if os.name == "nt":
        appdata = os.getenv("APPDATA", "")
        for name in ("hex.exe", "hex.com"):
            cand = os.path.join(appdata, "hex", "bin", name)
            if os.path.isfile(cand):
                return cand
    return None


class AgentReachExecutor:
    def __init__(self):
        self._reach = _resolve("agent-reach")
        self._ytdlp = _resolve("yt-dlp")
        self._bili = _resolve("bili")
        self._hex = _resolve_hex()

    # ── availability ──────────────────────────────────────────────────

    def is_available(self) -> bool:
        return self._reach is not None

    def has_hex(self) -> bool:
        return self._hex is not None

    def doctor(self) -> dict:
        return self._run([self._reach, "doctor"], timeout=90) \
            if self._reach else {"ok": False, "error": "agent-reach not found"}

    def status(self) -> str:
        parts = []
        parts.append(f"agent-reach={'yes' if self._reach else 'no'}")
        parts.append(f"yt-dlp={'yes' if self._ytdlp else 'no'}")
        parts.append(f"bili={'yes' if self._bili else 'no'}")
        parts.append(f"hex={'yes' if self._hex else 'no'}")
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

    _LOCAL_PATH_RE = re.compile(r"^([A-Za-z]:[\\/]|/|\./|\.\./|~[\\/])")

    def transcribe(self, source: str, output: str = "",
                   provider: str = "auto") -> tuple[bool, str]:
        """
        Transcribe a media URL or local audio file.

        Chain:
          - local file  -> hex (local Parakeet, no key) -> agent-reach (Groq/OpenAI)
          - URL         -> agent-reach (cloud, needs key) -> yt-dlp audio -> hex
        """
        if not re.match(r"^(https?://|[A-Za-z]:[\\/]|/|\./|\.\./|~[\\/])", source or ""):
            return False, "source must be a URL or file path"
        is_local = bool(self._LOCAL_PATH_RE.match(source)) and \
            os.path.isfile(os.path.expanduser(source))

        if is_local and self._hex:
            ok, text = self._hex_transcribe_file(
                os.path.expanduser(source), provider)
            if ok:
                return True, text
            logger.info("hex transcribe failed, trying agent-reach: %s", text)

        if self._reach:
            with tempfile.TemporaryDirectory() as td:
                out_file = output or os.path.join(td, "transcript.txt")
                env = self._run(
                    [self._reach, "transcribe", source,
                     "--provider", provider, "-o", out_file],
                    timeout=TRANSCRIBE_TIMEOUT)
                if env.get("ok"):
                    text = ""
                    if os.path.isfile(out_file):
                        with open(out_file, encoding="utf-8",
                                  errors="replace") as f:
                            text = f.read()
                    text = (text or env.get("stdout", "")).strip()
                    if text:
                        return True, text
                reach_err = env.get("error", "transcribe failed")[:300]
            if is_local:
                return False, reach_err
        else:
            reach_err = "agent-reach not installed"

        # URL (or local file hex failed on): pull audio with yt-dlp, hex it
        if self._hex and self._ytdlp and not is_local:
            with tempfile.TemporaryDirectory() as td:
                audio = os.path.join(td, "audio")
                dl = self._run(
                    [self._ytdlp, "-x", "--audio-format", "wav",
                     "--no-playlist", "-o", audio, source],
                    timeout=TRANSCRIBE_TIMEOUT)
                files = [f for f in os.listdir(td)
                         if f.lower().endswith((".wav", ".mp3", ".m4a",
                                                ".ogg", ".opus",
                                                ".flac", ".webm"))]
                if files:
                    ok, text = self._hex_transcribe_file(
                        os.path.join(td, sorted(files)[0]), provider)
                    if ok:
                        return True, text
                    reach_err = f"{reach_err}; hex: {text[:150]}"
                elif not dl.get("ok"):
                    reach_err = f"{reach_err}; yt-dlp: " \
                        f"{dl.get('error', '')[:150]}"
        return False, reach_err[:400]

    # ── hex (local dictation ASR + meetings) ───────────────────────────

    def _hex_transcribe_file(self, path: str,
                             provider: str = "auto") -> tuple[bool, str]:
        """`hex transcribe <file>` -> (ok, text). Auto-installs the default
        model once if missing."""
        env = self._run([self._hex, "transcribe", path],
                        timeout=TRANSCRIBE_TIMEOUT)
        out = (env.get("stdout") or "").strip()
        if env.get("ok") and out:
            return True, out
        err = env.get("error") or env.get("stderr") or "hex transcribe failed"
        if "isn't downloaded" in err or "not downloaded" in err:
            inst = self._run([self._hex, "model", "install",
                              "parakeet_unified_en"], timeout=900)
            if inst.get("ok") or "already" in (inst.get("stdout") or ""):
                env = self._run([self._hex, "transcribe", path],
                                timeout=TRANSCRIBE_TIMEOUT)
                out = (env.get("stdout") or "").strip()
                if env.get("ok") and out:
                    return True, out
                err = env.get("error") or "hex transcribe failed after install"
        return False, err[:300]

    def hex_status(self) -> tuple[bool, str]:
        """`hex status --json` (works whether or not the app is running)."""
        if not self._hex:
            return False, "hex not installed"
        env = self._run([self._hex, "status", "--json"], timeout=15)
        out = env.get("stdout") or ""
        # `hex status` exits nonzero when the app isn't running, but the
        # JSON reply itself is a valid status report — treat it as success.
        ok = env.get("ok", False) or '"version"' in out
        return ok, (out or env.get("error") or "")[:500]

    def hex_dictation(self, action: str = "toggle", raw: bool = False,
                      as_text: bool = False) -> tuple[bool, str]:
        """
        Drive Hex's hold-key dictation (`hex dictation <action>`).
        Hex records, transcribes with streaming Parakeet, and pastes into
        the focused field — JARVIS's push-to-talk path with a better ASR.
        `as_text` (stop only) prints the transcript instead of pasting.
        """
        action = (action or "toggle").lower()
        if action not in ("start", "stop", "toggle", "cancel"):
            return False, f"bad dictation action: {action}"
        if not self._hex:
            return False, "hex not installed"

        def _cmd() -> list[str]:
            cmd = [self._hex, "dictation", action]
            if raw:
                cmd.append("--raw")
            if as_text and action == "stop":
                cmd.append("--print")
            return cmd

        env = self._run(_cmd(), timeout=120)
        out = (env.get("stdout") or "").strip()
        err = env.get("error") or env.get("stderr") or ""
        # dictation needs the running app — start it once and retry
        if not env.get("ok") and ("not running" in err.lower()
                                  or "isn't running" in err.lower()):
            self._run([self._hex, "start"], timeout=60)
            env = self._run(_cmd(), timeout=120)
            out = (env.get("stdout") or "").strip()
            err = env.get("error") or env.get("stderr") or ""
        if not env.get("ok"):
            return False, (err or out or "dictation failed")[:300]
        return True, out or f"dictation {action} ok"

    def hex_meetings(self, query: str = "", limit: int = 5) -> tuple[bool, str]:
        """Search recorded meeting transcripts (hex meetings search/list)."""
        if not self._hex:
            return False, "hex not installed"
        if query:
            cmd = [self._hex, "meetings", "search", query]
        else:
            cmd = [self._hex, "meetings", "list"]
        env = self._run(cmd, timeout=30)
        out = (env.get("stdout") or "").strip()
        if not env.get("ok"):
            return False, (env.get("error") or "meetings failed")[:300]
        if query and limit and len(out) > 6000:
            out = out[:6000] + "\n…[truncated]"
        return True, out or "(no meetings)"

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
