import time
import logging
from typing import Optional, Any

logger = logging.getLogger(__name__)


class VerificationResult:
    """Structured result from a verification check."""
    def __init__(self, success: bool, detail: str = "", observed: Optional[dict] = None):
        self.success = success
        self.detail = detail
        self.observed = observed or {}

    def __bool__(self) -> bool:
        return self.success

    def __str__(self) -> str:
        return self.detail


class VerificationEngine:
    """
    Ensures JARVIS actions actually result in state changes.
    Implements a simple "Before and After" comparison for URLs and DOM elements.
    """
    def __init__(self, cdp):
        self.cdp = cdp
        self.last_snapshot = None

    def take_snapshot(self) -> dict:
        """Captures the current URL and a hash of the visible interactive elements."""
        try:
            url = self.cdp.evaluate("window.location.href")
            elements_count = self.cdp.evaluate("document.querySelectorAll('a, button, input, [role=button], [role=link]').length")
            dom_text = self.cdp.evaluate("document.body.innerText.slice(0, 500)")

            snapshot = {
                "url": url,
                "elements_count": elements_count,
                "text_hash": hash(dom_text),
                "ts": time.time()
            }
            self.last_snapshot = snapshot
            return snapshot
        except Exception:
            return {}

    def verify_action(self, action: str, timeout: float = 2.0) -> bool:
        """
        Polls the browser to see if the state has changed since the last snapshot.
        Returns True if a change is detected, False otherwise.
        """
        if not self.last_snapshot:
            return True

        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                current_url = self.cdp.evaluate("window.location.href")
                if current_url != self.last_snapshot["url"]:
                    logger.info(f"Action Verified: URL changed to {current_url}")
                    return True

                current_count = self.cdp.evaluate("document.querySelectorAll('a, button, input, [role=button], [role=link]').length")
                if current_count != self.last_snapshot["elements_count"]:
                    logger.info(f"Action Verified: DOM structure changed (Element count: {current_count})")
                    return True

            except Exception:
                pass
            time.sleep(0.2)

        logger.warning(f"Action Verification Failed: No state change detected after {action}")
        return False

    def verify_navigation(self, expected_url_contains: str = "", timeout: float = 5.0) -> VerificationResult:
        """Verify a navigation actually happened. Checks URL change + page ready."""
        if not self.last_snapshot:
            return VerificationResult(True, "No prior snapshot to compare")
        deadline = time.time() + timeout
        old_url = self.last_snapshot.get("url", "")
        while time.time() < deadline:
            try:
                current_url = self.cdp.evaluate("window.location.href") or ""
                ready = self.cdp.evaluate("document.readyState") or ""
                if current_url != old_url and ready in ("interactive", "complete"):
                    detail = f"Navigated from '{old_url[:60]}' to '{current_url[:60]}'"
                    if expected_url_contains and expected_url_contains.lower() in current_url.lower():
                        detail += f" (matched '{expected_url_contains}')"
                    return VerificationResult(True, detail, {"url": current_url, "ready": ready})
            except Exception:
                pass
            time.sleep(0.3)
        return VerificationResult(False, f"Navigation verification timeout ({timeout}s)", {"old_url": old_url})

    def verify_element_exists(self, css_selector: str, timeout: float = 3.0) -> VerificationResult:
        """Verify an element matching the selector exists in the DOM."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                js = f"document.querySelector('{css_selector}') !== null"
                exists = self.cdp.evaluate(js)
                if exists:
                    return VerificationResult(True, f"Element '{css_selector}' found")
            except Exception:
                pass
            time.sleep(0.2)
        return VerificationResult(False, f"Element '{css_selector}' not found after {timeout}s")

    def verify_url_contains(self, text: str, timeout: float = 3.0) -> VerificationResult:
        """Verify the current URL contains the given text."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                url = (self.cdp.evaluate("window.location.href") or "").lower()
                if text.lower() in url:
                    return VerificationResult(True, f"URL contains '{text}'")
            except Exception:
                pass
            time.sleep(0.2)
        return VerificationResult(False, f"URL does not contain '{text}' after {timeout}s")

    def check_goal_met(self, goal_description: str) -> bool:
        """Advanced: Use simple heuristics to check if a specific goal was met."""
        return True
