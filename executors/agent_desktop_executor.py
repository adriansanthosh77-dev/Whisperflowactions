"""
agent_desktop_executor.py - Desktop UI automation via agent-desktop CLI.

Wraps https://github.com/vercel-labs/agent-desktop which reads the OS
accessibility tree (UI Automation on Windows, AX on macOS, AT-SPI on Linux)
and returns structured JSON with a ref for every actionable element.

This replaces blind keyboard/mouse guessing for targeted UI operations:
"click the save button in notepad" works on ANY app, not just the browser.

Requires: npm install -g agent-desktop  (or set AGENT_DESKTOP_BIN)
"""

import json
import logging
import os
import re
import shutil
import subprocess
from typing import Any, Optional

logger = logging.getLogger(__name__)

DEFAULT_TIMEOUT = 20

# Roles that accept typed/set text
_TEXT_ROLES = ("edit", "textbox", "textfield", "document", "search",
               "combo", "spin", "slider")
_CLICK_VERBS = ("click", "press", "tap", "select", "choose", "open", "hit")
_KEY_NAMES = {
    "enter", "return", "escape", "esc", "tab", "space", "backspace",
    "delete", "up", "down", "left", "right", "home", "end", "pageup",
    "pagedown", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9",
    "f10", "f11", "f12",
}


def _resolve_binary() -> Optional[str]:
    env = os.getenv("AGENT_DESKTOP_BIN")
    if env and os.path.isfile(env):
        return env
    for name in ("agent-desktop", "agent-desktop-win32-x64", "agent-desktop-win32-x64.exe"):
        path = shutil.which(name)
        if path:
            return path
    return None


class AgentDesktopExecutor:
    """Thin wrapper around the agent-desktop CLI returning parsed envelopes."""

    def __init__(self):
        self._bin = _resolve_binary()

    # ── availability ──────────────────────────────────────────────────

    def is_available(self) -> bool:
        return self._bin is not None

    def status(self) -> dict:
        return self._run(["status"], timeout=10)

    # ── core runner ───────────────────────────────────────────────────

    def _run(self, args: list[str], timeout: int = DEFAULT_TIMEOUT,
             stdin_text: Optional[str] = None) -> dict:
        """Run agent-desktop and return the parsed JSON envelope."""
        if not self._bin:
            return {"ok": False, "error": {"message": "agent-desktop binary not found. Install: npm i -g agent-desktop"}}
        cmd = [self._bin] + args
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=timeout,
                input=stdin_text,
            )
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": {"message": f"agent-desktop timed out after {timeout}s"}}
        except Exception as e:
            return {"ok": False, "error": {"message": str(e)}}

        out = (proc.stdout or "").strip()
        if not out:
            return {"ok": False, "error": {"message": (proc.stderr or "no output")[:300]}}
        try:
            envelope = json.loads(out.splitlines()[-1])
        except json.JSONDecodeError:
            return {"ok": False, "error": {"message": f"unparseable output: {out[:300]}"}}
        if not envelope.get("ok"):
            err = envelope.get("error") or {}
            envelope.setdefault("error", {})["message"] = (
                err.get("message") or json.dumps(err)[:300]
            )
        return envelope

    # ── observe ───────────────────────────────────────────────────────

    def list_apps(self) -> list[dict]:
        env = self._run(["list-apps"], timeout=10)
        return (env.get("data") or {}).get("apps", []) if env.get("ok") else []

    def list_windows(self, app: Optional[str] = None) -> list[dict]:
        args = ["list-windows"]
        if app:
            args += ["--app", app]
        env = self._run(args, timeout=15)
        data = env.get("data")
        if isinstance(data, list):
            return data
        return (data or {}).get("windows", []) if env.get("ok") else []

    def focused_window_id(self, app: Optional[str]) -> Optional[str]:
        """Pick the best window id for an app: focused > visible > first."""
        wins = [w for w in self.list_windows(app) if w.get("accessible", True)]
        if not wins:
            return None
        for w in wins:
            if w.get("is_focused") and w.get("visible", True):
                return w.get("id")
        for w in wins:
            if w.get("visible", True) and not w.get("minimized"):
                return w.get("id")
        return wins[0].get("id")

    def snapshot(self, app: Optional[str] = None, interactive: bool = True,
                 compact: bool = True, surface: str = "window",
                 window_id: Optional[str] = None) -> dict:
        """Return snapshot data dict (tree, ref_count, snapshot_id) or {}."""
        args = ["snapshot", "-i" if interactive else "", "--compact" if compact else "",
                "--surface", surface]
        args = [a for a in args if a]
        if app:
            args += ["--app", app]
        if window_id:
            args += ["--window-id", window_id]
        env = self._run(args, timeout=30)
        return env.get("data") or {} if env.get("ok") else {}

    def find(self, app: Optional[str], text: str = "", name: str = "",
             role: str = "", exact: bool = False, limit: int = 10,
             window_id: Optional[str] = None) -> list[dict]:
        """Find elements by text/name/role. Returns list of match dicts."""
        args = ["find"]
        if app:
            args += ["--app", app]
        if window_id:
            args += ["--window-id", window_id]
        if name:
            args += ["--name", name]
            if exact:
                args.append("--exact")
        if text:
            args += ["--text", text]
        if role:
            args += ["--role", role]
        env = self._run(args, timeout=30)
        if not env.get("ok"):
            return []
        return (env.get("data") or {}).get("matches", [])[:limit]

    # ── act ───────────────────────────────────────────────────────────

    def click(self, ref: str, app: Optional[str] = None) -> tuple[bool, str]:
        # ref actions take no --app; the ref is already snapshot-scoped
        env = self._run(["click", ref], timeout=15)
        if not env.get("ok"):
            # menu items and some controls deny headless semantic delivery
            env = self._run(["click", ref, "--headed"], timeout=15)
        return env.get("ok", False), self._msg(env)

    def type_text(self, ref: str, text: str, app: Optional[str] = None,
                  use_set_value: bool = True) -> tuple[bool, str]:
        """Insert text. Prefers set-value (atomic) over keystroke typing."""
        cmd = "set-value" if use_set_value else "type"
        args = [cmd, ref]
        stdin_text = None
        if text:
            args.append("--stdin")
            stdin_text = text
        env = self._run(args, timeout=30, stdin_text=stdin_text)
        if not env.get("ok") and not use_set_value:
            env = self._run(args + ["--headed"], timeout=30, stdin_text=stdin_text)
        return env.get("ok", False), self._msg(env)

    def press(self, combo: str, app: Optional[str] = None,
              force: bool = False) -> tuple[bool, str]:
        args = ["press", combo]
        if app:
            args += ["--app", app]
        if force:
            args.append("--force")
        env = self._run(args, timeout=15)
        if not env.get("ok"):
            env = self._run(args + ["--headed"], timeout=15)
        return env.get("ok", False), self._msg(env)

    def launch(self, app: str, activate: bool = True) -> tuple[bool, str]:
        args = ["launch", app]
        if activate:
            args.append("--activate")
        env = self._run(args, timeout=35)
        return env.get("ok", False), self._msg(env)

    def scroll_to(self, ref: str) -> tuple[bool, str]:
        env = self._run(["scroll-to", ref], timeout=10)
        return env.get("ok", False), self._msg(env)

    # ── smart task ────────────────────────────────────────────────────

    _GOAL_RE = re.compile(
        r"^(?:(?P<verb>click|press|tap|select|choose|open|type|enter|set|scroll)\s+)?"
        r"(?P<rest>.+)$",
        re.I,
    )
    _TYPE_RE = re.compile(
        r"^(?:type|enter|input|write)\s+[\"']?(?P<text>.+?)[\"']?\s+"
        r"(?:in|into|inside|to|on)\s+(?:the\s+)?(?P<target>.+?)\s*$",
        re.I,
    )
    _SET_RE = re.compile(
        r"^set\s+(?:the\s+)?(?P<target>.+?)\s+(?:to|as|=)\s+[\"']?(?P<value>.+?)[\"']?\s*$",
        re.I,
    )

    def parse_goal(self, goal: str) -> dict:
        """Parse a natural-language UI goal into {action, target, text?}."""
        goal = (goal or "").strip()
        if not goal:
            return {"action": "click", "target": ""}

        m = self._SET_RE.match(goal)
        if m:
            return {"action": "set_value", "target": m.group("target").strip(),
                    "value": m.group("value").strip()}

        m = self._TYPE_RE.match(goal)
        if m:
            return {"action": "type", "target": m.group("target").strip(),
                    "text": m.group("text").strip()}

        m = self._GOAL_RE.match(goal)
        verb = (m.group("verb") or "click").lower()
        target = m.group("rest").strip(" .")
        target = re.sub(r"^to\s+", "", target, flags=re.I)
        if verb == "press" and (target.lower() in _KEY_NAMES or "+" in target):
            return {"action": "key", "combo": target.lower()}
        if verb in ("type", "enter", "input", "write"):
            # bare "type <text>" → focused/first editable field
            return {"action": "type", "target": "", "text": target}
        if verb == "scroll":
            return {"action": "scroll", "target": target}
        action = "click" if verb in _CLICK_VERBS else verb
        return {"action": action, "target": target}

    def _score_match(self, match: dict, target: str) -> float:
        """Score a find-match against the target description (0..1)."""
        name = (match.get("name") or "").lower()
        role_desc = (match.get("role") or "").lower()
        value = str(match.get("value") or "").lower()
        hay = f"{name} {role_desc} {value}"
        t = target.lower().strip()
        if not t:
            return 0.0
        if t == name.strip():
            return 1.0
        if t in name or name in t:
            return 0.9
        # drop generic UI words so "the five button" scores on 'five' only
        stop = {"the", "a", "an", "button", "box", "field", "menu", "item",
                "tab", "link", "icon", "option", "control", "element"}
        tokens = [w for w in re.split(r"\W+", t)
                  if len(w) > 2 and w not in stop]
        if not tokens:
            return 0.3 if t in hay else 0.0
        hits = sum(1 for w in tokens if w in hay)
        score = hits / len(tokens)
        # prefer elements whose accessible name carries the tokens
        name_hits = sum(1 for w in tokens if w in name)
        score += 0.2 * (name_hits / len(tokens))
        return min(score, 1.0)

    def find_best(self, app: Optional[str], target: str,
                  role_hint: str = "") -> Optional[dict]:
        """Find the best-matching element for a target description."""
        wid = self.focused_window_id(app) if app else None
        window_ids = [wid] if wid else [None]
        if app:
            # dialogs/sheets may live in a sibling window — search all of them
            all_wids = [w.get("id") for w in self.list_windows(app)
                        if w.get("id") and w.get("accessible", True)]
            for extra in all_wids:
                if extra and extra not in window_ids:
                    window_ids.append(extra)
            window_ids = window_ids[:4]

        matches = []
        for w in window_ids:
            found = self.find(app, text=target, limit=25, window_id=w)
            if not found:
                found = self.find(app, name=target, limit=25, window_id=w)
            matches.extend(found)
            if len(matches) >= 25:
                break
        if not matches:
            # last resort: snapshot interactive elements and score locally
            snap = self.snapshot(app, interactive=True, compact=True,
                                 window_id=wid)
            matches = self._collect_elements(snap.get("tree"))
        if not matches:
            # open menus/popovers live on their own surface
            for surface in ("menu", "popover", "focused"):
                snap = self.snapshot(app, interactive=True, compact=True,
                                     surface=surface, window_id=wid)
                matches = self._collect_elements(snap.get("tree"))
                if matches:
                    break
        # only actionable elements have usable refs
        matches = [m for m in matches if m.get("ref_id")]
        scored = [(self._score_match(m, target), m) for m in matches]
        scored = [(s, m) for s, m in scored if s > 0]
        if not scored:
            return None
        scored.sort(key=lambda x: -x[0])
        best_score, best = scored[0]
        # ambiguous if two near-equal top scores with different refs
        if len(scored) > 1 and scored[1][0] >= best_score - 0.05 \
                and scored[1][1].get("ref_id") != best.get("ref_id"):
            logger.info(f"Ambiguous match for '{target}': "
                        f"{best.get('name')!r} vs {scored[1][1].get('name')!r}")
        return best if best_score >= 0.34 else None

    @staticmethod
    def _collect_elements(tree: dict) -> list[dict]:
        """Flatten a snapshot tree into match-like dicts."""
        out = []
        stack = [tree]
        while stack:
            node = stack.pop()
            if not isinstance(node, dict):
                continue
            ref = node.get("ref_id")
            if ref:
                out.append({
                    "ref_id": ref,
                    "name": node.get("name") or "",
                    "role": node.get("role") or "",
                    "value": node.get("value"),
                    "interactive": True,
                })
            for child in node.get("children") or []:
                stack.append(child)
        return out

    # agent-desktop --app wants the process name from list-apps
    _APP_ALIASES = {
        "calculator": "CalculatorApp", "calc": "CalculatorApp",
        "notepad": "notepad", "chrome": "chrome", "edge": "msedge",
        "vs code": "Code", "vscode": "Code", "word": "WINWORD",
        "excel": "EXCEL", "powerpoint": "POWERPNT",
    }

    @staticmethod
    def _norm_app(app: Optional[str]) -> Optional[str]:
        if not app:
            return None
        a = app.strip().lower()
        a = re.sub(r"^(?:the|my)\s+", "", a)
        a = re.sub(r"\s+(?:app|application|window|program)$", "", a)
        a = AgentDesktopExecutor._APP_ALIASES.get(a, a)
        return a or None

    def run_task(self, goal: str, app: Optional[str] = None,
                 steps: Optional[list[dict]] = None,
                 max_steps: int = 6) -> tuple[bool, str]:
        """
        Execute a natural-language desktop UI task.

        goal:  e.g. "click the save button", "type hello into the search box",
               "set volume to 50"
        app:   optional app name to scope the snapshot (e.g. "notepad")
        steps: optional explicit list of {action, target, text?/value?}
        """
        if not self.is_available():
            return False, ("agent-desktop is not installed. "
                           "Run: npm install -g agent-desktop")

        app = self._norm_app(app)
        parsed_steps = steps or [self.parse_goal(goal)]
        log = []

        for i, step in enumerate(parsed_steps[:max_steps]):
            action = (step.get("action") or "click").lower()
            target = step.get("target") or ""
            text = step.get("text") or step.get("value") or ""

            if action in ("key", "press_key", "hotkey"):
                combo = step.get("combo") or target or text
                ok, msg = self.press(combo, app=app)
                log.append(f"press {combo}: {'ok' if ok else msg}")
                if not ok:
                    return False, "; ".join(log)
                continue

            if action in ("launch", "open_app"):
                ok, msg = self.launch(target or text, activate=True)
                log.append(f"launch {target}: {'ok' if ok else msg}")
                if not ok:
                    return False, "; ".join(log)
                continue

            # no explicit target → pick first editable field in scope
            if not target and action in ("type", "enter", "input", "set_value", "set") and text:
                match = self._first_editable(app)
                if match:
                    log.append(f"(using field '{match.get('name') or match.get('role')}')")
            else:
                # resolve element (scoped to app, then focused window as fallback)
                match = self.find_best(app, target)
            if not match and app:
                match = self.find_best(None, target)
                if match:
                    log.append(f"(matched in focused window, not '{app}')")
                    app = None
            if not match:
                avail = self._available_names(app)
                hint = f" Available: {', '.join(avail[:8])}." if avail else ""
                return False, (f"Could not find '{target}' in "
                               f"{app or 'focused app'}.{hint}")

            ref = match.get("ref_id")
            if not ref:
                return False, f"Matched '{match.get('name')}' has no actionable ref."
            name = match.get("name") or target
            role = (match.get("role") or "").lower()

            if action in ("type", "enter", "input") and text:
                use_sv = any(r in role for r in _TEXT_ROLES) or \
                    "setvalue" in (match.get("available_actions") or [])
                ok, msg = self.type_text(ref, text, app=app,
                                         use_set_value=use_sv)
                log.append(f"type into '{name}': {'ok' if ok else msg}")
            elif action in ("set_value", "set") and text:
                ok, msg = self.type_text(ref, text, app=app, use_set_value=True)
                log.append(f"set '{name}'='{text}': {'ok' if ok else msg}")
            elif action in ("scroll", "scroll_to"):
                ok, msg = self.scroll_to(ref)
                log.append(f"scroll to '{name}': {'ok' if ok else msg}")
            else:  # click family
                ok, msg = self.click(ref, app=app)
                log.append(f"click '{name}': {'ok' if ok else msg}")

            if not ok:
                return False, "; ".join(log)

            # brief settle for UI updates
            import time
            time.sleep(0.15)

        return True, "Desktop task done: " + "; ".join(log)

    def _first_editable(self, app: Optional[str]) -> Optional[dict]:
        """Return the first text-entry element in the app's accessibility tree."""
        wid = self.focused_window_id(app) if app else None
        snap = self.snapshot(app, interactive=True, compact=True, window_id=wid)
        elements = self._collect_elements(snap.get("tree"))
        for el in elements:
            role = (el.get("role") or "").lower()
            if any(r in role for r in _TEXT_ROLES):
                return el
        return elements[0] if elements else None

    def _available_names(self, app: Optional[str], limit: int = 12) -> list[str]:
        matches = self.find(app, limit=60)
        names = []
        for m in matches:
            n = (m.get("name") or "").strip()
            if n and n not in names:
                names.append(n)
            if len(names) >= limit:
                break
        return names

    # ── helpers ───────────────────────────────────────────────────────

    @staticmethod
    def _msg(env: dict) -> str:
        if env.get("ok"):
            return "ok"
        err = env.get("error") or {}
        return err.get("message") or json.dumps(err)[:200] or "unknown error"


# Module-level singleton
_executor: Optional[AgentDesktopExecutor] = None


def get_agent_desktop() -> AgentDesktopExecutor:
    global _executor
    if _executor is None:
        _executor = AgentDesktopExecutor()
    return _executor
