"""
verifier.py — Per-intent before/after execution verification.

Snapshots system state before an action, then compares after execution
to confirm the action actually took effect. Supports retry.
"""
import time
import logging
import subprocess
from typing import Optional
from models.intent_schema import IntentResult, IntentType

logger = logging.getLogger(__name__)

_WMI_BRIGHTNESS_CMD = (
    "(Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightness).CurrentBrightness"
)


def _get_volume() -> int:
    """Read current system volume level (0-100) via platform_utils."""
    try:
        from core.platform_utils import get_volume
        return get_volume()
    except Exception:
        return -1


def _get_active_window() -> str:
    """Get title of the currently focused window."""
    try:
        from core.platform_utils import get_active_window_title
        return get_active_window_title().lower()
    except Exception:
        return ""


def _process_running(name: str) -> bool:
    """Check if a process by name is currently running."""
    try:
        from core.platform_utils import process_running
        return process_running(name)
    except Exception:
        return False
def _get_brightness() -> int:
    """Read current display brightness (0-100) via WMI."""
    try:
        result = subprocess.run(
            ["powershell", "-NoProfile", "-Command", _WMI_BRIGHTNESS_CMD],
            capture_output=True, text=True, timeout=5, creationflags=subprocess.CREATE_NO_WINDOW,
        )
        return int(result.stdout.strip())
    except Exception:
        return -1


def _browser_url() -> str:
    """Get current browser URL from CDP if available."""
    try:
        from executors.base_executor import BaseExecutor
        return BaseExecutor.get_active_page_url_safe() or ""
    except Exception:
        return ""


class SystemVerifier:
    """
    Before/after state comparison for PC and browser actions.

    Usage:
        v = SystemVerifier()
        before = v.snapshot_before(step)
        executor.execute(step)
        after = v.snapshot_after(step)
        ok, msg = v.verify(step, before, after)
    """

    SNAPSHOT_DEFAULTS = {
        "volume": -1,
        "brightness": -1,
        "active_window": "",
        "processes": set(),
        "url": "",
    }

    def snapshot_before(self, step: IntentResult) -> dict:
        intent = step.intent
        op = step.data.get("operation", "")
        data: dict = {}

        if intent == IntentType.PC_ACTION:
            if "volume" in op:
                data["volume"] = _get_volume()
            elif "brightness" in op:
                data["brightness"] = _get_brightness()
            elif op == "launch_app":
                app = step.data.get("app") or step.target or ""
                if app and app not in ("", "browser"):
                    target = app.lower().replace(".exe", "")
                    data["target_app"] = target
                    data["was_running"] = _process_running(target)
            elif op == "switch_window":
                data["active_window"] = _get_active_window()
                data["target_window"] = (step.target or step.data.get("target") or "").lower()

        elif intent in (IntentType.BROWSER_ACTION, IntentType.OPEN_APP, IntentType.SEND_MESSAGE):
            data["url"] = _browser_url()

        return data

    def snapshot_after(self, step: IntentResult, settle: float = 0.05) -> dict:
        time.sleep(settle)
        return self.snapshot_before(step)

    def verify(self, step: IntentResult, before: dict, after: dict) -> tuple[bool, str]:
        if not before:
            return True, ""

        intent = step.intent
        op = step.data.get("operation", "")

        if intent == IntentType.PC_ACTION:
            if "volume" in op:
                b = before.get("volume", -1)
                a = after.get("volume", -1)
                if a != b and b >= 0:
                    direction = "up" if a > b else "down"
                    return True, f"Volume changed {direction}: {b}→{a}"
                return False, f"Volume unchanged at {b}"

            if "brightness" in op:
                b = before.get("brightness", -1)
                a = after.get("brightness", -1)
                if a != b and b >= 0:
                    direction = "up" if a > b else "down"
                    return True, f"Brightness changed {direction}: {b}→{a}"
                return False, f"Brightness unchanged at {b}"

            if op == "launch_app":
                target = before.get("target_app", "")
                if not target:
                    return True, ""
                was_running = before.get("was_running", False)
                is_running = after.get("was_running", False)
                if not was_running and is_running:
                    return True, f"Launched: {target}"
                if was_running:
                    return True, f"{target} already running"
                return True, ""

            if op == "switch_window":
                target = before.get("target_window", "")
                after_title = after.get("active_window", "")
                if target and after_title:
                    if target in after_title:
                        return True, f"Switched to: {after_title}"
                    return False, f"Window switch failed (expected '{target}', got '{after_title}')"
                return True, ""

        if intent in (IntentType.BROWSER_ACTION, IntentType.OPEN_APP):
            b_url = before.get("url", "")
            a_url = after.get("url", "")
            if b_url and a_url and a_url != b_url:
                return True, f"URL changed to: {a_url[:80]}"

        return True, ""


def verify_and_retry(step: IntentResult, execute_fn, max_retries: int = 1) -> tuple[bool, str]:
    """
    Execute a step with before/after verification and optional retry.
    
    Args:
        step: The intent to execute
        execute_fn: Callable[[IntentResult], tuple[bool, str]]
        max_retries: Number of retries on verification failure (default 1)
    
    Returns:
        (success, message)
    """
    verifier = SystemVerifier()
    before = verifier.snapshot_before(step)
    success, msg = execute_fn(step)
    if not success:
        return False, msg
    after = verifier.snapshot_after(step)
    ok, v_msg = verifier.verify(step, before, after)
    if ok:
        return True, msg
    for attempt in range(max_retries):
        logger.warning(f"Verification failed: {v_msg}. Retry {attempt + 1}/{max_retries}...")
        success, msg = execute_fn(step)
        if not success:
            return False, msg
        after = verifier.snapshot_after(step)
        ok, v_msg = verifier.verify(step, before, after)
        if ok:
            return True, msg
    logger.error(f"Verification failed after {max_retries + 1} attempts: {v_msg}")
    return False, f"Action may not have worked: {v_msg}"
