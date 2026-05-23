"""
confidence.py — Centralized confidence thresholds for routing.
"""
import os

# Thresholds (configurable via env)
EXECUTE_THRESHOLD = float(os.getenv("CONFIDENCE_EXECUTE", "0.92"))
CONFIRM_THRESHOLD = float(os.getenv("CONFIDENCE_CONFIRM", "0.75"))
FALLBACK_THRESHOLD = float(os.getenv("CONFIDENCE_FALLBACK", "0.50"))


def routing_action(confidence: float) -> str:
    """Returns 'execute', 'confirm', or 'fallback' based on confidence."""
    if confidence >= EXECUTE_THRESHOLD:
        return "execute"
    if confidence >= CONFIRM_THRESHOLD:
        return "confirm"
    if confidence >= FALLBACK_THRESHOLD:
        return "fallback"
    return "reject"
