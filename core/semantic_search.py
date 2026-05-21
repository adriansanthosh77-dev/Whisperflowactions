import os
import io
import json
import time
import logging
import threading
import numpy as np
import onnxruntime as ort
from pathlib import Path
from typing import List, Tuple, Optional
from tokenizers import Tokenizer
from utils.download_utils import download_file

logger = logging.getLogger(__name__)

MODEL_CACHE_DIR = Path(__file__).parent.parent / "models" / "semantic-search"
MODEL_ONNX_URL = "https://huggingface.co/Xenova/all-MiniLM-L6-v2/resolve/main/onnx/model.onnx"
TOKENIZER_URL = "https://huggingface.co/Xenova/all-MiniLM-L6-v2/resolve/main/tokenizer.json"
EMBEDDING_DIM = 384


class EmbeddingEngine:
    def __init__(self):
        self._session: Optional[ort.InferenceSession] = None
        self._tokenizer: Optional[Tokenizer] = None
        self._loaded = False

    def ensure_loaded(self):
        if self._loaded:
            return
        MODEL_CACHE_DIR.mkdir(parents=True, exist_ok=True)
        model_path = MODEL_CACHE_DIR / "model.onnx"
        tokenizer_path = MODEL_CACHE_DIR / "tokenizer.json"

        if not model_path.exists():
            logger.info("Downloading MiniLM ONNX model (~23MB)...")
            download_file(MODEL_ONNX_URL, str(model_path), retries=3, timeout=60)
        if not tokenizer_path.exists():
            download_file(TOKENIZER_URL, str(tokenizer_path), retries=3, timeout=30)

        self._tokenizer = Tokenizer.from_file(str(tokenizer_path))
        if self._tokenizer is None:
            raise RuntimeError("Failed to load tokenizer")

        sess_options = ort.SessionOptions()
        sess_options.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
        sess_options.intra_op_num_threads = 2
        self._session = ort.InferenceSession(str(model_path), sess_options, providers=["CPUExecutionProvider"])
        self._loaded = True
        logger.info("Semantic search engine loaded (384-d embeddings)")

    def embed(self, text: str) -> np.ndarray:
        self.ensure_loaded()
        tokens = self._tokenizer.encode(text)
        input_ids = np.array([tokens.ids], dtype=np.int64)
        attention_mask = np.array([tokens.attention_mask], dtype=np.int64)
        token_type_ids = np.zeros_like(input_ids)

        ort_inputs = {
            "input_ids": input_ids,
            "attention_mask": attention_mask,
            "token_type_ids": token_type_ids,
        }
        outputs = self._session.run(None, ort_inputs)
        token_embeddings = outputs[0]

        input_mask_expanded = np.expand_dims(attention_mask.astype(np.float32), axis=-1)
        sum_embeddings = np.sum(token_embeddings * input_mask_expanded, axis=1)
        sum_mask = np.clip(np.sum(input_mask_expanded, axis=1), 1e-9, None)
        mean_pooled = sum_embeddings / sum_mask

        norm = np.linalg.norm(mean_pooled, axis=1, keepdims=True)
        normalized = mean_pooled / np.clip(norm, 1e-9, None)
        return normalized[0].astype(np.float32)

    def compute_similarity(self, a: np.ndarray, b: np.ndarray) -> float:
        return float(np.dot(a, b))

    def search(
        self, query: str, candidates: List[Tuple[np.ndarray, str, float]], top_k: int = 5
    ) -> List[Tuple[str, float]]:
        if not candidates:
            return []
        q_vec = self.embed(query)
        scored = []
        for vec, text, _ in candidates:
            sim = self.compute_similarity(q_vec, vec)
            scored.append((text, sim))
        scored.sort(key=lambda x: x[1], reverse=True)
        return [(t, s) for t, s in scored[:top_k] if s > 0.3]


_ENGINE = None
_ENGINE_LOCK = threading.Lock()


def get_embedding_engine():
    global _ENGINE
    if _ENGINE is None:
        with _ENGINE_LOCK:
            if _ENGINE is None:
                _ENGINE = EmbeddingEngine()
    return _ENGINE
