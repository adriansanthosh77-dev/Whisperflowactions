"""
event_bus.py — Lightweight in-process event bus.

Replaces polling loops with publish/subscribe.
Components emit events; listeners react. No external deps.
"""
import threading
import logging
from typing import Callable

logger = logging.getLogger(__name__)


class EventBus:
    def __init__(self):
        self._lock = threading.Lock()
        self._listeners: dict[str, list[Callable]] = {}

    def on(self, event: str, callback: Callable):
        with self._lock:
            self._listeners.setdefault(event, []).append(callback)

    def off(self, event: str, callback: Callable):
        with self._lock:
            listeners = self._listeners.get(event, [])
            if callback in listeners:
                listeners.remove(callback)

    def emit(self, event: str, **data):
        with self._lock:
            listeners = list(self._listeners.get(event, []))
        for cb in listeners:
            try:
                cb(**data)
            except Exception:
                logger.exception(f"EventBus: listener failed for '{event}'")


_EVENT_BUS: EventBus | None = None
_BUS_LOCK = threading.Lock()


def get_event_bus() -> EventBus:
    global _EVENT_BUS
    if _EVENT_BUS is None:
        with _BUS_LOCK:
            if _EVENT_BUS is None:
                _EVENT_BUS = EventBus()
    return _EVENT_BUS
