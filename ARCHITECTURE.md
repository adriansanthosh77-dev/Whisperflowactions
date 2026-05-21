# JARVIS Architecture

## Overview

JARVIS is a local-first voice-controlled desktop assistant. Everything runs on-device (no cloud API calls for core path). The target is <2s from Shift-press to first action.

---

## File Map

```
orchestrator.py          ← entry point, state machine, hotkey listener
audio_capture.py         ← microphone + VAD + recording
stt_engine.py            ← Parakeet TDT (primary) + faster-whisper base.en (fallback)
planner.py               ← 250 regex reflexes + Ollama LLM fallback
context_collector.py     ← active window / URL / clipboard (parallel)
action_router.py         ← dispatches intent → executor
base_executor.py         ← CDP browser automation, health checks, sidecar lifecycle
pc_executor.py           ← local PC actions (launch, type, media keys, volume, etc.)
browser_executor.py      ← adaptive browser task engine
chat_executor.py         ← conversational responses
feedback_store.py        ← FTS5 session history + reminders + taught workflows
memory_store.py          ← FTS5 fact memory + embedding column for semantic search
semantic_search.py       ← MiniLM ONNX embedding engine (384-d vectors)
event_bus.py              ← Lightweight pub/sub singleton (replaces 3 polling threads)
workflow_graph.py         ← DAG executor for multi-step plans (parallel groups, on_failure)
overlay.py               ← Electron HUD WebSocket bridge + openWakeWord + Tk fallback
overwatch.py             ← Win32 window-title polling for proactive suggestions
vision_engine.py         ← Moondream local vision
stt_parakeet.py          ← Nvidia Parakeet TDT 0.6B (primary STT, 0.36s inference)
tts_engine.py → tts_kokoro.py  ← Kokoro-82M via sherpa-onnx
```

---

## BOOT SEQUENCE

```
orchestrator.py:__init__()
  │
  ├── [BOOT] IntentSequencer loaded          (0s)
  ├── AudioCapture.__init__()                pre-warmer Silero VAD thread
  ├── STTEngine.__init__()                   loads base.en + warms faster-whisper
  ├── Planner()                              250 reflexes, pre-compiled regex
  ├── VisionEngine                           Moondream
  ├── ContextCollector()
  ├── ActionRouter()
  ├── FeedbackStore()                        SQLite FTS5
  ├── BaseExecutor._reap_stale_pids()        kills orphaned browser processes
  ├── Overlay (Electron HUD)                 WebSocket server on localhost:9223
  ├── openWakeWord "hey jarvis"              starts in overlay async loop
  │
  ├── _startup_routine() [thread]:
  │   ├── _warm_cdp() [thread]:
  │   │     BaseExecutor._ensure_browser(force=True)
  │   │       → finds Chrome/Brave/Edge, launches with --remote-debugging-port=9222
  │   │       → connects CDP client → starts health checks
  │   ├── sleep 2s (HUD WebSocket connection)
  │   ├── TTS: "Good morning [title]. JARVIS is online."
  │   ├── HUD: "ALL SYSTEMS NOMINAL" (fullscreen, 0.3s)
  │   └── HUD: corner
  │
  │
  ├── EventBus singleton ready
  ├── Sleep timer (event-driven): threading.Timer, reset on "activity" events
  ├── CDP health (event-driven): 30s one-shot timer + PID check + keepalive
  ├── Teach capture (push-based): Runtime.addBinding("jarvisPushEvent") + event WS
  ├── ProactiveOverwatch (Win32 window polling every 2s)
  ├── Tray icon
  ├── Reminder checker (dead code — left for backwards compat)
  └── run(): pynput keyboard.Listener (blocks main thread)

Boot timing: ~5s to CMD ready, ~8s to greeting, ~15s to full readiness

Polling threads eliminated in Phase 3: 3 (sleep: 5s → Timer, CDP health: 5s → 30s timer, teach: 0.5s → push)
```

---

## PTT FLOW (Shift key press → command execution)

Timestamps are milliseconds from Shift press.

```
T+0ms     pynput: on_press(Shift)
          → pressed_keys.add(Shift)
          → _on_hotkey()
            → _listening = True
            → _run_pipeline() spawns thread

T+1ms     _run_pipeline():
            → HUD: THINKING "Collecting context..."
            → HUD: LISTENING
            → thread_pool.submit(context.collect(light=True))
                [parallel] Win32 GetForegroundWindow → active_app string

T+2ms     audio.record_until_silence(push_to_talk=True):
            → sd.RawInputStream(16000Hz, int16, mono, 30ms frames)
            → _sample_noise_floor(stream):
                read 2 frames (discard stale buffer)
                read 6 frames → compute RMS → save frames into pre-roll
                return threshold, saved_frames
            → prime self._ring with saved noise frames
            → [AUDIO] noise_threshold=X pre_roll_primed=6

T+~20ms   Main loop starts:
            → _stop_signal? ptt_deadline? (10s)
            → read 30ms frame from mic
            → compute RMS
            → send RMS to HUD every 3 frames (mic visualizer)
            → self._ring.append(raw_bytes)   pre-roll buffer (6 frames = 180ms)
            → _is_speech_fast():
                RMS < 0.25 × noise_threshold? → skip (energy gate)
                Silero VAD probability > 0.2? → speech
            → [AUDIO] frame#1 PRE rms=120 noise_thr=350 speech_ct=0 silence_ct=0

T+Xms     User speaks → VAD triggers → speech_started = True:
            → frames.extend(list(self._ring))   copy pre-roll (180ms before VAD)
            → append current frame
            → [AUDIO] Speech STARTED (VAD) — pre_roll=6 frames pre_roll_dur=180ms
            → speech_frame_count += 1, silence_count = 0

T+Yms     User stops speaking → silence frames accumulate:
            → silence_count += 1 each frame
            → silence_count >= 60 (1.8s)? → break [silence_60frames_after_speech]

          OR User releases Shift:
            → pynput: on_release(Shift)
            → audio.stop() → _stop_signal = True
            → loop breaks [stop_signal]

          OR 10s deadline:
            → [AUDIO] PTT 10s hard cap reached
            → break [ptt_deadline]

T+X+300ms  Early STT fires (Periodic Caption, ~every 300ms of speech):
            → _early_stt(partial_wav_bytes) callback fires every 10 speech frames
            → stt.transcribe(partial_wav) on accumulated audio so far (Parakeet, ~0.3s)
            → overlay.send_caption(partial_text, is_final=False)
            → HUD: #caption-panel shows live partial transcription
            → Each subsequent callback sends updated text (superset)

T+Zms     Recording ends:
            → [AUDIO] Recording ended: frames=42 dur=1260ms wall=1320ms speech_frames=38 reason=stop_signal
            → speech_frame_count < min_speech (1)? → return None
            → _frames_to_wav(frames) → WAV bytes

T+Zms     _run_pipeline:
            → wav_bytes returned
            → [PIPE] Audio captured in 1.32s
            → overlay.send_caption("", is_final=True)  # clear caption

T+Z+0ms   STT (if early Parakeet didn't produce text — rare):
            → stt.transcribe(wav_bytes):
                _preprocess_audio()      normalize RMS→0.15, remove DC
                trim_silence()           threshold=0.005, 10ms frames
                speech_dur < 0.2s?       → None
                ── Parakeet path (primary) ──
                  pk.transcribe(wav_bytes, audio_duration)
                  → confidence estimate
                  → returns (text, confidence)
                ── Whisper fallback (on error) ──
                  _fallback_whisper(audio, wav_bytes, ...)
                  model.transcribe(beam_size=1, best_of=1,
                    language="en", vad_filter=True,
                    word_timestamps=is_long)
            → returns STTResult(text, confidence, ...)

T+Z+~0.3s  [PIPE] STT ready in 0.01s → 'search youtube' (Parakeet)

T+Z+~1s   Wait for context from thread pool (already done):
            → [PIPE] Context ready in 1.10s (waited 0.10s after STT)

T+Z+~1s   Hallucination guard (PTT mode):
            → STT low_confidence? strip punctuation
            → reflex_match = can_fast_plan(clean_text)?
            → [GUARD] PTT mode — text='...' clean='...' reflex=True
            → PTT: ALWAYS execute (user deliberately pressed Shift)

T+Z+~1s   _execute_text(text, ctx):
            → split compound commands ("then", "and then")
            → _execute_single(text, ctx):
                → [PLAN] _execute_single text='search youtube' is_reflex=True
                → planner.plan(text, ctx):
                    _fast_plan(text):
                      plain_search regex: ^search\s+(.+?)
                      → matches! group(1) = "youtube"
                      → yield IntentResult(browser_action, search, youtube)
                → Step 1: route via ActionRouter
                → browser_executor.open_url(search URL)
                → BaseExecutor._ensure_browser() → CDP navigate

T+Z+~1.5s Route done:
            → [PIPE] Timing: capture=1.32s stt=0.85s context_parallel=0.10s execute=1.20s total=3.47s raw_text='search youtube'
            → [PIPE] ── Pipeline END (3470ms total) ──
```

---

## CDP Sidecar Lifecycle

```
Module init → _reap_stale_pids()
  → kills any browser PIDs listed in data/sidecar-pids/*.pid (from crashed sessions)

ensure_browser(force=True):
  lock(_browser_lock):
    CDP alive? → return (fast path, ~1ms)
    stale?     → close() → [CDP] Stale connection, resetting...
    port 9222 in use? → try connect
    stealth mode?     → start Obscura
    else:
      find Chrome/Brave/Edge
      launch: --remote-debugging-port=9222 --user-data-dir=data/browser_profile/...
      wait_for_cdp(timeout=15s)
      connect CDP client → create page → verify alive
      _write_pid(proc.pid)
      _start_health_checks()

_start_health_checks():
  every 5s:
    CDP.is_alive()? → skip
    else → [CDP] Health check failed, auto-resetting...
         → _ensure_browser(force=True)
  every 30s:
    Target.getTargets (keepalive ping to prevent idle disconnect)

close():
  _stop_health_checks()
  _kill_process(_browser_proc)  → taskkill /f /pid on Windows
  close CDP
  _clear_pid()
```

---

## Reflex Matching Pipeline

```
_fast_plan(text)  →  run BEFORE LLM, ~0.5ms for common commands

1. Exact match:     t in DICT → instant IntentResult
2. Regex match:     43 pre-compiled patterns (search, open, click, type, ...)
3. Fuzzy match:     rapidfuzz.process.extractOne(t, all_keys, cutoff=87)
4. Semantic match:  semantic_match(t, keys, threshold=92)
5. Learned reflexes: _load_learned_reflexes() → JSON file

If any match → return IntentResult immediately (no LLM call)
If no match + simple command → route as "type" operation to PC
If no match + complex    → plan() calls Ollama LLM for multi-step reasoning
```

---

## Audio Pipeline Detail

```
record_until_silence(PTT):
  │
  ├── Open RawInputStream(16000Hz, int16, mono, blocksize=480)
  │
  ├── _sample_noise_floor(stream):
  │     discard 2 frames (stale buffer)
  │     read 6 frames → compute RMS → save frame bytes
  │     return threshold = avg(RMS) × 1.2
  │
  ├── Prime pre-roll with saved noise frames
  │
  ├── Main loop (30ms per iteration):
  │     ├── _stop_signal? ptt_deadline?
  │     ├── read 480 samples (30ms)
  │     ├── compute RMS, send to HUD energy meter
  │     ├── append to pre-roll ring buffer (size 6)
  │     │
  │     ├── _is_speech_fast():
  │     │    1. Energy gate: RMS < 0.25 × noise_threshold → False
  │     │    2. Silero VAD: torch tensor → probability > 0.2 → True/False
  │     │
  │     ├── PTT mode:
  │     │    speech?   → copy pre-roll, append, reset silence
  │     │    no speech?→ append, inc silence, break at 60 frames
  │     │
  │     └── Open mode (dictation):
  │          speech?   → same
  │          no speech?→ dynamic silence limit based on speech duration
  │
  └── speech_frame_count < min? → None
      else → _frames_to_wav(frames) → WAV bytes

_stt_engine.transcribe(wav_bytes):
  │
  ├── _preprocess_audio()   DC removal + normalize RMS→0.15
  ├── trim_silence()        threshold 0.005, 10ms window
  ├── speech_dur < 0.2s?    → None
  │
  ├── STT_PROVIDER == "parakeet":
  │     pk.transcribe(wav_bytes, audio_duration)
  │     → confidence estimate
  │     → returns (text, confidence)
  │     On error → _fallback_whisper(audio, wav_bytes, ...)
  │
  └── STT_PROVIDER == "whisper" (fallback):
        _fallback_whisper(audio, wav_bytes, ...)
          faster-whisper transcribe:
            beam_size=1, best_of=1, language=en, vad_filter=True
            word_timestamps=is_long
          _clean_text():
            strip hallucination patterns
            strip punctuation (keep apostrophes)
            normalize whitespace
          return STTResult(text, confidence, low_confidence)
```

---

## Pipeline Timing Budget

| Phase | Wall time | Parallel? | Log tag |
|-------|-----------|-----------|---------|
| Noise sampling | ~120ms | serial | [AUDIO] noise_threshold=... |
| Recording (speech) | 800-1500ms | serial | [AUDIO] frame#... |
| Key release → stop | ~30ms | serial | reason=stop_signal |
| STT (Parakeet) | **10-300ms** | parallel* | [PIPE] STT ready in X.XXs |
| Context collection | 5-50ms | parallel | [PIPE] Context ready in X.XXs |
| Planner reflex match | 0.5-5ms | serial | [PLAN] is_reflex=True |
| CDP ensure_browser | 1-50ms | serial | (fast path if alive) |
| CDP navigate | 200-500ms | serial | Route executed in X.XXs |

*STT runs via early audio callback during recording — Parakeet (0.36s) finishes before user stops speaking. Main thread wait=0.000s.

*Early periodic STT (~300ms intervals) via Parakeet sends partial results to HUD for live captions

**Total expected: 2.5–4.0s** from Shift press to visible action on screen (STT no longer the bottleneck — execute time dominates).

---

## All Log Tags

| Tag | File | What |
|-----|------|------|
| `[BOOT]` | orchestrator.py | Boot sequence phases |
| `[PIPE]` | orchestrator.py | Pipeline lifecycle + timing |
| `[GUARD]` | orchestrator.py | Hallucination guard decisions |
| `[PLAN]` | orchestrator.py | Reflex match results |
| `[AUDIO]` | audio_capture.py | Frame-level recording detail |
| `[CDP]` | base_executor.py | Browser health, launch, reset |
| `STT` | stt_engine.py | Transcription results |
| `Direct reflex` | planner.py | Reflex pattern match |
| `[EVENT]` | event_bus.py | Event bus emit/subscribe |
| `[GRAPH]` | workflow_graph.py | DAG node status transitions |
| `Partial STT` | orchestrator.py | Periodic early transcription caption |

---

## Event-Driven Architecture (Phase 3)

Three permanent polling threads were replaced with event-driven patterns:

```
Polling thread                    → Event-driven replacement
─────────────────────────────────────────────────────────────────
Sleep timer (5s loop)             → threading.Timer, reset on "activity" event
CDP health check (5s HTTP poll)   → 30s one-shot Timer + PID check + keepalive
Teach capture (0.5s JS array poll)→ Runtime.addBinding + event WS connection
```

### EventBus (`core/event_bus.py`)
- Singleton pub/sub with `on()`, `off()`, `emit()`.
- Thread-safe (lock-protected listener dispatch).
- 6 activity emission sites in orchestrator (`_last_activity = time.time()` → `emit("activity")`).

### Sleep Timer
- `_sleep_timer` is a `threading.Timer` that runs `_go_to_sleep()` after 60s idle.
- Each `emit("activity")` cancels and restarts the timer.
- No polling thread — pure reactive.

### CDP Health
- `_health_check()` launches a 30s `threading.Timer` (`_keepalive_timer`).
- Checks: (a) browser process PID alive, (b) CDP `Target.getTargets` keepalive.
- On failure → `_ensure_browser(force=True)`. On success → schedules next check in 30s.
- Initial `_start_health_checks()` runs once, then self-chains via timer.

### Teach Capture
- Instead of polling JS `_capturedEvents` array every 0.5s:
  - `Runtime.addBinding` with name `jarvisPushEvent` is injected into the page.
  - A second WebSocket connection (`_event_ws`) monitors Runtime events.
  - Events are parsed and pushed to `_pending_teach_events` deque.
  - HUD updates fired via event bus `teach_event`.
- Methods `poll_teach_capture()` and `_drain_teach_events()` removed.

---

## Workflow Graph Execution (Phase 4)

```
IntentResult
  ├── step_id: str
  ├── depends_on: list[str]
  ├── on_failure: "abort" | "skip"
  └── parallel_group: str

WorkflowGraph
  ├── add_node(node) / add_edge(from, to)
  ├── get_ready_nodes()    → topological sort, skipped deps treated as satisfied
  ├── mark_completed(id, success)
  ├── mark_aborted()
  └── from_steps(steps)    → build graph from IntentResult list
```

### Execution Loop (in orchestrator → `_execute_text`)

```
1. graph = WorkflowGraph.from_steps(steps)
2. while graph.has_pending_nodes():
     ready = graph.get_ready_nodes()    # deps met = all succeed or skipped
     for node in ready:
       success = _execute_one_step(node.intent, ctx)
       graph.mark_completed(node.step_id, success)
       if not success and node.on_failure == "abort":
         graph.mark_aborted()
         return
3. Any step in "failed" status → log error
```

### Key Property
Skipped dependencies are treated as satisfied (`status in ("success", "skipped")`), preventing deadlock when `on_failure=skip` chains propagate.

---

## Streaming Caption Pipeline (Phase 5)

### Periodic Early Audio Callback

```

record_until_silence(..., early_audio_callback):
  speech_frame_count = 0
  last_early_frame = 0

  for each 30ms audio frame:
    if VAD detects speech:
      speech_frame_count += 1
      # Fire callback every ~300ms of speech (10 frames × 30ms)
      if speech_frame_count >= 10 and speech_frame_count - last_early_frame >= 10:
        last_early_frame = speech_frame_count
        wav = _frames_to_wav(accumulated_frames)
        early_audio_callback(wav)    # fires on separate thread (Parakeet ~0.36s)
```

### Caption Data Flow

```

Audio frame arrives
  → VAD speech detected
  → frames accumulate in buffer
  → Every 10th speech frame: convert buffer to WAV → _early_stt()
    → stt.transcribe(partial_audio)  → Parakeet (~0.36s) or whisper fallback
    → overlay.send_caption(partial_text, is_final=False)
      → WebSocket {"type": "caption", "text": "...", "final": false}
        → HUD index.html: #caption-panel shows text with fade-in

Recording ends:
  → Wait 1s for early Parakeet result (usually finishes within recording due to 0.36s speed)
  → Use last early result (most audio = most accurate)
  → overlay.send_caption("", is_final=True)
    → HUD clears caption panel
```
record_until_silence(..., early_audio_callback):
  speech_frame_count = 0
  last_early_frame = 0

  for each 30ms audio frame:
    if VAD detects speech:
      speech_frame_count += 1
      # Fire callback every ~510ms of speech (17 frames × 30ms)
      if speech_frame_count >= 17 and speech_frame_count - last_early_frame >= 17:
        last_early_frame = speech_frame_count
        wav = _frames_to_wav(accumulated_frames)
        early_audio_callback(wav)    # fires on separate thread
```

### Caption Data Flow

```
Audio frame arrives
  → VAD speech detected
  → frames accumulate in buffer
  → Every 17th speech frame: convert buffer to WAV → _early_stt()
    → stt.transcribe(partial_audio)
    → overlay.send_caption(partial_text, is_final=False)
      → WebSocket {"type": "caption", "text": "...", "final": false}
        → HUD index.html: #caption-panel shows text with fade-in

Recording ends:
  → overlay.send_caption("", is_final=True)
    → HUD clears caption panel
```

### HUD Caption Panel
- Positioned at bottom of glass orb (hidden in mini mode).
- Semi-transparent text with `text-shadow`.
- CSS transition: `opacity 0.3s ease-in` for smooth appear/disappear.
- Font: `Rajdhani`, size 11px, colored to current accent color.
- No scrolling backlog — shows only the latest partial text.

### Word Repetition Guard
- `no_repeat_ngram_size=3` in whisper transcribe options prevents "youtube youtube".
- Safe for 1-2 word repeats which occur naturally in speech.
