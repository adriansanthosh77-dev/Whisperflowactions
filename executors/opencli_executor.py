"""
opencli_executor.py - In-page web automation via the opencli CLI.

Wraps https://github.com/jackwener/opencli (`opencli browser <session> ...`),
which drives the user's real browser through a local daemon + extension.
Unlike agent-desktop (OS accessibility tree), opencli operates at the DOM
level: indexed interactive elements, semantic locators (--role/--name/--text),
JS eval, markdown extraction, and tab management — plus 169 site adapters.

Division of labor:
  - agent-desktop  -> OS windows, native apps, browser chrome (new window,
                      close window, menus, dialogs)
  - opencli        -> everything INSIDE a web page (click, type, read, tabs)

Requires: npm install -g @jackwener/opencli  (or set OPENCLI_BIN)
          opencli daemon running + browser extension connected
          (`opencli doctor` to check)
"""

import json
import logging
import os
import re
import shutil
import subprocess
from typing import Any, Optional

logger = logging.getLogger(__name__)

DEFAULT_TIMEOUT = 30
DEFAULT_SESSION = os.getenv("OPENCLI_SESSION", "jarvis")

# opencli semantic-locator flags
_LOCATOR_FLAGS = {
    "role": "--role",
    "name": "--name",
    "label": "--label",
    "text": "--text",
    "testid": "--testid",
}


def _resolve_binary() -> Optional[str]:
    env = os.getenv("OPENCLI_BIN")
    if env and (os.path.isfile(env) or shutil.which(env)):
        return env
    for name in ("opencli", "opencli.cmd", "opencli.exe"):
        path = shutil.which(name)
        if path:
            return path
    return None


def _needs_shell(path: str) -> bool:
    return path.lower().endswith((".cmd", ".bat"))


class OpenCliExecutor:
    """Thin wrapper around `opencli browser <session> <command>`."""

    def __init__(self, session: Optional[str] = None):
        self._bin = _resolve_binary()
        self.session = session or DEFAULT_SESSION

    # ── availability ──────────────────────────────────────────────────

    def is_available(self) -> bool:
        return self._bin is not None

    def status(self) -> dict:
        """Quick connectivity check: resolve current page URL."""
        if not self._bin:
            return {"ok": False, "error": {"message": "opencli binary not found. Install: npm i -g @jackwener/opencli"}}
        env = self._run_browser(["get", "url"], timeout=15)
        return env

    # ── core runner ───────────────────────────────────────────────────

    def _base_cmd(self) -> list[str]:
        if not self._bin:
            return []
        if _needs_shell(self._bin):
            return ["cmd", "/c", self._bin, "browser", self.session]
        return [self._bin, "browser", self.session]

    def _run_browser(self, args: list[str], timeout: int = DEFAULT_TIMEOUT,
                     stdin_text: Optional[str] = None) -> dict:
        """Run `opencli browser <session> <args>` and parse the JSON envelope."""
        if not self._bin:
            return {"ok": False, "error": {"message": "opencli binary not found"}}
        cmd = self._base_cmd() + args
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout,
                input=stdin_text,
            )
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": {"message": f"opencli timed out after {timeout}s"}}
        except Exception as e:
            return {"ok": False, "error": {"message": str(e)}}

        out = (proc.stdout or "").strip()
        if not out:
            return {"ok": False, "error": {"message": (proc.stderr or "no output")[:300]}}

        # strip the "Update available" trailer, then decode the first JSON doc
        lines = [ln for ln in out.splitlines()
                 if not ln.strip().startswith(("Update available", "Run: npm"))]
        text = "\n".join(lines).strip()
        # JSON only counts at the very start — "[N]" element indices and
        # URLs inside plain-text output must not be mis-parsed as JSON.
        is_json = text.startswith("{") or text.startswith("[")
        idx = 0 if is_json else -1
        if idx < 0:
            # plain-text commands (get url, keys, state) print raw text
            if proc.returncode != 0:
                return {"ok": False, "error": {"message": text[:300] or
                                               (proc.stderr or "command failed")[:300]}}
            return {"ok": True, "data": {"text": text}}
        try:
            decoder = json.JSONDecoder()
            obj, _ = decoder.raw_decode(text[idx:])
        except json.JSONDecodeError:
            return {"ok": False, "error": {"message": f"unparseable output: {text[:200]}"}}

        if isinstance(obj, dict) and "error" in obj and "ok" not in obj:
            obj = {"ok": False, "error": obj["error"]}
        if isinstance(obj, dict):
            # action envelopes report success via verb flags, not "ok"
            for flag in ("clicked", "typed", "filled", "selected", "checked",
                         "hovered", "dragged", "uploaded", "pressed"):
                if flag in obj and obj[flag] is False:
                    obj.setdefault("ok", False)
                    obj.setdefault("error", {"message": f"{flag}=false"})
        if isinstance(obj, dict) and obj.get("ok") is False:
            err = obj.get("error") or {}
            if isinstance(err, dict):
                obj["error"]["message"] = err.get("message") or json.dumps(err)[:300]
            return obj
        if isinstance(obj, dict) and "ok" not in obj and "error" not in obj:
            # raw data payloads (extract, find entries) — wrap as envelope
            return {"ok": True, "data": obj}
        return obj if isinstance(obj, dict) else {"ok": True, "data": obj}

    @staticmethod
    def _ok(env: dict) -> bool:
        return bool(env.get("ok", True)) and "error" not in env

    @staticmethod
    def _msg(env: dict) -> str:
        if OpenCliExecutor._ok(env):
            data = env.get("data") or {}
            if isinstance(data, dict) and data.get("text"):
                return str(data["text"]).strip()
            return "ok"
        err = env.get("error") or {}
        if isinstance(err, dict):
            return err.get("message") or err.get("code") or json.dumps(err)[:200]
        return str(err)[:200]

    @staticmethod
    def _data(env: dict) -> Any:
        return env.get("data")

    # ── navigation ────────────────────────────────────────────────────

    def open_url(self, url: str, new_tab: bool = False,
                 window: str = "") -> tuple[bool, str]:
        if not url.startswith(("http://", "https://")):
            url = "https://" + url
        args = ["tab", "new", url] if new_tab else ["open", url]
        if window in ("foreground", "background"):
            args += ["--window", window]
        env = self._run_browser(args, timeout=45)
        if not self._ok(env):
            return False, self._msg(env)
        data = self._data(env) or {}
        page = data.get("page") or data.get("url") or ""
        return True, f"Opened {url}" + (f" (tab {str(page)[:8]})" if page else "")

    def back(self) -> tuple[bool, str]:
        env = self._run_browser(["back"], timeout=20)
        return self._ok(env), self._msg(env)

    def get(self, prop: str = "url") -> tuple[bool, str]:
        env = self._run_browser(["get", prop], timeout=15)
        return self._ok(env), self._msg(env)

    # ── observe ───────────────────────────────────────────────────────

    def state(self) -> tuple[bool, str]:
        """Interactive element tree with [N] indices."""
        env = self._run_browser(["state"], timeout=30)
        return self._ok(env), self._msg(env)

    def find(self, css: str = "", role: str = "", name: str = "",
             text: str = "", label: str = "", testid: str = "",
             limit: int = 10) -> tuple[bool, Any]:
        args = ["find"]
        if css:
            args += ["--css", css]
        for key, flag in (("role", "--role"), ("name", "--name"),
                          ("text", "--text"), ("label", "--label"),
                          ("testid", "--testid")):
            val = locals()[key]
            if val:
                args += [flag, val]
        env = self._run_browser(args, timeout=30)
        return self._ok(env), self._data(env)

    def extract(self, selector: str = "", start: int = 0,
                max_chars: int = 12000) -> tuple[bool, dict]:
        """Page content as markdown. Returns {url, title, content, ...}."""
        args = ["extract"]
        if selector:
            args += ["--selector", selector]
        if start:
            args += ["--start", str(start)]
        env = self._run_browser(args, timeout=45)
        if not self._ok(env):
            return False, {"error": self._msg(env)}
        data = self._data(env) or {}
        content = data.get("content") or ""
        if len(content) > max_chars:
            data["content"] = content[:max_chars] + "\n…[truncated]"
            data["truncated"] = True
        return True, data

    def screenshot(self, path: str = "") -> tuple[bool, str]:
        args = ["screenshot"] + ([path] if path else [])
        env = self._run_browser(args, timeout=30)
        return self._ok(env), self._msg(env)

    # ── act ───────────────────────────────────────────────────────────

    @staticmethod
    def split_target(target: str, loc: Optional[dict] = None
                    ) -> tuple[str, Optional[dict]]:
        """
        Decide how to pass a target to opencli:
          - digits            -> element index
          - CSS-ish selector  -> positional selector
          - anything else     -> semantic --name locator
        """
        loc = dict(loc or {})
        t = (target or "").strip()
        if not t:
            return "", loc or None
        if t.isdigit():
            return t, loc or None
        # obvious CSS: .class #id [attr] /xpath tag:role a > b etc.
        if (t.startswith((".", "#", "[", "/")) or ":" in t or ">" in t
                or "[" in t):
            return t, loc or None
        loc.setdefault("name", t)
        return "", loc

    def _locator_args(self, loc: dict) -> list[str]:
        args = []
        for key, flag in _LOCATOR_FLAGS.items():
            if loc.get(key):
                args += [flag, str(loc[key])]
        if loc.get("nth") is not None:
            args += ["--nth", str(loc["nth"])]
        return args

    _INDEX_RE = re.compile(r"\[(\d+)\](<[^>\n]+)")
    _EDITABLE_RE = re.compile(r"<(input|textarea|select)\b", re.I)

    def find_index(self, description: str,
                   editable_only: bool = False) -> Optional[int]:
        """
        Fallback target resolution: scan `state` output for [N] element
        indices and pick the line whose text best matches the description.
        Used when opencli's semantic locators miss or are ambiguous.
        """
        desc = (description or "").lower()
        tokens = [w for w in re.split(r"\W+", desc) if len(w) > 2]
        if not tokens:
            return None
        ok, text = self.state()
        if not ok:
            return None
        best_i, best_s = None, 0
        for m in self._INDEX_RE.finditer(text or ""):
            idx = int(m.group(1))
            line = m.group(2)
            low = line.lower()
            if editable_only and not self._EDITABLE_RE.search(line):
                continue
            score = sum(1 for w in tokens if w in low)
            if editable_only and self._EDITABLE_RE.search(line):
                score += 0.5  # prefer fields when typing
            if score > best_s:
                best_s, best_i = score, idx
        # require at least half the tokens to hit, or a single strong hit
        return best_i if best_s >= max(1, len(tokens) // 2) else None

    def click(self, target: str = "", loc: Optional[dict] = None) -> tuple[bool, str]:
        tgt, loc = self.split_target(target, loc)
        args = self._locator_args(loc or {})
        if tgt:
            args.append(str(tgt))
        desc = (loc or {}).get("name") or (target or "")
        env = self._run_browser(["click"] + args, timeout=30)
        if self._ok(env):
            data = self._data(env) or {}
            return True, f"Clicked {data.get('target', tgt or desc or 'element')}"
        err = self._msg(env)
        if desc and not tgt.isdigit():
            idx = self.find_index(desc)
            if idx is not None:
                env = self._run_browser(["click", str(idx)], timeout=30)
                if self._ok(env):
                    return True, f"Clicked index {idx}"
                err += f"; index retry: {self._msg(env)}"
        return False, err

    def _element_args(self, target: str,
                      loc: Optional[dict]) -> tuple[str, list[str]]:
        """Build (desc, locator args); desc is used for index fallback."""
        tgt, loc2 = self.split_target(target, loc)
        args = self._locator_args(loc2 or {})
        if tgt:
            args.append(str(tgt))
        desc = (loc2 or {}).get("name") or (target or "")
        return desc, args

    def type_text(self, text: str, target: str = "",
                  loc: Optional[dict] = None) -> tuple[bool, str]:
        desc, args = self._element_args(target, loc)
        env = self._run_browser(["type"] + args + [text], timeout=30)
        if self._ok(env):
            return True, f"Typed {len(text)} chars"
        err = self._msg(env)
        idx = self.find_index(desc, editable_only=True) if desc else None
        if idx is not None:
            env = self._run_browser(["type", str(idx), text], timeout=30)
            if self._ok(env):
                return True, f"Typed {len(text)} chars (via index {idx})"
            err += f"; index retry: {self._msg(env)}"
        return False, err

    def fill(self, text: str, target: str = "",
             loc: Optional[dict] = None) -> tuple[bool, str]:
        """Set input value exactly and verify (better than type for forms)."""
        desc, args = self._element_args(target, loc)
        env = self._run_browser(["fill"] + args + [text], timeout=30)
        if self._ok(env):
            data = self._data(env) or {}
            verified = "verified" if data.get("verified") else "unverified"
            return True, f"Filled field ({verified})"
        err = self._msg(env)
        idx = self.find_index(desc, editable_only=True) if desc else None
        if idx is not None:
            env = self._run_browser(["fill", str(idx), text], timeout=30)
            if self._ok(env):
                return True, f"Filled field via index {idx}"
            err += f"; index retry: {self._msg(env)}"
        return False, err

    def keys(self, key: str) -> tuple[bool, str]:
        env = self._run_browser(["keys", key], timeout=15)
        return self._ok(env), self._msg(env)

    def press(self, key: str) -> tuple[bool, str]:
        return self.keys(key)

    def scroll(self, direction: str = "down") -> tuple[bool, str]:
        env = self._run_browser(["scroll", direction], timeout=15)
        return self._ok(env), self._msg(env)

    def hover(self, target: str = "", loc: Optional[dict] = None) -> tuple[bool, str]:
        args = ["hover"] + self._locator_args(loc or {})
        if target:
            args.append(str(target))
        env = self._run_browser(args, timeout=20)
        return self._ok(env), self._msg(env)

    def select_option(self, option: str, target: str = "",
                      loc: Optional[dict] = None) -> tuple[bool, str]:
        args = ["select"] + self._locator_args(loc or {})
        if target:
            args.append(str(target))
        args.append(option)
        env = self._run_browser(args, timeout=20)
        return self._ok(env), self._msg(env)

    def check(self, target: str = "", loc: Optional[dict] = None,
              uncheck: bool = False) -> tuple[bool, str]:
        cmd = "uncheck" if uncheck else "check"
        args = [cmd] + self._locator_args(loc or {})
        if target:
            args.append(str(target))
        env = self._run_browser(args, timeout=20)
        return self._ok(env), self._msg(env)

    def eval_js(self, js: str) -> tuple[bool, str]:
        env = self._run_browser(["eval", js], timeout=30)
        return self._ok(env), self._msg(env)

    def upload(self, files: list[str], target: str = "") -> tuple[bool, str]:
        args = ["upload"]
        if target:
            args.append(target)
        args += files
        env = self._run_browser(args, timeout=30)
        return self._ok(env), self._msg(env)

    def drag(self, source: str, target: str) -> tuple[bool, str]:
        env = self._run_browser(["drag", source, target], timeout=20)
        return self._ok(env), self._msg(env)

    def dialog(self, accept: bool = True, text: str = "") -> tuple[bool, str]:
        args = ["dialog"]
        if not accept:
            args.append("dismiss")
        elif text:
            args += ["accept", text]
        env = self._run_browser(args, timeout=15)
        return self._ok(env), self._msg(env)

    def wait_for(self, kind: str, value: str, timeout: int = 15) -> tuple[bool, str]:
        env = self._run_browser(["wait", kind, value], timeout=timeout + 10)
        return self._ok(env), self._msg(env)

    # ── tabs ──────────────────────────────────────────────────────────

    def tab_list(self) -> tuple[bool, Any]:
        env = self._run_browser(["tab", "list"], timeout=15)
        return self._ok(env), self._data(env)

    def tab_new(self, url: str = "") -> tuple[bool, str]:
        args = ["tab", "new"] + ([url] if url else [])
        env = self._run_browser(args, timeout=30)
        if not self._ok(env):
            return False, self._msg(env)
        data = self._data(env) or {}
        return True, f"New tab {data.get('page', '')} {data.get('url', url)}".strip()

    def tab_select(self, target_id: str) -> tuple[bool, str]:
        env = self._run_browser(["tab", "select", target_id], timeout=15)
        return self._ok(env), self._msg(env)

    def tab_close(self, target_id: str = "") -> tuple[bool, str]:
        args = ["tab", "close"] + ([target_id] if target_id else [])
        env = self._run_browser(args, timeout=15)
        return self._ok(env), self._msg(env)

    def close(self) -> tuple[bool, str]:
        env = self._run_browser(["close"], timeout=15)
        return self._ok(env), self._msg(env)

    # ── goal parsing for multi-step web tasks ─────────────────────────

    # Order matters: specific patterns before the generic click catch-all
    _STEP_RES = {
        "navigate": re.compile(r"^(?:go to|navigate to|visit|open)\s+(\S+)\s*$", re.I),
        "key": re.compile(r"^(?:press|hit)\s+(enter|return|escape|esc|tab|space|"
                          r"backspace|delete|up|down|left|right|home|end|"
                          r"pageup|pagedown|f\d+)\s*$", re.I),
        "scroll": re.compile(r"^scroll\s+(up|down|top|bottom)\s*$", re.I),
        "extract": re.compile(r"^(?:read|extract|get|summarize|summary of)\s*"
                              r"(?:the\s+|this\s+|page\s+)?(?:page|content|text|article)?\s*$", re.I),
        "fill": re.compile(r"^(?:fill|set)\s+(.+?)\s+(?:to|as|=)\s+[\"']?(.+?)[\"']?\s*$", re.I),
        "type": re.compile(r"^(?:type|enter|input|write)\s+[\"']?(.+?)[\"']?\s+"
                           r"(?:in|into|inside|to|on)\s+(.+)$", re.I),
        "click": re.compile(r"^(?:click|press|tap|select|choose|hit)\s+(.+)$", re.I),
    }

    def parse_step(self, step: str) -> Optional[dict]:
        """Parse one natural-language web step into an action dict."""
        s = (step or "").strip()
        if not s:
            return None
        for action, rx in self._STEP_RES.items():
            m = rx.match(s)
            if not m:
                continue
            if action == "click":
                return {"action": "click", "target": m.group(1).strip()}
            if action == "type":
                return {"action": "type", "text": m.group(1).strip(),
                        "target": m.group(2).strip()}
            if action == "fill":
                return {"action": "fill", "target": m.group(1).strip(),
                        "value": m.group(2).strip()}
            if action == "navigate":
                return {"action": "navigate", "url": m.group(1).strip()}
            if action == "key":
                return {"action": "key", "key": m.group(1).lower()}
            if action == "scroll":
                d = m.group(1).lower()
                return {"action": "scroll",
                        "direction": "up" if d in ("up",) else
                        "top" if d == "top" else
                        "bottom" if d == "bottom" else "down"}
            if action == "extract":
                return {"action": "extract"}
        return None

    # ── task runner ───────────────────────────────────────────────────

    def run_task(self, goal: str = "", steps: Optional[list] = None,
                 max_steps: int = 8) -> tuple[bool, str]:
        """
        Execute parsed steps against the bound browser tab.
        Each step: {action, target?, text?/value?, url?, key?, direction?}
        Target resolution order: numeric index -> CSS/semantic locator ->
        --name fuzzy match is left to opencli's own matching.
        """
        if steps is None:
            # split on 'then'/'and then' for simple compound goals
            parts = re.split(r"\b(?:then|and then|after that)\b", goal or "",
                             flags=re.I)
            steps = [st for st in (self.parse_step(p) for p in parts) if st]
        if not steps:
            return False, "No web steps could be parsed from the goal."

        results = []
        for i, step in enumerate(steps[:max_steps], start=1):
            action = step.get("action")
            target, loc = self.split_target(step.get("target") or "",
                                            step.get("loc"))

            if action == "navigate":
                ok, msg = self.open_url(step.get("url", ""))
            elif action == "click":
                ok, msg = self.click(target, loc or None)
            elif action == "type":
                ok, msg = self.type_text(step.get("text", ""), target,
                                         loc or None)
            elif action == "fill":
                ok, msg = self.fill(step.get("value", ""), target, loc or None)
            elif action == "key":
                ok, msg = self.keys(step.get("key", "enter"))
            elif action == "scroll":
                ok, msg = self.scroll(step.get("direction", "down"))
            elif action == "extract":
                ok, data = self.extract()
                msg = (data.get("content", "")[:400] + "…") if ok else data.get("error", "extract failed")
            elif action == "back":
                ok, msg = self.back()
            else:
                ok, msg = False, f"unknown web action: {action}"

            results.append(f"{i}. {action}: {'ok' if ok else 'FAIL'} {msg[:80]}")
            if not ok:
                return False, "; ".join(results)
        return True, "; ".join(results)


_executor: Optional[OpenCliExecutor] = None


def get_opencli(session: Optional[str] = None) -> OpenCliExecutor:
    global _executor
    if _executor is None or (session and session != _executor.session):
        _executor = OpenCliExecutor(session=session)
    return _executor
