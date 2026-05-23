"""
audio_capture.py — Microphone input with Voice Activity Detection (VAD)

Uses sounddevice (alternative to PyAudio) for better compatibility with Python 3.12+.
Listens until silence, then returns raw PCM audio bytes.
"""

import io
import math
import time
import wave
import logging
import array
import os
import threading
from collections import deque
import sounddevice as sd
from typing import Optional

try:
    import webrtcvad
except ImportError:
    webrtcvad = None

logger = logging.getLogger(__name__)

# Audio config — must match webrtcvad requirements (10/20/30ms frames)
SAMPLE_RATE = 16000     # Hz
CHANNELS = 1            # mono
SAMPLE_WIDTH = 2        # 16-bit PCM
FRAME_DURATION_MS = 30  # 10, 20, or 30 ms frames for webrtcvad
FRAME_SIZE = int(SAMPLE_RATE * FRAME_DURATION_MS / 1000)  # samples per frame

# Silence detection config
MAX_RECORDING_FRAMES = 600      # max ~18s of audio
MIN_SPEECH_FRAMES = 8           # require 240ms voiced speech (filter breaths/key clicks)


def _command_silence_frames(speech_frames: int) -> int:
    """Adaptive silence timeout for command mode (PTT).
    Shorter speech → faster cutoff for snappy UX.
    Longer speech → allow more time for natural pauses."""
    if speech_frames < 10:
        return int(400 / FRAME_DURATION_MS)      # 400ms (13 frames)
    if speech_frames < 30:
        return int(600 / FRAME_DURATION_MS)      # 600ms (20 frames)
    if speech_frames < 60:
        return int(800 / FRAME_DURATION_MS)      # 800ms (27 frames)
    return int(1000 / FRAME_DURATION_MS)         # 1000ms (33 frames)


def _dictation_silence_frames(elapsed_ms: int) -> int:
    """Conservative silence timeout for dictation mode.
    Longer pauses needed between sentences without clipping."""
    if elapsed_ms < 500:
        return 8                                   # 240ms minimum
    if elapsed_ms < 2000:
        return 15                                  # 450ms
    return 20                                      # 600ms

# Pre-roll: keep last 180ms of audio before speech is detected
PREROLL_FRAMES = 6
# Ambient noise sampling
NOISE_SAMPLE_FRAMES = 6
ENERGY_THRESHOLD_MULTIPLIER = 1.2
FALLBACK_RMS_THRESHOLD = 250

# Silero VAD config
_VAD_THRESHOLD = float(os.getenv("VAD_THRESHOLD", "0.2"))
PTT_FAST_VAD = os.getenv("PTT_FAST_VAD", "true").strip().lower() not in ("0", "false", "no")


class AudioCapture:
    def __init__(self, vad_aggressiveness: int = 2, energy_callback=None):
        self.webrtc_vad = webrtcvad.Vad(vad_aggressiveness) if webrtcvad else None
        self._silero_vad = None
        self._silero_lock = threading.Lock()
        self._stop_signal = False
        self._noise_floor: Optional[float] = None
        self._ring = deque(maxlen=PREROLL_FRAMES)
        self._energy_callback = energy_callback
        self._energy_counter = 0
        # Pre-warm Silero VAD in background so first frame isn't delayed
        threading.Thread(target=self._get_silero_vad, daemon=True).start()
        # Log audio device info for diagnostics
        try:
            device_info = sd.query_devices(device=None, kind='input')
            logger.info(f"Audio device: {device_info['name']} (channels={device_info['max_input_channels']}, sr={device_info['default_samplerate']})")
        except Exception as e:
            logger.warning(f"Audio device query failed: {e}")

    def _get_silero_vad(self):
        """Lazy-load Silero VAD on first use (ONNX mode, ~2s load once)."""
        if self._silero_vad is not None:
            return self._silero_vad
        with self._silero_lock:
            if self._silero_vad is None:
                try:
                    from silero_vad import load_silero_vad
                    self._silero_vad = load_silero_vad(onnx=True)
                    logger.info("Silero VAD loaded (ONNX mode).")
                except Exception as e:
                    logger.warning(f"Silero VAD failed to load: {e}")
        return self._silero_vad

    def stop(self):
        self._stop_signal = True

    def get_current_energy(self) -> float:
        return self._noise_floor or 0.0

    def get_noise_floor(self) -> float:
        return self._noise_floor or FALLBACK_RMS_THRESHOLD

    def _sample_noise_floor(self, stream) -> tuple[float, list[bytes]]:
        """Sample ambient noise level. Returns (threshold, saved_frames).
        Warmed-up frames are discarded (stale buffer), but noise sample frames
        are returned so they can be fed into the pre-roll buffer."""
        discard = 2
        for _ in range(discard):
            stream.read(FRAME_SIZE)
        rms_values = []
        saved = []
        for _ in range(NOISE_SAMPLE_FRAMES):
            raw, _ = stream.read(FRAME_SIZE)
            raw_bytes = bytes(raw)
            saved.append(raw_bytes)
            rms = self._rms(raw_bytes)
            if rms > 0:
                rms_values.append(rms)
        if rms_values:
            ambient = sum(rms_values) / len(rms_values)
            threshold = ambient * ENERGY_THRESHOLD_MULTIPLIER
            logger.info(f"Noise floor: ambient={ambient:.0f} threshold={threshold:.0f} saved={len(saved)} frames ({len(saved)*FRAME_DURATION_MS}ms)")
            return threshold, saved
        return FALLBACK_RMS_THRESHOLD, saved

    def _rms(self, raw_pcm: bytes) -> float:
        shorts = array.array('h', raw_pcm)
        if not shorts:
            return 0.0
        sum_sq = sum(float(s) ** 2 for s in shorts)
        return math.sqrt(sum_sq / len(shorts))

    def record_until_silence(self, push_to_talk: bool = False, early_audio_callback=None) -> Optional[bytes]:
        self._stop_signal = False
        mode_str = "PTT" if push_to_talk else "OPEN"
        logger.info(f"[AUDIO] ── Starting recording (mode={mode_str}) ──")

        frames = []
        self._ring.clear()
        silence_count = 0
        speech_started = False
        speech_frame_count = 0
        noise_threshold = FALLBACK_RMS_THRESHOLD
        end_reason = "unknown"
        early_fired = False
        last_early_frame = 0

        min_speech = MIN_SPEECH_FRAMES if push_to_talk else 4
        ptt_deadline = time.time() + 10 if push_to_talk else None
        t_record_start = time.time()

        try:
            with sd.RawInputStream(samplerate=SAMPLE_RATE, blocksize=FRAME_SIZE,
                                   device=None, channels=CHANNELS, dtype='int16') as stream:
                t_noise_start = time.time()
                noise_threshold, noise_frames = self._sample_noise_floor(stream)
                # Prime pre-roll with noise sample frames so they aren't lost
                for fb in noise_frames:
                    self._ring.append(fb)
                self._noise_floor = noise_threshold / ENERGY_THRESHOLD_MULTIPLIER
                logger.info(f"[AUDIO] noise_threshold={noise_threshold:.2f} sampled_in={time.time()-t_noise_start:.3f}s pre_roll_primed={len(noise_frames)}")

                frame_count = 0
                while True:
                    if self._stop_signal:
                        end_reason = "stop_signal"
                        break
                    if ptt_deadline and time.time() > ptt_deadline:
                        end_reason = "ptt_deadline"
                        logger.warning(f"[AUDIO] PTT 10s hard cap reached")
                        break

                    raw, overflowed = stream.read(FRAME_SIZE)
                    raw_bytes = bytes(raw)
                    frame_count += 1
                    rms = self._rms(raw_bytes)

                    if frame_count <= 5 or frame_count % 30 == 0:
                        sr_str = "SPEECH" if speech_started else "PRE"
                        logger.info(f"[AUDIO] frame#{frame_count} {sr_str} rms={rms:.1f} noise_thr={noise_threshold:.0f} speech_ct={speech_frame_count} silence_ct={silence_count}")

                    # Send RMS to HUD every ~90ms
                    if self._energy_callback:
                        self._energy_counter += 1
                        if self._energy_counter >= 3:
                            self._energy_counter = 0
                            self._energy_callback(rms)

                    self._ring.append(raw_bytes)

                    is_speech = (
                        self._is_speech_fast(raw_bytes, noise_threshold)
                        if push_to_talk and PTT_FAST_VAD
                        else self._is_speech(raw_bytes, noise_threshold)
                    )

                    if push_to_talk:
                        if is_speech:
                            if not speech_started:
                                pre_roll = list(self._ring)
                                frames.extend(pre_roll)
                                speech_started = True
                                logger.info(f"[AUDIO] Speech STARTED (VAD) — pre_roll={len(pre_roll)} frames pre_roll_dur={len(pre_roll)*FRAME_DURATION_MS}ms")
                            frames.append(raw_bytes)
                            speech_frame_count += 1
                            silence_count = 0
                            # Fire early audio callback every ~720ms of speech for streaming STT captions
                            if early_audio_callback and speech_frame_count >= 24 and (speech_frame_count - last_early_frame >= 24):
                                last_early_frame = speech_frame_count
                                early_wav = self._frames_to_wav(frames)
                                logger.info(f"[AUDIO] Partial STT trigger at {speech_frame_count*FRAME_DURATION_MS}ms ({len(frames)} frames)")
                                threading.Thread(target=early_audio_callback, args=(early_wav,), daemon=True).start()
                        elif speech_started:
                            frames.append(raw_bytes)
                            silence_count += 1
                            adaptive_limit = _command_silence_frames(speech_frame_count)
                            if silence_count >= adaptive_limit:
                                silence_ms = adaptive_limit * FRAME_DURATION_MS
                                end_reason = f"adaptive_silence_{silence_ms}ms"
                                logger.info(f"[AUDIO] {silence_ms}ms silence after speech (speech_frames={speech_frame_count}), ending")
                                break
                        elif len(frames) >= MAX_RECORDING_FRAMES:
                            end_reason = "max_frames_ptt"
                            logger.warning("[AUDIO] PTT max frames reached")
                            break
                    else:
                        if is_speech:
                            if not speech_started:
                                pre_roll = list(self._ring)
                                frames.extend(pre_roll)
                                speech_started = True
                                logger.info(f"[AUDIO] Speech STARTED (VAD) — pre_roll={len(pre_roll)} frames")
                            frames.append(raw_bytes)
                            silence_count = 0
                            speech_frame_count += 1
                        elif speech_started:
                            frames.append(raw_bytes)
                            silence_count += 1
                            elapsed_ms = speech_frame_count * FRAME_DURATION_MS
                            effective_limit = _dictation_silence_frames(elapsed_ms)
                            if silence_count >= effective_limit:
                                silence_ms = effective_limit * FRAME_DURATION_MS
                                end_reason = f"dictation_silence_{silence_ms}ms"
                                logger.info(f"[AUDIO] {silence_ms}ms dictation silence (speech_frames={speech_frame_count}), ending")
                                break

                    if len(frames) >= MAX_RECORDING_FRAMES:
                        end_reason = "max_frames_global"
                        logger.warning("[AUDIO] Max recording duration reached")
                        break

        except Exception as e:
            logger.error(f"[AUDIO] Microphone error: {e}")
            return None

        t_record_end = time.time()
        total_ms = len(frames) * FRAME_DURATION_MS
        total_time = (t_record_end - t_record_start) * 1000
        logger.info(f"[AUDIO] Recording ended: frames={len(frames)} dur={total_ms}ms wall={total_time:.0f}ms speech_frames={speech_frame_count} reason={end_reason}")
        if speech_frame_count < min_speech:
            logger.info(f"[AUDIO] No meaningful speech ({speech_frame_count} frames < min {min_speech})")
            return None

        logger.info(f"[AUDIO] Captured {len(frames)} frames ({total_ms}ms, {total_time:.0f}ms wall)")
        return self._frames_to_wav(frames)

    def _is_speech(self, raw_pcm: bytes, noise_threshold: float = FALLBACK_RMS_THRESHOLD) -> bool:
        # Stage 1: Energy gate (free, sub-ms) — filter silence and low noise
        rms = self._rms(raw_pcm)
        if rms < noise_threshold * 0.5:
            return False

        # Stage 2: Silero VAD (accurate, ~1-5ms) — primary detector
        silero = self._get_silero_vad()
        if silero is not None:
            try:
                import numpy as np
                audio_float = np.frombuffer(raw_pcm, dtype=np.int16).astype(np.float32) / 32768.0
                if len(audio_float) >= 256:
                    import torch
                    prob = silero(torch.from_numpy(audio_float), 16000).item()
                    return prob > _VAD_THRESHOLD
            except Exception:
                pass

        # Stage 3: webrtcvad fallback (if available)
        if self.webrtc_vad:
            try:
                return self.webrtc_vad.is_speech(raw_pcm, SAMPLE_RATE)
            except Exception:
                pass

        # Stage 4: Energy-only fallback
        return rms > noise_threshold

    def _is_speech_fast(self, raw_pcm: bytes, noise_threshold: float = FALLBACK_RMS_THRESHOLD) -> bool:
        rms = self._rms(raw_pcm)
        # Stage 1: Energy gate (free)
        if rms < noise_threshold * 0.25:
            return False

        # Stage 2: Silero VAD (accurate, ~1-5ms)
        silero = self._get_silero_vad()
        if silero is not None:
            try:
                import numpy as np
                audio_float = np.frombuffer(raw_pcm, dtype=np.int16).astype(np.float32) / 32768.0
                if len(audio_float) >= 256:
                    import torch
                    prob = silero(torch.from_numpy(audio_float), 16000).item()
                    return prob > _VAD_THRESHOLD
            except Exception:
                pass

        # Stage 3: webrtcvad fallback
        if self.webrtc_vad:
            try:
                return self.webrtc_vad.is_speech(raw_pcm, SAMPLE_RATE)
            except Exception:
                pass
        # Stage 4: Energy-only fallback (only reached if Silero/webrtc unavailable)
        return rms > noise_threshold

    def calculate_vibe_urgency(self, wav_bytes: bytes) -> float:
        try:
            rms = self._rms(wav_bytes)
            if rms > 2000:
                return 0.9
            if rms > 1000:
                return 0.5
            return 0.1
        except Exception:
            return 0.0

    def _frames_to_wav(self, frames: list[bytes]) -> bytes:
        buf = io.BytesIO()
        with wave.open(buf, "wb") as wf:
            wf.setnchannels(CHANNELS)
            wf.setsampwidth(SAMPLE_WIDTH)
            wf.setframerate(SAMPLE_RATE)
            wf.writeframes(b"".join(frames))
        return buf.getvalue()

    def cleanup(self):
        pass
