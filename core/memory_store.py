import json
import os
import time
import logging
import sqlite3
import threading
import numpy as np
from pathlib import Path
from typing import List, Dict, Optional, Tuple

logger = logging.getLogger(__name__)

MEMORY_DB = Path(__file__).parent.parent / "data" / "long_term_memory.db"


class LongTermMemory:
    def __init__(self):
        self._lock = threading.Lock()
        MEMORY_DB.parent.mkdir(parents=True, exist_ok=True)
        self.conn = sqlite3.connect(str(MEMORY_DB), check_same_thread=False)
        self._init_schema()

    def _init_schema(self):
        self.conn.execute("""
            CREATE TABLE IF NOT EXISTS facts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                category TEXT DEFAULT 'general',
                fact TEXT NOT NULL,
                source TEXT DEFAULT '',
                embedding BLOB,
                timestamp REAL NOT NULL
            )
        """)
        self.conn.execute("""
            CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts USING fts5(
                fact, category, content='facts', content_rowid='id'
            )
        """)
        # Check if embedding column exists (migration for existing DBs)
        cols = [row[1] for row in self.conn.execute("PRAGMA table_info(facts)")]
        if "embedding" not in cols:
            self.conn.execute("ALTER TABLE facts ADD COLUMN embedding BLOB")
        self.conn.executescript("""
            CREATE TRIGGER IF NOT EXISTS facts_fts_insert AFTER INSERT ON facts BEGIN
                INSERT INTO facts_fts(rowid, fact, category)
                VALUES (new.id, new.fact, new.category);
            END;
            CREATE TRIGGER IF NOT EXISTS facts_fts_delete AFTER DELETE ON facts BEGIN
                INSERT INTO facts_fts(facts_fts, rowid, fact, category)
                VALUES ('delete', old.id, old.fact, old.category);
            END;
            CREATE TRIGGER IF NOT EXISTS facts_fts_update AFTER UPDATE ON facts BEGIN
                INSERT INTO facts_fts(facts_fts, rowid, fact, category)
                VALUES ('delete', old.id, old.fact, old.category);
                INSERT INTO facts_fts(rowid, fact, category)
                VALUES (new.id, new.fact, new.category);
            END;
        """)
        self.conn.commit()

    def add(self, fact: str, category: str = "general", source: str = "", embedding: Optional[bytes] = None):
        with self._lock:
            self.conn.execute(
                "INSERT INTO facts (category, fact, source, embedding, timestamp) VALUES (?, ?, ?, ?, ?)",
                (category, fact, source, embedding, time.time()),
            )
            self.conn.commit()
        logger.info(f"Learned: {fact}")

    def recall(self, query: str, limit: int = 5) -> List[str]:
        if not query:
            return []
        try:
            cursor = self.conn.execute(
                """
                SELECT fact FROM facts_fts
                WHERE facts_fts MATCH ?
                ORDER BY rank
                LIMIT ?
                """,
                (query, limit),
            )
            return [row[0] for row in cursor.fetchall()]
        except Exception as e:
            logger.debug(f"FTS recall failed: {e}")
            return []

    def get_all_embeddings(self) -> List[Tuple[np.ndarray, str, float]]:
        cursor = self.conn.execute(
            "SELECT embedding, fact, timestamp FROM facts WHERE embedding IS NOT NULL"
        )
        results = []
        for row in cursor.fetchall():
            blob, fact, ts = row
            try:
                vec = np.frombuffer(blob, dtype=np.float32)
                if vec.shape[0] == 384:
                    results.append((vec, fact, ts))
            except Exception:
                continue
        return results

    def semantic_search(self, query_vec: np.ndarray, top_k: int = 5) -> List[Tuple[str, float]]:
        candidates = self.get_all_embeddings()
        if not candidates:
            return []
        scored = []
        for vec, text, _ in candidates:
            sim = float(np.dot(query_vec, vec))
            scored.append((text, sim))
        scored.sort(key=lambda x: x[1], reverse=True)
        return [(t, s) for t, s in scored[:top_k] if s > 0.3]

    def get_all(self, category: Optional[str] = None) -> List[Dict]:
        if category:
            cursor = self.conn.execute(
                "SELECT fact, category, timestamp FROM facts WHERE category = ? ORDER BY timestamp DESC",
                (category,),
            )
        else:
            cursor = self.conn.execute(
                "SELECT fact, category, timestamp FROM facts ORDER BY timestamp DESC"
            )
        cols = ["fact", "category", "timestamp"]
        return [dict(zip(cols, row)) for row in cursor.fetchall()]

    def delete_by_id(self, fact_id: int) -> bool:
        with self._lock:
            c = self.conn.execute("DELETE FROM facts WHERE id = ?", (fact_id,))
            self.conn.commit()
            return c.rowcount > 0


_MEMORY = None
_MEMORY_LOCK = threading.Lock()


def get_memory() -> LongTermMemory:
    global _MEMORY
    if _MEMORY is None:
        with _MEMORY_LOCK:
            if _MEMORY is None:
                _MEMORY = LongTermMemory()
    return _MEMORY
