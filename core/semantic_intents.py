"""
semantic_intents.py — Embedding-based semantic intent matching using all-MiniLM-L6-v2.

Inserted BEFORE LLM fallback in the planner pipeline:
  1. Exact reflex
  2. Regex reflex
  3. Fuzzy reflex
  4. Semantic embedding match  ← HERE
  5. LLM fallback
"""
import logging
import threading
import numpy as np
from typing import Optional
from models.intent_schema import IntentResult, IntentType

logger = logging.getLogger(__name__)

# ── Intent exemplars: (phrase, IntentResult) ──
# Each phrase gets embedded at load time. User query is compared via cosine similarity.
_INTENT_EXEMPLARS: list[tuple[str, IntentResult]] = [
    # Browser / open
    ("open browser", IntentResult(IntentType.OPEN_APP, "browser", "browser", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open chrome", IntentResult(IntentType.OPEN_APP, "chrome", "chrome", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open edge", IntentResult(IntentType.OPEN_APP, "edge", "edge", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open brave", IntentResult(IntentType.OPEN_APP, "brave", "brave", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("launch browser", IntentResult(IntentType.OPEN_APP, "browser", "browser", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("start browser", IntentResult(IntentType.OPEN_APP, "browser", "browser", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("bring up chrome", IntentResult(IntentType.OPEN_APP, "chrome", "chrome", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),

    # Open apps
    ("open notepad", IntentResult(IntentType.OPEN_APP, "notepad", "notepad", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open vscode", IntentResult(IntentType.OPEN_APP, "vscode", "vscode", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open terminal", IntentResult(IntentType.OPEN_APP, "terminal", "terminal", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),
    ("open calculator", IntentResult(IntentType.OPEN_APP, "calculator", "calculator", {"operation": "launch_app"}, 1.0, complexity="simple", action="open")),

    # Search
    ("search youtube", IntentResult(IntentType.BROWSER_ACTION, "youtube", "", {"action": "search", "query": "youtube"}, 1.0, complexity="simple", action="search")),
    ("search google", IntentResult(IntentType.BROWSER_ACTION, "google", "", {"action": "search"}, 1.0, complexity="simple", action="search")),
    ("google search", IntentResult(IntentType.BROWSER_ACTION, "google", "", {"action": "search"}, 1.0, complexity="simple", action="search")),
    ("search for something", IntentResult(IntentType.BROWSER_ACTION, "google", "", {"action": "search"}, 1.0, complexity="simple", action="search")),
    ("look up", IntentResult(IntentType.BROWSER_ACTION, "google", "", {"action": "search"}, 1.0, complexity="simple", action="search")),
    ("find on internet", IntentResult(IntentType.BROWSER_ACTION, "google", "", {"action": "search"}, 1.0, complexity="simple", action="search")),

    # Navigation
    ("go back", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "browser_back"}, 1.0, complexity="simple", action="navigate")),
    ("go forward", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "browser_forward"}, 1.0, complexity="simple", action="navigate")),
    ("refresh page", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "browser_refresh"}, 1.0, complexity="simple", action="navigate")),
    ("reload page", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "browser_refresh"}, 1.0, complexity="simple", action="navigate")),
    ("close tab", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "close_tab"}, 1.0, complexity="simple", action="close")),
    ("new tab", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "new_tab"}, 1.0, complexity="simple", action="open")),
    ("switch tab", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "next_tab"}, 1.0, complexity="simple", action="switch")),
    ("next tab", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "next_tab"}, 1.0, complexity="simple", action="switch")),
    ("previous tab", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "prev_tab"}, 1.0, complexity="simple", action="switch")),

    # Volume
    ("volume up", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_up"}, 1.0, complexity="simple", action="adjust")),
    ("volume down", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_down"}, 1.0, complexity="simple", action="adjust")),
    ("increase volume", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_up"}, 1.0, complexity="simple", action="adjust")),
    ("decrease volume", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_down"}, 1.0, complexity="simple", action="adjust")),
    ("mute", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_mute"}, 1.0, complexity="simple", action="adjust")),
    ("unmute", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_mute"}, 1.0, complexity="simple", action="adjust")),
    ("turn it up", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_up"}, 1.0, complexity="simple", action="adjust")),
    ("turn it down", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_down"}, 1.0, complexity="simple", action="adjust")),
    ("quiet down", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "volume_down"}, 1.0, complexity="simple", action="adjust")),

    # Brightness
    ("brightness up", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_up"}, 1.0, complexity="simple", action="adjust")),
    ("brightness down", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_down"}, 1.0, complexity="simple", action="adjust")),
    ("increase brightness", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_up"}, 1.0, complexity="simple", action="adjust")),
    ("decrease brightness", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_down"}, 1.0, complexity="simple", action="adjust")),
    ("dim screen", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_down"}, 1.0, complexity="simple", action="adjust")),
    ("brighten screen", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "brightness_up"}, 1.0, complexity="simple", action="adjust")),

    # PC actions
    ("screenshot", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "screenshot"}, 1.0, complexity="simple", action="capture")),
    ("take screenshot", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "screenshot"}, 1.0, complexity="simple", action="capture")),
    ("capture screen", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "screenshot"}, 1.0, complexity="simple", action="capture")),
    ("scroll down", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "scroll_down"}, 1.0, complexity="simple", action="scroll")),
    ("scroll up", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "scroll_up"}, 1.0, complexity="simple", action="scroll")),
    ("minimize window", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "minimize"}, 1.0, complexity="simple", action="minimize")),
    ("maximize window", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "maximize"}, 1.0, complexity="simple", action="maximize")),
    ("full screen", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "fullscreen"}, 1.0, complexity="simple", action="maximize")),
    ("lock computer", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "lock_pc"}, 1.0, complexity="simple", action="lock")),
    ("lock screen", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "lock_pc"}, 1.0, complexity="simple", action="lock")),
    ("shutdown", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "shutdown"}, 1.0, complexity="simple", action="shutdown")),
    ("restart", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "restart"}, 1.0, complexity="simple", action="shutdown")),

    # Type / dictation
    ("type something", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "type"}, 1.0, complexity="simple", action="type")),
    ("start typing", IntentResult(IntentType.PC_ACTION, "pc", "", {"operation": "type"}, 1.0, complexity="simple", action="type")),

    # Describe screen
    ("what is on my screen", IntentResult(IntentType.DESCRIBE_SCREEN, "pc", "", {}, 1.0, complexity="simple", action="describe")),
    ("describe screen", IntentResult(IntentType.DESCRIBE_SCREEN, "pc", "", {}, 1.0, complexity="simple", action="describe")),
    ("look at screen", IntentResult(IntentType.DESCRIBE_SCREEN, "pc", "", {}, 1.0, complexity="simple", action="describe")),

    # Chat
    ("who are you", IntentResult(IntentType.CHAT, "jarvis", "", {"topic": "identity"}, 1.0, complexity="simple", action="chat", requires_llm=True)),
    ("what can you do", IntentResult(IntentType.CHAT, "jarvis", "", {"topic": "capabilities"}, 1.0, complexity="simple", action="chat", requires_llm=True)),
    ("hello jarvis", IntentResult(IntentType.CHAT, "jarvis", "", {"topic": "greeting"}, 1.0, complexity="simple", action="chat", requires_llm=True)),
    ("thank you", IntentResult(IntentType.CHAT, "jarvis", "", {"topic": "gratitude"}, 1.0, complexity="simple", action="chat", requires_llm=True)),

    # Reminders
    ("set a reminder", IntentResult(IntentType.REMINDER, "pc", "", {}, 1.0, complexity="simple", action="remind")),
    ("remind me", IntentResult(IntentType.REMINDER, "pc", "", {}, 1.0, complexity="simple", action="remind")),

    # Dictation
    ("start dictation", IntentResult(IntentType.DICTATION_MODE, "pc", "", {"operation": "start"}, 1.0, complexity="simple", action="dictate")),
    ("stop dictation", IntentResult(IntentType.DICTATION_MODE, "pc", "", {"operation": "stop"}, 1.0, complexity="simple", action="dictate")),
    ("dictation mode", IntentResult(IntentType.DICTATION_MODE, "pc", "", {"operation": "start"}, 1.0, complexity="simple", action="dictate")),

    # Summarize
    ("summarize page", IntentResult(IntentType.SUMMARIZE, "browser", "current_page", {"style": "bullet"}, 1.0, complexity="simple", action="summarize")),
    ("summarize this", IntentResult(IntentType.SUMMARIZE, "browser", "current_page", {"style": "bullet"}, 1.0, complexity="simple", action="summarize")),
    ("summary please", IntentResult(IntentType.SUMMARIZE, "browser", "current_page", {"style": "bullet"}, 1.0, complexity="simple", action="summarize")),

    # Send message
    ("send message", IntentResult(IntentType.SEND_MESSAGE, "whatsapp", "", {}, 1.0, complexity="simple", action="send")),
    ("draft email", IntentResult(IntentType.SEND_MESSAGE, "gmail", "", {"draft_only": True}, 1.0, complexity="simple", action="send")),
]


class IntentEmbeddingMatcher:
    """Matches user queries against known intent exemplars via cosine similarity."""

    def __init__(self):
        self._exemplar_vecs: list[np.ndarray] = []
        self._exemplar_intents: list[IntentResult] = []
        self._exemplar_phrases: list[str] = []
        self._engine = None
        self._ready = False

    def ensure_loaded(self):
        if self._ready:
            return
        try:
            from core.semantic_search import get_embedding_engine
            self._engine = get_embedding_engine()
            self._engine.ensure_loaded()
            for phrase, intent in _INTENT_EXEMPLARS:
                vec = self._engine.embed(phrase)
                self._exemplar_vecs.append(vec)
                self._exemplar_intents.append(intent)
                self._exemplar_phrases.append(phrase)
            self._ready = True
            logger.info(f"Intent embedding matcher ready ({len(_INTENT_EXEMPLARS)} exemplars)")
        except Exception as e:
            logger.warning(f"Intent embedding matcher unavailable: {e}")

    def match(self, text: str, threshold: float = 0.65) -> Optional[IntentResult]:
        """Find closest intent exemplar by cosine similarity.
        Returns an IntentResult with confidence set to similarity score, or None."""
        if not text:
            return None
        self.ensure_loaded()
        if not self._ready or not self._engine:
            return None
        try:
            q_vec = self._engine.embed(text)
            best_score = 0.0
            best_idx = -1
            for i, evec in enumerate(self._exemplar_vecs):
                sim = self._engine.compute_similarity(q_vec, evec)
                if sim > best_score:
                    best_score = sim
                    best_idx = i
            if best_idx >= 0 and best_score >= threshold:
                result = self._exemplar_intents[best_idx]
                logger.info(
                    f"Semantic intent match: '{text}' -> '{self._exemplar_phrases[best_idx]}' "
                    f"(sim={best_score:.3f})"
                )
                import copy
                matched = copy.deepcopy(result)
                matched.confidence = round(best_score, 3)
                matched.raw_text = text
                if best_score >= 0.80:
                    matched.requires_verification = True
                return matched
        except Exception as e:
            logger.debug(f"Semantic intent match failed: {e}")
        return None


_MATCHER = None
_MATCHER_LOCK = threading.Lock()


def get_intent_matcher() -> IntentEmbeddingMatcher:
    global _MATCHER
    if _MATCHER is None:
        with _MATCHER_LOCK:
            if _MATCHER is None:
                _MATCHER = IntentEmbeddingMatcher()
    return _MATCHER


def semantic_intent_match(text: str, threshold: float = 0.65) -> Optional[IntentResult]:
    """Convenience: match text against intent exemplars. Returns IntentResult or None."""
    return get_intent_matcher().match(text, threshold)
