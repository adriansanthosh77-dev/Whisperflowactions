"""
transcript_stabilizer.py — Rolling partial transcript history with stability scoring.

Provides:
  - Token-level deduplication (removes repeated n-grams from Parakeet)
  - Rolling partial history (last 5 partials)
  - Token agreement analysis between consecutive partials
  - Stability scoring (0.0-1.0 based on convergence)
  - Delta computation (what changed since last stable display)
"""

import re
import logging

logger = logging.getLogger(__name__)


class TranscriptStabilizer:
    def __init__(self, history_size: int = 5):
        self._history: list[str] = []
        self._history_size = history_size
        self._stable_text = ""
        self._last_displayed = ""
        self._n_duplicates = 0

    def add_partial(self, text: str) -> str:
        if not text:
            return ""
        text = self._deduplicate(text)
        self._history.append(text)
        if len(self._history) > self._history_size:
            self._history.pop(0)
        self._stable_text = self._compute_stable()
        delta = self._compute_delta()
        self._last_displayed = self._stable_text
        return delta

    def _deduplicate(self, text: str) -> str:
        if not text:
            return text
        words = text.strip().split()
        if len(words) < 3:
            return text
        for n in range(min(4, len(words) // 2), 0, -1):
            i = 0
            changed = False
            while i + 2 * n <= len(words):
                if words[i:i+n] == words[i+n:i+2*n]:
                    words = words[:i+n] + words[i+2*n:]
                    self._n_duplicates += 1
                    changed = True
                    break
                i += 1
            if changed:
                break
        return " ".join(words)

    def _compute_stable(self) -> str:
        if not self._history:
            return ""
        if len(self._history) < 2:
            return self._history[-1]

        last_words = self._history[-1].split()
        if not last_words:
            return self._history[-1]

        # Find longest prefix with >50% agreement across history
        stable_prefix = []
        for i in range(len(last_words)):
            matches = sum(1 for p in self._history[:-1] if len(p.split()) > i and p.split()[i].lower() == last_words[i].lower())
            if matches >= max(1, (len(self._history) - 1) * 0.5):
                stable_prefix.append(last_words[i])
            else:
                break

        if len(stable_prefix) >= len(last_words):
            return " ".join(last_words)
        if stable_prefix:
            return " ".join(stable_prefix) + " " + " ".join(last_words[len(stable_prefix):])
        return self._history[-1]

    def _compute_delta(self) -> str:
        if not self._last_displayed:
            return self._stable_text
        new_words = self._stable_text.split()
        old_words = self._last_displayed.split()
        overlap = 0
        for i in range(min(len(old_words), len(new_words))):
            if old_words[i].lower() == new_words[i].lower():
                overlap += 1
            else:
                break
        if overlap == 0:
            return self._stable_text
        return " ".join(new_words[overlap:])

    def stability_score(self) -> float:
        if len(self._history) < 2:
            return 0.0
        last = self._history[-1].split()
        if not last:
            return 0.0
        agreement = 0.0
        for prev in self._history[:-1]:
            prev_words = prev.split()
            common = 0
            for i in range(min(len(last), len(prev_words))):
                if last[i].lower() == prev_words[i].lower():
                    common += 1
                else:
                    break
            denom = max(len(last), len(prev_words))
            agreement += common / denom if denom > 0 else 0.0
        score = agreement / max(len(self._history) - 1, 1)
        dupe_penalty = max(0.0, 1.0 - self._n_duplicates * 0.15)
        return round(min(1.0, score * dupe_penalty), 3)

    def get_stable_text(self) -> str:
        return self._stable_text

    def get_last_delta(self) -> str:
        return self._last_delta if hasattr(self, '_last_delta') else ""

    def get_last_displayed(self) -> str:
        return self._last_displayed

    def reset(self):
        self._history.clear()
        self._stable_text = ""
        self._last_displayed = ""
        self._n_duplicates = 0
