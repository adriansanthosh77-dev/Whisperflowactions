"""
skill_learner.py — Watches command patterns and auto-suggests reflexes.

Tracks recent command sequences. When a pattern emerges (same app, similar
actions), offers to save it as a reusable reflex. Also runs a background
curator that consolidates duplicate reflexes during idle time.
"""
import os
import re
import time
import json
import logging
import threading
import rapidfuzz
from pathlib import Path
from typing import Optional

logger = logging.getLogger(__name__)

SKILLS_DIR = Path(__file__).parent.parent / "data" / "skills"
MIN_CHAIN_FOR_SUGGEST = int(os.getenv("SKILL_CHAIN_MIN", "3"))
CURATE_INTERVAL = int(os.getenv("CURATE_INTERVAL_SECONDS", "7200"))


class SkillLearner:
    def __init__(self, planner=None, feedback=None):
        self._planner = planner
        self._feedback = feedback
        self._recent: list[dict] = []
        self._lock = threading.Lock()
        self._suggestions_seen: set = set()
        SKILLS_DIR.mkdir(parents=True, exist_ok=True)
        self._start_curator()

    def record(self, raw_text: str, intent: str, params: dict,
               success: bool, result_msg: str):
        if not success or not raw_text:
            return
        with self._lock:
            self._recent.append({
                "text": raw_text,
                "intent": intent,
                "params": params,
                "result": result_msg,
                "time": time.time(),
            })
            if len(self._recent) > 10:
                self._recent = self._recent[-10:]

    def check_for_pattern(self) -> Optional[dict]:
        """Look for recurring command chains. Returns a suggestion dict or None."""
        with self._lock:
            chain = list(self._recent)

        if len(chain) < MIN_CHAIN_FOR_SUGGEST:
            return None

        # Build a fingerprint: (intent, target_app/action) pairs
        finger = [(c["intent"], self._normalize(c)) for c in chain]

        # Check for same-app patterns (e.g., always opening + searching in Chrome)
        app_counts: dict = {}
        for intent, app in finger:
            if app:
                app_counts[app] = app_counts.get(app, 0) + 1
        best_app = max(app_counts, key=app_counts.get) if app_counts else None
        if best_app and app_counts[best_app] >= MIN_CHAIN_FOR_SUGGEST:
            # Suggest creating a reflex for this app
            sig = str(finger[-3:])
            if sig in self._suggestions_seen:
                return None
            self._suggestions_seen.add(sig)
            sample_commands = [c["text"] for c in chain[-3:] if best_app in c.get("text", "")]
            match_phrase = sample_commands[0] if sample_commands else f"work in {best_app}"
            return {
                "type": "app_pattern",
                "app": best_app,
                "match_phrase": match_phrase,
                "chain": [c["text"] for c in chain[-MIN_CHAIN_FOR_SUGGEST:]],
            }

        return None

    def _normalize(self, cmd: dict) -> str:
        text = cmd.get("text", "").lower()
        params = cmd.get("params", {})
        app = params.get("app", "") or params.get("target", "")
        if app:
            return app.lower().strip()
        for known_app in ["chrome", "brave", "notepad", "vscode", "terminal",
                          "calculator", "spotify", "word", "excel"]:
            if known_app in text:
                return known_app
        return ""

    def save_skill(self, name: str, steps: list[str], match_phrase: str) -> bool:
        """Save a learned skill as a JSON reflex file."""
        skill = {
            "name": name,
            "type": "chained",
            "match": match_phrase,
            "steps": [{"action": s} for s in steps],
            "created": time.time(),
        }
        safe = re.sub(r'[^a-z0-9]+', '_', name.lower()).strip('_')
        path = SKILLS_DIR / f"{safe}.json"
        try:
            with open(path, "w") as f:
                json.dump(skill, f, indent=2)
            logger.info(f"Saved skill: {path}")
            return True
        except Exception as e:
            logger.error(f"Failed to save skill: {e}")
            return False

    def _start_curator(self):
        def _loop():
            while True:
                time.sleep(CURATE_INTERVAL)
                try:
                    self._curate_once()
                except Exception as e:
                    logger.debug(f"Curator pass failed: {e}")
        threading.Thread(target=_loop, daemon=True).start()

    def _curate_once(self):
        """Background curator: find duplicate/similar reflexes and suggest merges."""
        if not self._planner:
            return
        reflexes = list(self._planner._reflexes.items())
        duplicates = []
        for i, (name_a, _) in enumerate(reflexes):
            for j, (name_b, _) in enumerate(reflexes):
                if i >= j:
                    continue
                score = rapidfuzz.fuzz.ratio(name_a.lower(), name_b.lower())
                if score > 80:
                    duplicates.append((name_a, name_b, score))
        if duplicates:
            logger.info(f"Curator: found {len(duplicates)} potential duplicate reflex pairs")


def get_skill_learner(planner=None, feedback=None) -> SkillLearner:
    return SkillLearner(planner, feedback)
