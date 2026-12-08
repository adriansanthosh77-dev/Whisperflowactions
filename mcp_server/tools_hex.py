"""
tools_hex.py — bridge to Hex's built-in `hex mcp` stdio server.

Spawns `hex mcp` (read-only meetings API: list/show/chapters/search with
BM25) as a subprocess MCP server on a dedicated thread, then proxies each
of its tools into the JARVIS MCP server as `hex_<name>` tools.

Requires: hex CLI (anomalyco/hex). If absent or the bridge fails to
start, registration is skipped silently — the hex_* CLI ops in
tools_reach.py still work.
"""
import asyncio
import json
import logging
import threading
from typing import Optional

logger = logging.getLogger(__name__)

_session = None          # mcp.ClientSession for the `hex mcp` subprocess
_loop: Optional[asyncio.AbstractEventLoop] = None
_ready = threading.Event()


def _hex_path() -> Optional[str]:
    from executors.agent_reach_executor import _resolve_hex
    return _resolve_hex()


async def _bridge_main(hex_path: str) -> None:
    """Keep a `hex mcp` stdio session alive forever on this loop."""
    global _session
    from mcp import ClientSession, StdioServerParameters
    from mcp.client.stdio import stdio_client

    params = StdioServerParameters(command=hex_path, args=["mcp"])
    async with stdio_client(params) as (read, write):
        async with ClientSession(read, write) as session:
            await session.initialize()
            _session = session
            _ready.set()
            logger.info("hex mcp bridge connected")
            await asyncio.Event().wait()  # serve until process exit


def _ensure_bridge(hex_path: str) -> None:
    global _loop
    if _ready.is_set():
        return

    def _run() -> None:
        global _loop
        loop = asyncio.new_event_loop()
        _loop = loop
        asyncio.set_event_loop(loop)
        try:
            loop.run_until_complete(_bridge_main(hex_path))
        except Exception as e:
            logger.warning("hex mcp bridge died: %s", e)

    threading.Thread(target=_run, daemon=True,
                     name="hex-mcp-bridge").start()


def _call(tool: str, args: dict, timeout: int = 60) -> str:
    """Forward a tool call to the hex mcp session from any thread."""
    if _session is None or _loop is None:
        return "[FAIL] hex mcp bridge not connected"
    try:
        fut = asyncio.run_coroutine_threadsafe(
            _session.call_tool(tool, args), _loop)
        res = fut.result(timeout=timeout)
    except Exception as e:
        return f"[FAIL] hex mcp call failed: {e}"
    parts = []
    for item in getattr(res, "content", []) or []:
        text = getattr(item, "text", None)
        if text:
            parts.append(text)
    out = "\n".join(parts).strip() or "(empty result)"
    if getattr(res, "isError", False):
        return f"[FAIL] {out[:2000]}"
    return f"[OK] {out[:4000]}"


def _list_remote_tools(timeout: int = 20) -> list:
    if _session is None or _loop is None:
        return []
    try:
        fut = asyncio.run_coroutine_threadsafe(
            _session.list_tools(), _loop)
        return list(fut.result(timeout=timeout).tools)
    except Exception as e:
        logger.warning("hex mcp list_tools failed: %s", e)
        return []


def register_hex_mcp_tools(mcp) -> int:
    """Spawn `hex mcp` and proxy its read-only meeting tools in."""
    hex_path = _hex_path()
    if not hex_path:
        logger.info("hex not installed — skipping hex mcp bridge")
        return 0
    _ensure_bridge(hex_path)
    if not _ready.wait(timeout=20):
        logger.warning("hex mcp bridge did not connect in 20s — skipping")
        return 0

    remote = _list_remote_tools()
    if not remote:
        logger.warning("hex mcp exposed no tools")
        return 0

    count = 0
    for t in remote:
        name = t.name
        desc = (getattr(t, "description", "") or "")[:400]
        schema = json.dumps(getattr(t, "inputSchema", {}) or {})[:400]

        def _make(nm: str, ds: str, sch: str):
            @mcp.tool(
                name=f"hex_{nm}",
                description=(f"{ds}\n\nInput schema: {sch}"[:900]),
            )
            def _proxied(**kwargs):
                return _call(nm, kwargs)
            return _proxied

        _make(name, desc, schema)
        count += 1
    logger.info("Registered %d hex mcp tools (via `hex mcp`)", count)
    return count
