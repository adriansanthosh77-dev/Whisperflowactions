# JARVIS Architecture

## Overview

Local-first voice-controlled desktop assistant. All core path runs on-device — no cloud API calls for STT, TTS, or reflexes. LLM (Ollama) is optional fallback for ambiguous multi-step reasoning.

**Target:** <2s from Shift-press to first action.

---

## File Map

```
orchestrator.py          ← entry point, state machine, hotkey listener
audio_capture.py         ← microphone + Silero VAD + recording
stt_engine.py            ← hybrid STT router (Parakeet ↔ Whisper large)
stt_parakeet.py          ← NVIDIA Parakeet TDT 0.6B v3 (FP32, primary STT)
planner.py               ← 250 regex reflexes + Ollama LLM fallback
intent_sequencer.py      ← rule-based intent classification
brain_router.py          ← task-type detection + LLM model routing
context_collector.py     ← active window / URL / clipboard (parallel thread)
action_router.py         ← dispatches IntentResult → executor
base_executor.py         ← CDP browser automation, health checks, sidecar lifecycle
pc_executor.py           ← local PC actions (launch, type, media, volume, etc.)
browser_executor.py      ← adaptive browser task engine
agent_desktop_executor.py← agent-desktop CLI wrapper (OS accessibility tree, any app)
opencli_executor.py       ← opencli CLI wrapper (DOM-level control of the real browser)
agent_reach_executor.py   ← agent-reach/yt-dlp/bili/hex wrapper (media transcription,
                           YouTube/B站/subtitles, Jina web reads, Hex meetings)
chat_executor.py         ← conversational responses
feedback_store.py        ← SQLite FTS5 session history + reminders + taught workflows
memory_store.py          ← SQLite FTS5 fact memory + embedding column
semantic_search.py       ← all-MiniLM-L6-v2 ONNX embedding engine (384-d)
event_bus.py             ← lightweight pub/sub singleton
workflow_graph.py        ← DAG executor for multi-step plans
overlay.py               ← HUD WebSocket bridge (:9223) + openWakeWord + Tk fallback;
                           launches rune-hud (native Rust/Rune wgpu overlay) first,
                           then Electron HUD (ui/hud/), then Tk
rune-hud/                ← Rust crate: Rune-framework always-on-top click-through
                           overlay (orb + state colors + live text), WS client to
                           :9223, parent-PID watch; build: cargo build --release
                           inside VS dev env (vcvars64) — see rune-hud/README.md
overwatch.py             ← Win32 window-title polling for proactive suggestions
vision_engine.py         ← Moondream local vision (screenshots, OCR)
tts_engine.py → tts_kokoro.py  ← Kokoro-82M via sherpa-onnx
teach_mode.py            ← records UI workflows via CDP for replay
learned_reflexes.py      ← user-taught voice → action mappings
utils/download_utils.py  ← HTTP download with resume + retry
```

---

## BOOT SEQUENCE

```
orchestrator.py:__init__()
  │
  ├── IntentSequencer loaded
  ├── AudioCapture.__init__()          pre-warmer Silero VAD thread
  │
  ├── STTEngine.__init__():
  │     ├── STT_PROVIDER == "parakeet":
  │     │     _check_parakeet_health()    ← file existence, <1s
  │     │     _warm_parakeet()            ← load FP32 model (~10s)
  │     │
  │     ├── STT_PROVIDER == "hybrid":
  │     │     _check_parakeet_health()
  │     │     _warm_parakeet()           ← load Parakeet FP32 (~10s)
  │     │     _warm_large()              ← load Whisper large-v3-turbo
  │     │                                  skips if not cached
  │     │
  │     └── STT_PROVIDER == "whisper":
  │           _load_tiny()               ← faster-whisper base.en
  │           _warm_large()              ← medium/large in background
  │
  ├── Planner()                          250 reflexes, pre-compiled regex
  ├── VisionEngine                       Moondream (loaded on demand)
  ├── ContextCollector()
  ├── ActionRouter()
  ├── FeedbackStore()                    SQLite FTS5
  ├── BaseExecutor._reap_stale_pids()    kills orphaned browser processes
  ├── Overlay (rune-hud / Electron HUD)  WebSocket server :9223
  ├── openWakeWord "hey jarvis"          starts in overlay async loop
  │
  ├── _startup_routine() [thread]:
  │     ├── wait for stt.is_ready()      polls Parakeet load (max 30s)
  │     ├── _warm_cdp() [thread]:
  │     │     BaseExecutor._ensure_browser(force=True)
  │     │       → finds Chrome/Brave/Edge → --remote-debugging-port=9222
  │     │       → connect CDP → health checks
  │     ├── HUD state: LOADING → IDLE
  │     ├── TTS greeting
  │     └── HUD: "SYSTEM READY"
  │
  ├── Sleep timer (event-driven Timer, reset on "activity")
  ├── CDP health (30s one-shot Timer + PID check + keepalive)
  ├── Teach capture (CDP Runtime.addBinding + event WS)
  ├── ProactiveOverwatch (Win32 window polling every 2s)
  ├── Tray icon
  └── run(): pynput keyboard.Listener (blocks main thread)
```

---

## STT PIPELINE (Hybrid Mode)

```
transcribe(wav_bytes):
  1. trim_silence()          ← strip leading/trailing silence
  2. check MIN_STT_SPEECH_SECONDS (0.7s)

  3. [hybrid mode] _transcribe_parakeet():
       raw WAV → Parakeet TDT 0.6B (FP32, CPU)
       → text + confidence estimate

  4. _is_simple_command(text):
       ├── detect_task_type(text)       ← keyword matching
       │     "general" = no match → likely complex
       ├── action keyword prefix?       ← search, open, close, volume...
       ├── short command (<4 words)?    ← always simple
       └── _fast_plan(text)?            ← known reflex? → simple

  5. Simple?     → return Parakeet result (fast, ~0.5s)
     Complex?    → decode audio → Whisper large-v3-turbo
                   → return Whisper result (accurate, ~5s)

Provider modes:
  STT_PROVIDER=parakeet  → Parakeet only (no Whisper fallback)
  STT_PROVIDER=hybrid    → Parakeet first, Whisper for complex
  STT_PROVIDER=whisper   → Whisper tiny/large only
```

### Parakeet Details

```
_stt_parakeet.py:

Model: nemo-parakeet-tdt-0.6b-v3 (multilingual)
Format: ONNX via onnx-asr library
Quantization: None (FP32) — INT8 decoder always outputs blank tokens
Load time: ~10s (cold), ~0.5s first inference
Inference: ~0.3s for 2s audio (0.15x RTF)
Sample rate: 16000 Hz, mono, int16 WAV

Preprocessing: NONE — model does its own internal log-mel normalization.
Peak normalization (boost + clip) destroys quiet speech accuracy.
Zero-padding at end only (no repeat padding — causes word doubling).

Confidence estimate (heuristic, not model-provided):
  0.4 × words_per_second rate score
+ 0.2 × length score (penalize <20 chars)
+ 0.2 × case diversity score
+ 0.2 × character diversity (anti-hallucination)
```

### Whisper Details

```
Model: mobiuslabsgmbh/faster-whisper-large-v3-turbo (CPU, int8)
Cached at: models/models--mobiuslabsgmbh--faster-whisper-large-v3-turbo/
Inference: ~5s for 5s audio

Fallback only — not used for simple commands.
```

---

## AUDIO CAPTURE PIPELINE

```
record_until_silence(PTT=True):
  │
  ├── Open RawInputStream(16000Hz, int16, mono, 480 blocksize)
  │
  ├── _sample_noise_floor(stream):
  │     2 frames discard → 6 frames sample → RMS → threshold×1.2
  │
  ├── Prime pre-roll ring buffer (6 frames = 180ms)
  │
  ├── Main loop (30ms per iteration):
  │     ├── _stop_signal? ptt_deadline? (10s max)
  │     ├── read 480 samples
  │     ├── compute RMS → HUD energy meter (every 3 frames)
  │     ├── _is_speech_fast():
  │     │    1. Energy gate: RMS < 0.25 × noise_threshold → skip
  │     │    2. Silero VAD > 0.2 threshold → speech
  │     │
  │     ├── Speech detected:
  │     │     copy pre-roll (180ms before VAD trigger)
  │     │     append frame → speech_counter++
  │     │     every 10th speech frame → _early_stt() for live captions
  │     │
  │     └── Silence after speech:
  │           silence_counter++ → break at 60 frames (1.8s)
  │
  └── _frames_to_wav() → WAV bytes at 16kHz mono int16
```

### Early STT (Live Captions)

```
Every 10 speech frames (~300ms speech):
  → encode accumulated buffer → WAV bytes
  → _early_stt(wav) callback on thread pool
    → stt.transcribe(partial_wav) → Parakeet (~0.3s)
    → overlay.send_caption(text, is_final=False)
    → HUD #caption-panel shows text

Recording ends:
  → wait 1s for early result (usually already done)
  → use LAST early result (most audio = most accurate)
  → clear caption panel
```

---

## INTENT CLASSIFICATION PIPELINE

```
text from STT
  │
  ├── _execute_single(text, ctx):
  │     ├── 1. Taught workflow?    ← feedback_store.get_taught_workflow()
  │     ├── 2. Reflex?             ← planner.can_fast_plan() → _fast_plan()
  │     │     Exact match → regex match → fuzzy match → semantic match
  │     ├── 3. Compound command?   ← split on "then", "and then"
  │     ├── 4. General text route: ← PCExecutor.type(text) fallback
  │     │
  │     └── 5. LLM plan:
  │           planner.plan(text, ctx):
  │             detect_task_type(text)   ← keyword → "research"/"coding"/etc.
  │             FAST_PLANNER match?      ← full reflex pipeline
  │             Ollama chat               ← LLM generates IntentResult list
  │             → IntentResult[intent, app, target, data, confidence]
  │
  └── WorkflowGraph execution:
        get_ready_nodes() → _execute_one_step() → mark_completed()
        on_failure="abort"|"skip" | parallel_group for concurrency
```

### Intent Types

| Intent | App | Example |
|--------|-----|---------|
| `browser_action` | browser | "search youtube", "navigate to github" |
| `open_app` | notepad | "open notepad", "launch chrome" |
| `pc_action` | pc | "volume up", "type hello", "screenshot" |
| `chat` | llm | "explain quantum computing" |
| `chat_reflex` | pc | teach mode, wake routine |
| `dictation_mode` | pc | "start dictation" |
| `summarize` | browser | "summarize this page" |
| `send_message` | discord/whatsapp | "send message to John" |
| `create_task` | todo | "remind me in 10 minutes" |
| `describe_screen` | vision | "what's on my screen?" |
| `reminder` | system | "remind me at 3pm" |
| `unknown` | — | low-confidence / unmatched |

---

## EXECUTION PIPELINE

```
IntentResult → ActionRouter.route(intent, ctx):
  │
  ├── IntentType.PC_ACTION / CHAT_REFLEX
  │     → PCExecutor.execute()
  │       keyboard.type() / media.key / volume.set / shell.run()
  │       desktop_* ops → AgentDesktopExecutor (agent-desktop CLI:
  │         UI Automation snapshot → find element → click/type/set-value,
  │         works on ANY desktop app, not just the browser)
  │       web_* ops → OpenCliExecutor (opencli browser CLI: DOM-level
  │         control of the real browser via extension — click/type/fill/
  │         extract/eval/tabs; division of labor: agent-desktop = windows
  │         & native UI, opencli = inside web pages)
  │       reach_* ops → AgentReachExecutor (agent-reach + yt-dlp + bili-cli:
  │         transcribe video/podcast audio, YouTube/B站 metadata &
  │         subtitles, Jina Reader page reads — media & cross-platform)
  │       hex_* ops → same executor (Hex dictation app CLI: status,
  │         recorded-meeting search, dictation start/stop/toggle;
  │         `transcribe` falls back to local `hex transcribe` —
  │         Parakeet on-device, no API key — when agent-reach has
  │         no Groq/OpenAI key)
  │       hex mcp bridge (mcp_server/tools_hex.py): spawns `hex mcp`
  │         stdio server on a daemon thread and proxies its read-only
  │         meeting tools (list/show/chapters/search) into JARVIS MCP
  │
  ├── IntentType.BROWSER_ACTION / OPEN_APP / SUMMARIZE
  │     → BaseExecutor._ensure_browser()
  │     → browser_executor.navigate() / search() / click() / extract()
  │
  ├── IntentType.CHAT
  │     → ChatExecutor.execute()
  │       brain_router.get_model_for_task(task_type)
  │       → Ollama / OpenAI / etc.
  │
  ├── IntentType.DICTATION_MODE
  │     → _dictation_mode() loop
  │       continuous: speak → STT → PCExecutor.type()
  │
  ├── IntentType.DESCRIBE_SCREEN
  │     → VisionEngine.capture() → Moondream query
  │
  ├── IntentType.SEND_MESSAGE / CREATE_TASK / REMINDER
  │     → respective executors
  │
  └── IntentType.UNKNOWN
        → log + "I didn't understand" TTS
```

### CDP Sidecar Lifecycle

```
ensure_browser():
  lock → CDP alive? → return (1ms fast path)
  stale? → close → reset
  find Chrome/Brave/Edge
  launch: --remote-debugging-port=9222 --user-data-dir=data/browser_profile/
  wait_for_cdp(15s)
  connect → create page → verify alive
  write PID file → start health checks

Health checks (event-driven, not polling):
  Timer 30s: Target.getTargets keepalive ping
  PID check: browser process alive?
  On failure: _ensure_browser(force=True)
```

---

## EVENT-DRIVEN ARCHITECTURE

Three polling threads replaced with event-driven patterns:

| Polling thread | Replaced with |
|---|---|
| Sleep timer (5s loop) | `threading.Timer`, reset on `"activity"` event |
| CDP health (5s HTTP poll) | 30s one-shot Timer + PID check |
| Teach capture (0.5s) | CDP `Runtime.addBinding` + event WS |

### Sleep Timer

```
SLEEP_TIMEOUT_SECONDS (default 300, was 60):
  Timer fires → overlay "Zzz..." + state IDLE
  User speaks → STT → activity emit → timer reset
  No polling thread.
```

### EventBus (`core/event_bus.py`)

- Singleton pub/sub: `on()`, `off()`, `emit()`
- Thread-safe (lock-protected dispatch)
- 6 emission sites in orchestrator

---

## KEY DESIGN DECISIONS

### STT
- **Parakeet FP32 over INT8**: INT8 decoder always outputs blank tokens (logit -1.54 vs non-blank max -4.60). FP32 loads in ~10s but transcribes correctly.
- **No audio preprocessing for Parakeet**: Peak normalization (boost to 0.5 + clip) destroys quiet speech. Model does its own internal log-mel normalization.
- **No repeat padding**: Repeating short audio causes word doubling (model hears "search youtube" twice → outputs "search youtube search youtube"). Zero-pad at end.
- **Hybrid routing**: Parakeet for simple commands (fast, ~0.5s), Whisper large for complex queries (accurate, ~5s). Intent-classification-based, not duration-based.

### Audio
- **Pre-roll buffer**: 180ms of audio before VAD trigger is preserved — avoids clipping the first syllable.
- **Silero VAD**: ~2M parameter RNN, runs on every 30ms frame. Energy gate as fast pre-filter.
- **No noise suppression**: Destroys quiet speech features. VAD threshold is sufficient.
- **No streaming STT**: Non-streaming is fast enough (0.15x RTF). Streaming saves only ~100-200ms.

### Reflexes vs LLM
- **Reflexes first**: 250 pre-compiled regex patterns handle common commands in <0.5ms. No Ollama needed.
- **LLM fallback**: Only for ambiguous multi-step queries where reflexes can't match.
- **Fast path**: Search, open, close, volume, brightness, type, screenshot — all reflexes.

### State Machine
- `LOADING` → `IDLE` → `LISTENING` → `THINKING` → `EXECUTING` → `SUCCESS` / `ERROR` → `IDLE`
- `IDLE` with `detail="Zzz..."` after inactivity timeout (sleep mode, wake by speaking).

---

## PROACTIVE FEATURES

### Overwatch (Win32 window polling, every 2s)
- Reads foreground window title
- If window is new/different → emit context update
- Triggers proactive suggestions for known apps

### Teach Mode
- User says "record this" → CDP injects `Runtime.addBinding("jarvisPushEvent")`
- Captures clicks, inputs, navigations as step list
- User says "save as [name]" → stored as taught workflow
- Replay: `taught_workflow` intent → replay CDP steps

### Learn Mode
- `_offer_teach_mode()` on step failure
- Guides user through teaching the failed step
- Saves as learned reflex

---

## TIMING BUDGET

| Phase | Wall time | Parallel? |
|---|---|---|
| Noise sampling | ~120ms | serial |
| Recording (speech) | 800-1500ms | serial |
| STT (Parakeet, simple) | **300-500ms** | parallel with context |
| STT (Whisper, complex) | **3000-8000ms** | serial (after Parakeet failover) |
| Context collection | 5-50ms | parallel |
| Reflex match | 0.5-5ms | serial |
| CDP ensure_browser | 1-50ms | serial |
| CDP navigate | 200-500ms | serial |

**Simple command total: 1.5-3.0s** (Shift → action on screen)
**Complex query total: 5-10s** (Parakeet → classify → Whisper → LLM plan → execute)
