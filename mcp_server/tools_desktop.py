"""
tools_desktop.py — agent-desktop computer-use tools for MCP clients.

Exposes the OS accessibility tree (UI Automation / AX / AT-SPI) so thinking
models can see and operate ANY desktop app — not just the browser.
Requires: npm install -g agent-desktop
"""
import logging
from typing import Optional

logger = logging.getLogger(__name__)


def _desk():
    from executors.agent_desktop_executor import get_agent_desktop
    return get_agent_desktop()


def register_desktop_tools(mcp):
    D = _desk()

    @mcp.tool(name="desktop_status")
    def desktop_status() -> str:
        """Check agent-desktop availability and accessibility permissions."""
        if not D.is_available():
            return "[FAIL] agent-desktop not installed. Run: npm install -g agent-desktop"
        env = D.status()
        data = env.get("data") or {}
        return f"[{'OK' if env.get('ok') else 'FAIL'}] agent-desktop {data.get('version','?')} on {data.get('platform','?')}"

    @mcp.tool(name="desktop_list_apps")
    def desktop_list_apps() -> str:
        """List running GUI applications that expose an accessibility tree."""
        apps = D.list_apps()
        if not apps:
            return "[FAIL] No apps found or agent-desktop unavailable."
        return "Running apps:\n" + "\n".join(
            f"- {a.get('name')} (pid {a.get('pid')})" for a in apps
        )

    @mcp.tool(name="desktop_snapshot")
    def desktop_snapshot(app: Optional[str] = None) -> str:
        """Capture the accessibility tree of an app as structured JSON with element refs.
        Args:
            app: App name to scope (e.g. 'notepad', 'brave'). Omit for focused window.
        """
        data = D.snapshot(app=app)
        if not data:
            return f"[FAIL] No snapshot for {app or 'focused window'}."
        return (f"[OK] snapshot_id={data.get('snapshot_id')} "
                f"ref_count={data.get('ref_count')}\n"
                f"{_trim_tree(data.get('tree'))}")

    @mcp.tool(name="desktop_find")
    def desktop_find(query: str, app: Optional[str] = None,
                     role: Optional[str] = None) -> str:
        """Find UI elements by visible text/name/role in an app.
        Args:
            query: Text to search for (e.g. 'Save', 'search box').
            app: Optional app name scope.
            role: Optional role filter (button, textbox, checkbox...).
        """
        matches = D.find(app=app, text=query, role=role or "", limit=15)
        if not matches:
            return f"[FAIL] No elements matching '{query}' in {app or 'focused window'}."
        lines = [f"[OK] {len(matches)} match(es) for '{query}':"]
        for m in matches:
            lines.append(f"- {m.get('role')} '{m.get('name')}' ref={m.get('ref_id')}")
        return "\n".join(lines)

    @mcp.tool(name="desktop_click")
    def desktop_click(target: str, app: Optional[str] = None) -> str:
        """Click a UI element by its visible name/description.
        Args:
            target: Element name or description (e.g. 'Save button', 'OK').
            app: Optional app name scope.
        """
        ok, msg = D.run_task("", app=app,
                             steps=[{"action": "click", "target": target}])
        return f"[{'OK' if ok else 'FAIL'}] click '{target}': {msg}"

    @mcp.tool(name="desktop_type")
    def desktop_type(target: str, text: str, app: Optional[str] = None) -> str:
        """Type text into a UI field identified by its label/name.
        Args:
            target: Field name/label (e.g. 'search box', 'message field').
            text: Text to enter.
            app: Optional app name scope.
        """
        ok, msg = D.run_task("", app=app,
                             steps=[{"action": "type", "target": target, "text": text}])
        return f"[{'OK' if ok else 'FAIL'}] type into '{target}': {msg}"

    @mcp.tool(name="desktop_task")
    def desktop_task(goal: str, app: Optional[str] = None) -> str:
        """Run a natural-language desktop UI task on any app via the accessibility tree.
        Examples: 'click the save button', 'type hello into the search box',
        'set the volume slider to 50'.
        Args:
            goal: What to do, in plain language.
            app: Optional app name scope (e.g. 'notepad', 'slack').
        """
        ok, msg = D.run_task(goal, app=app)
        return f"[{'OK' if ok else 'FAIL'}] {msg}"

    @mcp.tool(name="desktop_press")
    def desktop_press(combo: str, app: Optional[str] = None) -> str:
        """Send a key combo to an app (return, escape, ctrl+s, alt+tab...).
        Args:
            combo: Key combination.
            app: Optional app name scope.
        """
        ok, msg = D.press(combo, app=app)
        return f"[{'OK' if ok else 'FAIL'}] press {combo}: {msg}"

    logger.info("Registered 8 desktop tools (agent-desktop)")


def _trim_tree(tree: dict, depth: int = 0, max_depth: int = 4) -> str:
    """Render a compact indented view of the snapshot tree."""
    if not isinstance(tree, dict) or depth > max_depth:
        return ""
    lines = []
    name = tree.get("name") or ""
    role = tree.get("role") or ""
    ref = tree.get("ref_id") or ""
    indent = "  " * depth
    label = f"{role}" + (f" '{name}'" if name else "")
    if ref:
        label += f" [{ref}]"
    lines.append(indent + label)
    for child in (tree.get("children") or [])[:20]:
        lines.append(_trim_tree(child, depth + 1, max_depth))
    return "\n".join(l for l in lines if l)
