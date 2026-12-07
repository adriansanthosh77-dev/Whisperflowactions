"""
tools_web.py — opencli in-page web automation tools for MCP clients.

Drives the user's real browser through the opencli daemon + extension at the
DOM level: indexed elements, semantic locators, JS eval, markdown extraction,
and tab management. Use for anything INSIDE a web page; use desktop_* tools
(agent-desktop) for windows, native apps, and browser chrome.
Requires: npm install -g @jackwener/opencli + `opencli doctor` green.
"""
import json
import logging
from typing import Optional

logger = logging.getLogger(__name__)


def _web():
    from executors.opencli_executor import get_opencli
    return get_opencli()


def register_web_tools(mcp):
    W = _web()

    @mcp.tool(name="web_status")
    def web_status() -> str:
        """Check opencli availability and browser-bridge connectivity."""
        if not W.is_available():
            return "[FAIL] opencli not installed. Run: npm install -g @jackwener/opencli"
        env = W.status()
        return f"[{'OK' if W._ok(env) else 'FAIL'}] {W._msg(env)}"

    @mcp.tool(name="web_open")
    def web_open(url: str, new_tab: bool = False) -> str:
        """Open a URL in the user's browser via opencli.
        Args:
            url: URL or domain to open.
            new_tab: Open in a new tab instead of the bound tab.
        """
        ok, msg = W.open_url(url, new_tab=new_tab)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_state")
    def web_state() -> str:
        """List interactive elements on the current page with [N] indices."""
        ok, msg = W.state()
        return f"[{'OK' if ok else 'FAIL'}] {msg[:4000] if ok else msg}"

    @mcp.tool(name="web_find")
    def web_find(query: str, css: str = "") -> str:
        """Find DOM elements by CSS selector or accessible name.
        Args:
            query: Text/name to match (used as --name).
            css: Optional CSS selector instead.
        """
        ok, res = W.find(css=css, name="" if css else query)
        if not ok:
            return f"[FAIL] {res}"
        entries = (res or {}).get("entries") if isinstance(res, dict) else res
        n = (res or {}).get("matches_n") if isinstance(res, dict) else len(entries or [])
        lines = [f"[OK] {n} match(es):"]
        for e in (entries or [])[:15]:
            if isinstance(e, dict):
                lines.append(f"- {e.get('tag', '')} '{str(e.get('text') or e.get('name') or '')[:50]}' "
                             f"{e.get('selector', '')}")
            else:
                lines.append(f"- {str(e)[:80]}")
        return "\n".join(lines)

    @mcp.tool(name="web_click")
    def web_click(target: str = "", name: str = "", role: str = "",
                  text: str = "") -> str:
        """Click an element on the current page.
        Args:
            target: Element index (from web_state/web_find) or CSS selector.
            name: Accessible-name substring locator.
            role: Role filter (button, link, textbox...).
            text: Visible-text substring locator.
        """
        loc = {k: v for k, v in (("name", name), ("role", role), ("text", text)) if v}
        tgt, loc = W.split_target(target, loc)
        ok, msg = W.click(tgt, loc)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_type")
    def web_type(text: str, target: str = "", name: str = "") -> str:
        """Type text into a field (clicks it first). For exact value set use web_fill.
        Args:
            text: Text to type.
            target: Element index or CSS selector.
            name: Accessible-name substring locator for the field.
        """
        loc = {"name": name} if name else {}
        tgt, loc = W.split_target(target, loc)
        ok, msg = W.type_text(text, tgt, loc)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_fill")
    def web_fill(value: str, target: str = "", name: str = "") -> str:
        """Set an input/textarea value exactly and verify it stuck.
        Args:
            value: Exact text to set.
            target: Element index or CSS selector.
            name: Accessible-name substring locator.
        """
        loc = {"name": name} if name else {}
        tgt, loc = W.split_target(target, loc)
        ok, msg = W.fill(value, tgt, loc)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_extract")
    def web_extract(selector: str = "") -> str:
        """Extract the current page as markdown (title + content).
        Args:
            selector: Optional CSS selector to scope extraction.
        """
        ok, data = W.extract(selector=selector)
        if not ok:
            return f"[FAIL] {data.get('error', 'extract failed')}"
        content = data.get("content", "")
        return (f"[OK] {data.get('title', '')} — {data.get('url', '')}\n"
                f"{content[:6000]}" + ("\n…[truncated]" if data.get("truncated") else ""))

    @mcp.tool(name="web_eval")
    def web_eval(js: str) -> str:
        """Execute JavaScript in the page context and return the result.
        Args:
            js: JavaScript expression/code to run.
        """
        ok, msg = W.eval_js(js)
        return f"[{'OK' if ok else 'FAIL'}] {msg[:2000]}"

    @mcp.tool(name="web_keys")
    def web_keys(key: str) -> str:
        """Press a key or combo in the page (enter, escape, ctrl+a...).
        Args:
            key: Key name or combination.
        """
        ok, msg = W.keys(key)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_tab")
    def web_tab(action: str = "list", tab_id: str = "", url: str = "") -> str:
        """Manage browser tabs in the opencli session.
        Args:
            action: list | new | select | close
            tab_id: Target ID from web_tab list (for select/close).
            url: URL for action=new.
        """
        a = action.lower()
        if a == "list":
            ok, res = W.tab_list()
            if not ok:
                return f"[FAIL] {res}"
            tabs = res if isinstance(res, list) else (res or {}).get("tabs", [])
            lines = [f"[OK] {len(tabs)} tab(s):"]
            for t in tabs:
                lines.append(f"- [{t.get('index', '?')}] {t.get('title', '')[:40]} — {t.get('url', '')[:60]} ({t.get('page', '')})")
            return "\n".join(lines)
        if a == "new":
            ok, msg = W.tab_new(url)
            return f"[{'OK' if ok else 'FAIL'}] {msg}"
        if a == "select":
            ok, msg = W.tab_select(tab_id)
            return f"[{'OK' if ok else 'FAIL'}] {msg}"
        if a == "close":
            ok, msg = W.tab_close(tab_id)
            return f"[{'OK' if ok else 'FAIL'}] {msg}"
        return f"[FAIL] unknown tab action '{action}'"

    @mcp.tool(name="web_task")
    def web_task(goal: str) -> str:
        """Run a natural-language multi-step task on the current page.
        Examples: 'search for cats on this site', 'click the first result then extract the page'.
        Steps split on 'then'. Supported: click/type/fill/navigate/key/scroll/extract.
        Args:
            goal: What to do, in plain language.
        """
        ok, msg = W.run_task(goal)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="web_screenshot")
    def web_screenshot(path: str = "") -> str:
        """Take a screenshot of the current page.
        Args:
            path: Optional output file path.
        """
        ok, msg = W.screenshot(path)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    logger.info("Registered 12 web tools (opencli)")
