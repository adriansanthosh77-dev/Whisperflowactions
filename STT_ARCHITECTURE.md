# STT Architecture — Full Audio Pipeline

## Overview

```
MIC → VAD → Capture → WAV → STT → Intent → Execute
```

This document traces every step from microphone to action, with files, functions, timing, and known bottlenecks.

---

## 1. AUDIO CAPTURE

**File:** `core/audio_capture.py`

```
AudioCapture.record_until_silence(push_to_talk=True/False, early_audio_callback=fn)
```

### 1a. Noise Floor Sampling

```
_sample_noise_floor(stream):
  discard 2 frames (stale buffer)    ~60ms
  read 6 frames (180ms) of ambient noise
  compute RMS per frame
  threshold = avg(RMS) × 1.2
  return threshold, saved_frame_bytes
```

**Output:** `noise_threshold` — energy gate level. Any frame below `0.25 × threshold` is skipped without VAD.

### 1b. Pre-roll Ring Buffer

```
self._ring = deque(maxlen=6)     ← 6 frames × 30ms = 180ms
```

Every incoming frame goes into the ring. When VAD triggers, the last 6 frames (180ms before speech) are copied into the speech buffer. **This prevents clipping the first syllable.**

### 1c. Main Capture Loop (30ms per frame)

```
for each 30ms frame (480 samples @ 16kHz):
  1. Read 480 int16 samples from sounddevice stream
  2. Compute RMS
  3. Send RMS to HUD energy meter (every 3 frames)
  4. Append raw bytes to self._ring

  5. _is_speech_fast():
     a. Energy gate: RMS < 0.25 × noise_threshold → skip (no VAD)
     b. Silero VAD: torch tensor → sigmoid probability → > 0.2 → speech=True

  6. PTT mode (Shift held):
     speech? → copy ring buffer → append frame → speech_counter++
               → reset silence_counter
     silence? → silence_counter++ → break at 60 frames (1.8s)

  7. Open mode (dictation):
     speech? → same
     silence? → dynamic limit based on speech duration

  8. ptt_deadline? → break at 10s hard cap
     _stop_signal? → break (Shift released)

  9. Every 10th speech frame → _early_stt() callback
```

**Silero VAD Model:** 2M parameter RNN. Runs ONNX via `silero_vad` package. ~2ms per 30ms frame on CPU.

### 1d. Output

```
_frames_to_wav(frames) → WAV bytes
  channels=1, sample_width=2 (int16), framerate=16000
```

Returns `None` if `speech_frame_count < MIN_SPEECH_FRAMES` (currently 1 frame = 30ms).

### Known Bottlenecks

| Issue | Impact |
|---|---|
| Silero VAD on CPU | ~2ms/frame, negligible |
| Pre-roll only 180ms | Very short pre-roll — might clip first phoneme if VAD triggers late |
| 1.8s silence timeout | Can feel slow for short commands; user must pause 1.8s |

---

## 2. EARLY STT (Live Captions)

**Triggered in:** `audio_capture.py` main loop (every 10 speech frames ≈ 300ms speech)

```
_callback(wav_chunk):
  → orchestrator._early_stt(wav_chunk):
    → stt.transcribe(partial_wav)    ← Parakeet (~0.3s)
    → if result.text:
        early_stt_result.append(result)
        early_stt_event.set()
        overlay.send_caption(text, is_final=False)
```

**After capture ends:**
```
orchestrator._run_pipeline():
  early_stt_event.wait(timeout=1.0)   ← wait 1s for early result
  use_early = early_stt_result and early_stt_result[-1].text.strip()
  if use_early:
    stt_result = early_stt_result[-1]   ← most audio = most accurate
  else:
    stt_result = stt.transcribe(wav_bytes)   ← full STT (cold path)
```

### Timing

| Phase | Wall time |
|---|---|
| First early callback fires | ~300ms speech detected |
| Parakeet inference | ~300ms |
| Wait for early result (max) | 1.0s |
| **Fast path (early ready):** | **~300ms after speech ends** |
| **Slow path (no early):** | full Parakeet ~500ms after speech ends |

---

## 3. STT PIPELINE

**File:** `core/stt_engine.py`

### 3a. Entry

```
transcribe(wav_bytes, on_segment=None) → STTResult or None
```

Called from two places:
1. `_early_stt()` — partial WAV during speech
2. `_run_pipeline()` — full WAV after recording ends

### 3b. Trim + Duration Check

```python
from core.stt_parakeet import trim_silence
_, speech_dur = trim_silence(wav_bytes)
```

**`trim_silence`** (`stt_parakeet.py:90`):
- Frame-based (10ms windows)
- RMS threshold 0.005
- Returns `(trimmed_wav, speech_duration_seconds)`
- Only used for duration measurement — trimmed WAV **discarded** for Parakeet

**Duration rejection:**
```
speech_dur < MIN_STT_SPEECH_SECONDS (0.7s) → return None
speech_dur <= 0 → return None
```

### 3c. Provider Routing

```
STT_PROVIDER?
  ├── "hybrid" → 3d. Parakeet → 3e. Intent check → maybe 3f. Whisper
  ├── "parakeet" → 3d. Parakeet (direct)
  └── "whisper" → 3f. Whisper (direct)
```

### 3d. Parakeet Path

**File:** `core/stt_parakeet.py`

```
_transcribe_parakeet(wav_bytes, duration, start):
  pk = get_parakeet_stt()     ← singleton, loaded at boot
  pk.transcribe(wav_bytes):
    audio = np.frombuffer(raw, int16) → float32 / 32768.0
    audio = _pad_audio(audio, sr, min_duration=1.5)    ← zero-pad at end
    raw_text = model.recognize(audio, sample_rate=16000)
    text = strip_html_tags(raw_text)
    confidence = estimate_confidence(text, duration)   ← heuristic
    return (text, confidence)
```

**`_pad_audio`**: Pads with silence at end to reach 1.5s total. **Zero-padding only** — repeat padding caused word doubling.

**`estimate_confidence`** (heuristic, not model-provided):
```
0.4 × words_per_second rate score
0.2 × length score (<20 chars penalized)
0.2 × case diversity
0.2 × character diversity (anti-hallucination)
```

**Parakeet Model Details:**
```
Model: nemo-parakeet-tdt-0.6b-v3 (multilingual)
Format: ONNX via onnx-asr, FP32 (INT8 decoder always outputs blank)
Load time: ~10s (cold), 0 retries on load
Inference: ~300ms for 2s audio = 0.15x RTF
Sample rate: 16000 Hz, mono, int16 WAV
Providers: ["CPUExecutionProvider"]
```

**No preprocessing:** Parakeet receives RAW unprocessed WAV. No peak normalization, no DC removal, no noise gate. The model does its own log-mel feature normalization internally.

### 3e. Hybrid Intent Check

```
_is_simple_command(text):
  1. detect_task_type(text)         ← keyword matching from brain_router.py
     returns "general" if no match → likely complex
  2. Action keyword prefix?
     search | open | close | type | press | volume | brightness | scroll | click
     go to | navigate | launch | play | stop | mute | unmute | lock | shutdown
     start dictation | stop dictation | screenshot
  3. Short command (<4 words)?      → always simple
  4. _fast_plan(text)?              → known reflex? → always simple

Simple?  → return Parakeet result (fast path, ~500ms total)
Complex? → fallback to Whisper large (3f)
```

### 3f. Whisper Large Path

```
Transcribe with Whisper large-v3-turbo (CPU, int8):
  model = self._get_large()    ← loaded at boot (if cached)
  model.transcribe(audio, beam_size=5, language="en",
                   vad_filter=True, word_timestamps=True)
  → segments → text → STTResult
```

**Model:** `mobiuslabsgmbh/faster-whisper-large-v3-turbo`
**Inference:** ~3-8s for 5s audio on CPU
**Only used for:** complex queries in hybrid mode

### Timing Summary

| Path | STT time | Total pipeline (incl capture) |
|---|---|---|
| Early STT Parakeet (fast) | ~300ms | ~1.0s |
| Full Parakeet simple | ~500ms | ~2.0s |
| Hybrid: Parakeet → Whisper large | ~3-8s | ~5-10s |

---

## 4. INTENT CLASSIFICATION

**File:** `core/planner.py`

```
_execute_single(text, ctx):
  1. Taught workflow?     ← find_workflow(text) → exact → fuzzy → semantic
  2. Reflex?              ← can_fast_plan(text) → _fast_plan(text)
  3. General text fallback → PCExecutor.type(text)

  Then:
  planner.plan(text, ctx):
    _fast_plan(text):
      1. Exact match (dictation triggers, teach mode)
      2. Pre-compiled regex patterns (25+ patterns in _R dict)
      3. pc_reflexes dict (300+ exact phrases)
      4. Plugin reflexes
      5. Learned reflexes (taught commands)
      6. Fuzzy match (rapidfuzz token_set_ratio, cutoff=87)
      7. Semantic match (semantic_matcher.py — thesaurus + token_set_ratio)
      8. **Semantic embedding match** ← NEW (MiniLM, cosine similarity)
      9. Return [] → LLM fallback
    
    If _fast_plan returns []:
      → detect_task_type() → keyword routing
      → _smart_fallback() → pure Python fallback
      → _plan_ollama() → Ollama LLM (if available)
```

### IntentResult Fields

```python
@dataclass
class IntentResult:
    intent: IntentType       # browser_action | pc_action | chat | open_app | ...
    app: str                 # browser, chrome, notepad, youtube, ...
    target: str              # specific target
    data: dict               # operation, query, text, safety_level, ...
    confidence: float        # 0.0-1.0
    raw_text: str            # original transcription
    query: str               # extracted search query
    requires_verification: bool
    max_retries: int
    step_id: str
    depends_on: list[str]
    on_failure: str          # "abort" | "skip"
    parallel_group: str
    action: str              # structured: "search" | "open" | "type" | ...
    complexity: str          # "simple" | "complex"
    requires_llm: bool
```

---

## 5. EXECUTION

**File:** `core/action_router.py`

```
ActionRouter.route(intent, context):
  UNKNOWN/confidence<0.5 → "Couldn't understand"

  PC_ACTION / CHAT_REFLEX → PCExecutor.execute()
    launch_app → os.startfile() / platform_launch()
    type       → keyboard.write()
    press      → keyboard.press()
    screenshot → platform_screenshot()
    volume     → platform_set_volume()
    switch_window → alt+tab / PowerShell
    ...

  CHAT → ChatExecutor.execute()
    Ollama API (if available)
    Non-LLM fallback (responses)

  BROWSER_ACTION / OPEN_APP → BrowserExecutor
    open_url → navigate CDP + verification (1.5s timeout)
    search   → navigate CDP + verification (1.0s timeout)
    execute  → _browser_agent_loop (adaptive)
```

### Browser Verification (NEW)

**File:** `executors/verification.py`

```python
VerificationEngine:
  take_snapshot()           ← URL + element count + text hash
  verify_action(timeout)    ← poll URL/DOM change
  verify_navigation(timeout)← URL changed + readyState check
  verify_element_exists(css)← DOM querySelector
  verify_url_contains(text) ← URL substring check
```

All verification is **non-blocking** (log warning only, never blocks return).

---

## 6. FULL TIMING DIAGRAM

```
Shift press (T+0ms)
  │
  ├── _sample_noise_floor()        T+20ms    [120ms]
  │
  ├── Main capture loop:
  │     ├── frame 1-6 (pre-roll)    T+140ms   [180ms]
  │     ├── VAD triggers            T+200ms    [~60ms after speech starts]
  │     ├── frame 7+ (speech)       T+200ms+
  │     ├── early STT callback      T+500ms    [~300ms speech → Parakeet]
  │     │     └── Parakeet infer    T+800ms    [~300ms]
  │     │         └── early text    T+800ms    [caption on HUD]
  │     └── silence → break         T+1500ms   [1.8s silence after speech]
  │
  ├── Early result?                 T+1500ms+  [wait up to 1s]
  │     ├── YES → use early result  T+1500ms   [~100ms]
  │     └── NO → full transcribe    T+2500ms   [Parakeet ~500ms]
  │
  ├── Intent check (hybrid only)    T+2500ms   [<5ms]
  │     ├── Simple → keep Parakeet  T+2500ms
  │     └── Complex → Whisper large T+6000ms   [Parakeet + Whisper = ~3.5s extra]
  │
  ├── Context collection            T+1500ms   [parallel, already done]
  │
  ├── Reflex match                  T+2500ms   [<1ms]
  │     └── Semantic embedding      T+2520ms   [~20ms first call loads model]
  │
  ├── Route → executor              T+2550ms
  │     ├── PC action               T+2600ms   [~50ms]
  │     └── Browser action          T+3000ms   [CDP navigate ~500ms]
  │           └── Verification      T+4500ms   [+1.5s max, non-blocking]
  │
  └── **Total simple command:**     **~2.5-3.0s**
      **Total complex query:**      **~6-10s**
```

---

## 7. KNOWN BOTTLENECKS & ISSUES

| # | Issue | Location | Impact | Status |
|---|---|---|---|---|
| 1 | **INT8 decoder always blank** | stt_parakeet.py | Model outputs empty for all input | **Fixed** — FP32 now |
| 2 | **Peak normalization clips quiet speech** | preprocess_audio() | Distorts audio → wrong transcription | **Fixed** — skipped for Parakeet |
| 3 | **Repeat padding doubles words** | _pad_audio() | "search youtube" → "search youtube search youtube" | **Fixed** — zero-padding |
| 4 | **Whisper tiny loaded at boot** | stt_engine._load_tiny() | Extra 3s boot time in parakeet mode | **Fixed** — has_whisper() guard |
| 5 | **Warm whisper every 30s** | orchestrator._warm_whisper() | Resource leak, tries to load whisper repeatedly | **Fixed** — skipped when no whisper |
| 6 | **Verification timeout 5s** | browser_executor.open_url() | Added 5-8s to every browser action | **Fixed** — now 1.5s non-blocking |
| 7 | **Sleep timer 60s** | orchestrator | Goes to sleep too fast | **Fixed** — now 300s default |
| 8 | **Short speech returns empty** | stt_parakeet._pad_audio() | <1.5s audio padded with silence → model can't transcribe | **Open** — padding doesn't add content |
| 9 | **Parakeet v3 multilingual** | stt_parakeet.py | Might handle English worse than English-only v2 model | **Open** — v2 download fails (2.3GB, timeout) |
| 10 | **CDP stale/reset loop** | base_executor.py | Browser connection drops → 30s+ delay | **Open** — needs more robust CDP reconnection |
| 11 | **Ollama offline** | chat_executor.py | Connection refused → retries → timeout | **Open** — fallback to non-LLM mode works but slow |
| 12 | **MiniLM cold load** | semantic_intents.py | First _fast_plan call loads ONNX model (~2s) | **Open** — could pre-warm at boot |

---

## 8. CONFIGURATION

**File:** `.env` (gitignored)

```
# STT Provider
STT_PROVIDER=hybrid              # parakeet | hybrid | whisper
STT_MODEL_LONG=mobiuslabsgmbh/faster-whisper-large-v3-turbo
STT_LONG_THRESHOLD=2.0
PARAKEET_RETRIES=1
MIN_STT_SPEECH_SECONDS=0.7
LOW_CONF_THRESHOLD=0.6

# Microphone
MICROPHONE_INDEX=                 # empty = default device
WAKE_THRESHOLD=0.5
VAD_THRESHOLD=0.5

# Confidence thresholds
CONFIDENCE_EXECUTE=0.92
CONFIDENCE_CONFIRM=0.75
CONFIDENCE_FALLBACK=0.50

# Sleep
SLEEP_TIMEOUT_SECONDS=300
```

---

## 9. FILE MAP (STT flow only)

```
core/audio_capture.py      ← MIC → WAV bytes (no preprocessing)
core/stt_engine.py          ← transcribe() router
core/stt_parakeet.py        ← Parakeet TDT model (FP32, CPU)
core/semantic_intents.py    ← MiniLM embedding intent matcher
core/confidence.py          ← Centralized confidence thresholds
core/semantic_matcher.py    ← Thesaurus-based fuzzy matching (layer 3)
core/brain_router.py        ← detect_task_type() keyword classifier
core/planner.py             ← _fast_plan() reflex pipeline
core/teach_mode.py          ← Workflow storage + semantic retrieval
models/intent_schema.py     ← IntentResult dataclass
executors/action_router.py  ← Route intent → executor
executors/browser_executor.py  ← Browser actions + verification
executors/pc_executor.py    ← PC actions
executors/verification.py   ← Lightweight execution verification
executors/base_executor.py  ← CDP browser lifecycle
```
