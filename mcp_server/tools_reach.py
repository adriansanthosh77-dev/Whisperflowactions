"""
tools_reach.py — agent-reach media transcription & platform reading tools.

Backed by agent-reach + yt-dlp + bili-cli + Jina Reader. Covers what the
desktop (agent-desktop) and web (opencli) tools can't: transcribing video/
podcast audio, YouTube/Bilibili metadata & subtitles, cross-platform reads.
Requires: agent-reach, yt-dlp on PATH; Groq/OpenAI key for transcribe.
"""
import logging
from typing import Optional

logger = logging.getLogger(__name__)


def _reach():
    from executors.agent_reach_executor import get_agent_reach
    return get_agent_reach()


def register_reach_tools(mcp):
    R = _reach()

    @mcp.tool(name="reach_status")
    def reach_status() -> str:
        """Check agent-reach, yt-dlp and bili-cli availability."""
        if not R.is_available():
            return "[FAIL] agent-reach not installed (uv tool install agent-reach)"
        return f"[OK] {R.status()}"

    @mcp.tool(name="reach_transcribe")
    def reach_transcribe(source: str) -> str:
        """Transcribe audio/video to text via Whisper (Groq, OpenAI fallback).
        Args:
            source: Public http(s) media URL or local audio/video file path.
        """
        ok, msg = R.transcribe(source)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:3000]}"

    @mcp.tool(name="reach_video_info")
    def reach_video_info(url: str) -> str:
        """Get metadata (title, uploader, duration, description, subtitle
        availability) for a YouTube or yt-dlp-supported video URL.
        Args:
            url: Video page URL.
        """
        ok, info = R.video_info(url)
        if not ok:
            return f"[FAIL] {info.get('error', 'failed')}"
        lines = [f"[OK] {info.get('title')}",
                 f"channel: {info.get('uploader')}  duration: {info.get('duration')}s",
                 f"url: {info.get('url')}",
                 f"subtitles: {info.get('subtitle_langs') or 'none'}",
                 f"auto-captions: {'yes' if info.get('has_auto_captions') else 'no'}",
                 "", (info.get("description") or "")[:1500]]
        return "\n".join(lines)

    @mcp.tool(name="reach_subtitles")
    def reach_subtitles(url: str, langs: str = "en,zh-Hans,zh") -> str:
        """Fetch a video's subtitles/transcript as plain text.
        Args:
            url: Video page URL (YouTube etc.).
            langs: Comma-separated language preference.
        """
        ok, msg = R.subtitles(url, langs=langs)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:3000]}"

    @mcp.tool(name="reach_read_url")
    def reach_read_url(url: str) -> str:
        """Read any web page as clean markdown via Jina Reader.
        Args:
            url: http(s) URL to read.
        """
        ok, msg = R.read_url(url)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:3000]}"

    @mcp.tool(name="reach_bili_search")
    def reach_bili_search(query: str, count: int = 5) -> str:
        """Search Bilibili videos via bili-cli.
        Args:
            query: Search terms.
            count: Max results.
        """
        ok, msg = R.bili_search(query, count=count)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:3000]}"

    @mcp.tool(name="reach_bili_info")
    def reach_bili_info(bvid: str) -> str:
        """Get Bilibili video details by BV id (e.g. BV1xx411c7mD).
        Args:
            bvid: Bilibili video id.
        """
        ok, msg = R.bili_info(bvid)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:2000]}"

    @mcp.tool(name="hex_status")
    def hex_status() -> str:
        """Check the Hex dictation app's status (local ASR backend)."""
        ok, msg = R.hex_status()
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="hex_meetings")
    def hex_meetings(query: Optional[str] = None) -> str:
        """Search or list meetings recorded by the Hex dictation app.
        Args:
            query: Optional search terms; omit to list recent meetings.
        """
        ok, msg = R.hex_meetings(query or "")
        return f"[{'OK' if ok else 'FAIL'}] {msg[:3000]}"

    @mcp.tool(name="hex_dictation")
    def hex_dictation(action: str = "toggle", raw: bool = False,
                      as_text: bool = False) -> str:
        """Control Hex dictation (push-to-talk via streaming Parakeet).
        Starts Hex if it isn't running. `stop` transcribes and pastes into
        the focused field; as_text returns the transcript instead.
        Args:
            action: start | stop | toggle | cancel
            raw: Skip Hex's per-app Output processing steps.
            as_text: With stop, print transcript instead of pasting.
        """
        ok, msg = R.hex_dictation(action, raw=raw, as_text=as_text)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:2000]}"

    logger.info("Registered 9 reach tools (agent-reach + hex)")
