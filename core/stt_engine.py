"""
stt_engine.py — Dual-model STT for speed + accuracy

Short speech (<3s, reflexes): tiny.en for fast execution
Long speech (>3s, dictation): medium/large quantized for word-perfect accuracy
"""

import os
import time
import logging
import threading
import io
import wave
import numpy as np
from typing import Optional
from faster_whisper import WhisperModel

os.environ["KMP_DUPLICATE_LIB_OK"] = "TRUE"

logger = logging.getLogger(__name__)


def get_hardware_config():
    cpu_count = os.cpu_count() or 4
    threads = int(os.getenv("STT_THREADS", cpu_count))
    device = "cpu"
    compute_type = "int8"

    try:
        import torch
        if torch.cuda.is_available():
            device = "cuda"
            compute_type = "float16"
            logger.info("GPU: CUDA detected")
        elif hasattr(torch.backends, "mps") and torch.backends.mps.is_available():
            device = "mps"
            compute_type = "float16"
            logger.info("GPU: MPS detected")
    except ImportError:
        pass

    return device, compute_type, threads


DEVICE, COMPUTE_TYPE, THREADS = get_hardware_config()

STT_PROVIDER = os.getenv("STT_PROVIDER", "whisper").strip().lower()
WHISPER_LANGUAGE = os.getenv("WHISPER_LANGUAGE", "en").strip().lower()
STT_MODEL_SHORT = os.getenv("STT_MODEL_SHORT", "base.en").strip()
STT_MODEL_LONG = os.getenv("STT_MODEL_LONG", "medium.en").strip()
LONG_PHRASE_THRESHOLD = float(os.getenv("STT_LONG_THRESHOLD", "2.0"))
LOW_CONF_THRESHOLD = float(os.getenv("STT_LOW_CONF_THRESHOLD", "0.6"))
PARAKEET_RETRIES = int(os.getenv("PARAKEET_RETRIES", "1"))
MIN_STT_SPEECH_SECONDS = float(os.getenv("MIN_STT_SPEECH_SECONDS", "0.7"))
SHORT_STT_FALLBACK_LOAD = os.getenv("SHORT_STT_FALLBACK_LOAD", "false").strip().lower() in ("1", "true", "yes")

REFLEX_PROMPTS = (
    "JARVIS, assistant, computer, hello, hi, thanks, thank you, open, close, "
    "search for, navigate to, type, press, notepad, browser, chrome, vscode, "
    "terminal, screenshot, volume, brightness, summarize, explain, "
    "what is, tell me about, teach me, help, "
    "start dictation, stop dictation, go to sleep, wake up"
)

HALLUCINATION_PATTERNS = [
    r"\[.*?\]",
    r"\(.*?\)",
    "Thanks for watching",
    "Please subscribe",
    r"\byou,\s*you(?:,\s*you)*\b",
    r"\byou[!,.]?\s+you\b",
]


class STTResult:
    def __init__(self, text: str, words: list, confidence: float,
                 low_confidence: bool, low_conf_words: list,
                 model_used: str, duration: float, error: str = ""):
        self.text = text
        self.words = words
        self.confidence = confidence
        self.low_confidence = low_confidence
        self.low_conf_words = low_conf_words
        self.model_used = model_used
        self.duration = duration
        self.error = error

    def __bool__(self):
        return bool(self.text)

    def __str__(self):
        return self.text


class STTEngine:
    _tiny_model = None
    _large_model = None
    _tiny_lock = threading.Lock()
    _large_lock = threading.Lock()
    _large_ready = threading.Event()

    def __init__(self):
        if STT_PROVIDER == "parakeet":
            # Quick Parakeet health check (file existence, <1s)
            threading.Thread(target=self._check_parakeet_health, daemon=True).start()
            # Eagerly load Parakeet at boot so first command gets full speed
            threading.Thread(target=self._warm_parakeet, daemon=True).start()
        elif STT_PROVIDER == "hybrid":
            # Both Parakeet and Whisper large needed
            threading.Thread(target=self._check_parakeet_health, daemon=True).start()
            threading.Thread(target=self._warm_parakeet, daemon=True).start()
            threading.Thread(target=self._warm_large, daemon=True).start()
        else:
            threading.Thread(target=self._load_tiny, daemon=True).start()
            threading.Thread(target=self._warm_large, daemon=True).start()
            # Warm up faster-whisper with a dummy call after model loads
            threading.Thread(target=self._warm_fw_tiny, daemon=True).start()
        logger.info(
            f"STT: short={STT_MODEL_SHORT}, long={STT_MODEL_LONG}, "
            f"threshold={LONG_PHRASE_THRESHOLD}s, "
            f"{THREADS} threads, {DEVICE}/{COMPUTE_TYPE}, "
            f"provider={STT_PROVIDER}"
        )

    def _load_tiny(self):
        if STTEngine._tiny_model is not None:
            return
        with STTEngine._tiny_lock:
            if STTEngine._tiny_model is None:
                logger.info(f"Loading short model: {STT_MODEL_SHORT}")
                STTEngine._tiny_model = WhisperModel(
                    STT_MODEL_SHORT,
                    device=DEVICE,
                    compute_type=COMPUTE_TYPE,
                    cpu_threads=THREADS,
                    download_root="models",
                )
                logger.info(f"Short model ready: {STT_MODEL_SHORT}")

    def _warm_large(self):
        """Background warm-up of large model — never blocks tiny model.
        Only loads if model is already downloaded locally."""
        import os as _os
        model_dir = _os.path.join("models", f"models--{STT_MODEL_LONG.replace('/', '--')}")
        snapshots = _os.path.join(model_dir, "snapshots")
        has_files = _os.path.isdir(snapshots)
        if has_files:
            found = False
            for entry in _os.listdir(snapshots):
                ep = _os.path.join(snapshots, entry)
                if _os.path.isdir(ep) and len([f for f in _os.listdir(ep) if f.endswith(".bin")]) >= 2:
                    found = True
                    break
            has_files = found
        if not has_files:
            logger.info(f"Long model {STT_MODEL_LONG} not cached locally, skipping warm-up (will load on demand)")
            STTEngine._large_ready.set()
            return
        try:
            logger.info(f"Warming long model: {STT_MODEL_LONG} (background)")
            if STTEngine._large_model is None:
                with STTEngine._large_lock:
                    if STTEngine._large_model is None:
                        STTEngine._large_model = WhisperModel(
                            STT_MODEL_LONG,
                            device=DEVICE,
                            compute_type=COMPUTE_TYPE,
                            cpu_threads=THREADS,
                            download_root="models",
                        )
            logger.info(f"Long model ready: {STT_MODEL_LONG}")
        except Exception as e:
            logger.warning(f"Long model warm-up failed, using short only: {e}")
        finally:
            STTEngine._large_ready.set()

    def _warm_fw_tiny(self):
        """Run a dummy transcription at boot to pay faster-whisper init cost once."""
        try:
            import numpy as np
            model = self._get_tiny()
            if model is None:
                return
            # 0.1s of silence to trigger any one-time init
            silence = np.zeros(1600, dtype=np.float32)
            list(model.transcribe(silence, language="en", beam_size=1, vad_filter=False))
            logger.info("faster-whisper tiny warmed up.")
        except Exception as e:
            logger.debug(f"faster-whisper warm-up skipped: {e}")

    def _check_parakeet_health(self):
        """Quick health check for Parakeet (file existence, <1s).
        Sets _parakeet_healthy flag without loading the model.
        Model loads at boot via _warm_parakeet."""
        try:
            from core.stt_parakeet import check_parakeet_health
            healthy, reason = check_parakeet_health()
            self._parakeet_healthy = healthy
            self._parakeet_health_reason = reason
            if healthy:
                logger.info("Parakeet model cached, will load on demand.")
        except Exception as e:
            self._parakeet_healthy = False
            self._parakeet_health_reason = str(e)

    def _warm_parakeet(self):
        """Eagerly load Parakeet model at boot so first command is fast."""
        try:
            from core.stt_parakeet import get_parakeet_stt
            pk = get_parakeet_stt(lazy=True)
            if pk and not pk.is_loaded():
                logger.info("Eagerly loading Parakeet model (FP32) at boot (~10s)...")
                pk._load_model()
                logger.info("Parakeet model loaded at boot")
        except Exception as e:
            logger.warning(f"Parakeet warm load failed: {e}")

    def is_ready(self) -> bool:
        """Check if STT engine is ready for transcribing."""
        if STT_PROVIDER in ("parakeet", "hybrid"):
            from core.stt_parakeet import get_parakeet_stt
            pk = get_parakeet_stt(lazy=True)
            return pk.is_loaded() if pk else False
        return self._tiny_model is not None

    def _preprocess_audio(self, wav_bytes: bytes) -> bytes:
        """Lightweight denoising + normalization before STT.
        Returns processed WAV bytes."""
        from core.stt_parakeet import preprocess_audio
        return preprocess_audio(wav_bytes, target_rms=0.15)

    def _get_tiny(self):
        if STTEngine._tiny_model is None:
            self._load_tiny()
        return STTEngine._tiny_model

    def has_whisper(self) -> bool:
        """True if Whisper tiny was loaded (Parakeet-only mode returns False)."""
        return STTEngine._tiny_model is not None

    def _get_large(self):
        if STTEngine._large_model is None:
            STTEngine._large_ready.wait(timeout=60)
        return STTEngine._large_model

    def _audio_duration(self, wav_bytes: bytes) -> float:
        try:
            if wav_bytes[:4] == b"RIFF":
                with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
                    frames = wf.getnframes()
                    rate = wf.getframerate()
                    return frames / rate if rate > 0 else 0.0
        except Exception:
            pass
        return 0.0

    def _is_simple_command(self, text: str) -> bool:
        """Quick check if text is a simple command Parakeet can handle fine.
        Complex queries (chat, summarize, explain, etc.) need Whisper accuracy."""
        if not text:
            return True
        lower = text.lower().strip().strip(".,!?")
        from core.brain_router import detect_task_type
        task_type = detect_task_type(text)
        # "general" means no specific keyword matched → likely complex/open-ended
        # Action keywords Parakeet handles well regardless of task_type label
        action_keywords = ("search ", "open ", "close ", "type ", "press ",
                           "volume ", "brightness ", "scroll ", "click ",
                           "go to ", "navigate ", "launch ", "play ", "stop ",
                           "mute ", "unmute ", "lock ", "shutdown", "restart",
                           "screenshot", "minimize", "maximize", "switch to",
                           "start dictation", "stop dictation")
        if lower.startswith(action_keywords):
            return True
        # Short commands (<4 words) are almost always simple
        if len(lower.split()) < 4:
            return True
        # Known reflex/fast-plan commands
        from core.planner import _fast_plan
        return bool(_fast_plan(text))

    def _transcribe_parakeet(self, wav_bytes: bytes, duration: float, start: float) -> Optional[STTResult]:
        """Transcribe with Parakeet. Returns STTResult or None."""
        from core.stt_parakeet import get_parakeet_stt
        pk = get_parakeet_stt(lazy=True)
        if not pk.is_loaded():
            logger.warning("Parakeet not loaded yet — blocking load")
            pk._load_model()

        last_error = None
        for attempt in range(1, PARAKEET_RETRIES + 1):
            try:
                result = pk.transcribe(wav_bytes, audio_duration=duration)
                if result:
                    text, confidence = result
                    elapsed = time.time() - start
                    logger.info(f"Parakeet: '{text[:60]}' conf={confidence:.2f} in {elapsed:.2f}s")
                    return STTResult(text=text, words=[], confidence=confidence,
                                     low_confidence=confidence < LOW_CONF_THRESHOLD,
                                     low_conf_words=[], model_used="parakeet", duration=elapsed)
                last_error = "empty result"
            except Exception as e:
                last_error = str(e)
                logger.warning(f"Parakeet attempt {attempt} failed: {e}")
                if attempt < PARAKEET_RETRIES:
                    time.sleep(0.5)
        logger.warning(f"Parakeet failed after {PARAKEET_RETRIES} attempts — returning error")
        return STTResult(text="", words=[], confidence=0.0,
                         low_confidence=True, low_conf_words=[],
                         model_used="parakeet", duration=time.time() - start,
                         error=f"Parakeet failed: {last_error}")

    def transcribe(self, wav_bytes: bytes, on_segment: callable = None) -> Optional[STTResult]:
        start = time.time()
        if not wav_bytes:
            return None

        # Trim to check speech duration (shared path for all providers)
        from core.stt_parakeet import trim_silence
        _, speech_dur = trim_silence(wav_bytes)
        if speech_dur <= 0:
            return None
        if speech_dur < MIN_STT_SPEECH_SECONDS:
            logger.info("STT skipped: speech %.2fs below minimum %.2fs",
                        speech_dur, MIN_STT_SPEECH_SECONDS)
            return None

        # ── Hybrid: Parakeet first, then check if we need Whisper ──
        if STT_PROVIDER == "hybrid":
            pk_result = self._transcribe_parakeet(wav_bytes, speech_dur, start)
            if pk_result and pk_result.text and self._is_simple_command(pk_result.text):
                return pk_result
            # Complex query → fall back to Whisper large for better accuracy
            logger.info("STT hybrid: complex intent → Whisper large")
            audio = self._decode_audio(wav_bytes)
            if audio is None or audio.size == 0:
                return pk_result
            return self._fallback_whisper(audio, wav_bytes, speech_dur, start, on_segment)

        # ── Parakeet path (exclusive) ──
        if STT_PROVIDER == "parakeet":
            return self._transcribe_parakeet(wav_bytes, speech_dur, start)

        # ── Whisper path ──
        wav_bytes = self._preprocess_audio(wav_bytes)
        audio = self._decode_audio(wav_bytes)
        if audio is None or audio.size == 0:
            return None
        return self._fallback_whisper(audio, wav_bytes, speech_dur, start, on_segment)

    def _fallback_whisper(self, audio, wav_bytes: bytes, duration: float, start: float,
                          on_segment: callable = None) -> Optional[STTResult]:
        """Whisper fallback path. Used either as primary (STT_PROVIDER=whisper)
        or as fallback when Parakeet fails."""
        is_long = duration > LONG_PHRASE_THRESHOLD

        if is_long:
            model = self._get_large()
            model_name = STT_MODEL_LONG
            prompt = None
            silence_ms = 1500
        else:
            model = self._get_tiny()
            model_name = STT_MODEL_SHORT
            prompt = REFLEX_PROMPTS
            silence_ms = 500

        if model is None:
            model = self._get_tiny()
            model_name = STT_MODEL_SHORT
            prompt = REFLEX_PROMPTS
            silence_ms = 500

        try:
            segments, info = model.transcribe(
                audio,
                beam_size=5,
                language=WHISPER_LANGUAGE if WHISPER_LANGUAGE != "auto" else None,
                vad_filter=True,
                vad_parameters=dict(
                    threshold=0.5,
                    min_speech_duration_ms=100,
                    min_silence_duration_ms=silence_ms,
                ),
                initial_prompt=prompt,
                word_timestamps=True,
            )

            text_parts = []
            all_words = []
            total_prob = 0.0
            word_count = 0

            for segment in segments:
                text_parts.append(segment.text)
                if on_segment:
                    on_segment(segment.text)
                if segment.words:
                    for w in segment.words:
                        prob = getattr(w, "probability", 1.0)
                        all_words.append({"word": w.word, "probability": prob})
                        total_prob += prob
                        word_count += 1

            raw_text = " ".join(text_parts).strip()
            if not raw_text:
                return None

            cleaned = self._clean_text(raw_text)
            avg_conf = total_prob / word_count if word_count > 0 else 1.0
            low_words = [w for w in all_words if w["probability"] < LOW_CONF_THRESHOLD]

            elapsed = time.time() - start
            logger.info(
                f"STT ({model_name}): '{cleaned}' "
                f"(dur={duration:.1f}s, conf={avg_conf:.2f}, "
                f"low={len(low_words)} words, {elapsed:.2f}s)"
            )

            return STTResult(
                text=cleaned,
                words=all_words,
                confidence=avg_conf,
                low_confidence=len(low_words) > 0,
                low_conf_words=low_words,
                model_used=model_name,
                duration=duration,
            )

        except Exception as e:
            logger.error(f"STT error: {e}")
            return None

    def _decode_audio(self, wav_bytes: bytes) -> Optional[np.ndarray]:
        try:
            if wav_bytes[:4] == b"RIFF":
                with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
                    channels = wf.getnchannels()
                    sample_width = wf.getsampwidth()
                    frames = wf.readframes(wf.getnframes())
                if sample_width != 2:
                    logger.error(f"Unsupported sample width: {sample_width}")
                    return None
                audio = np.frombuffer(frames, dtype=np.int16)
                if channels > 1:
                    audio = audio.reshape(-1, channels).mean(axis=1).astype(np.int16)
            else:
                audio = np.frombuffer(wav_bytes, dtype=np.int16)
            return audio.astype(np.float32) / 32768.0
        except Exception as e:
            logger.error(f"Audio decode failed: {e}")
            return None

    def _raw_pcm_to_wav(self, raw_pcm: bytes) -> bytes:
        buf = io.BytesIO()
        with wave.open(buf, "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(16000)
            wf.writeframes(raw_pcm)
        return buf.getvalue()

    def _clean_text(self, text: str) -> str:
        import re
        for pattern in HALLUCINATION_PATTERNS:
            text = re.sub(pattern, "", text, flags=re.IGNORECASE)
        text = re.sub(r"([,.!?])\1+", r"\1", text)
        text = re.sub(r"\s+", " ", text)
        return text.strip()


def get_stt_engine():
    return STTEngine()
