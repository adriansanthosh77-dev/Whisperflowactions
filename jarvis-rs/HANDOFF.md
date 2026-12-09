# JARVIS-RS — Master Prompt / Handoff

Paste this into a new chat to continue work with full context.

---

You are continuing development of **JARVIS-RS**, a Rust port of the JARVIS voice assistant.

## Repo

- Root: `C:\Users\cw_63\Desktop\Projects\Whisperflowactions` (git, branch `master`, remote github.com/adriansanthosh77-dev/Whisperflowactions)
- Rust workspace: `jarvis-rs/` — crates `jarvis-core` (lib) + `jarvis` (CLI) + `jarvis-mcp` (MCP server)
- Original Python implementation: `core/`, `executors/`, `mcp_server/` at repo root — **the Rust port mirrors its behavior; check Python when unsure of semantics**
- Build: `cargo build --release` (cargo at `~/.cargo/bin`, may need `export PATH`)
- Binaries: `jarvis-rs/target/release/jarvis.exe`, `jarvis-mcp.exe`

## Architecture (voice pipeline — all local except TTS edge fallback)

```
mic (cpal, Realtek array preferred — AM-C1 device records silence)
  → Silero VAD segments utterances (0.4s silence endpoint)
  → Parakeet Unified EN 0.6B int8 (sherpa-onnx ONNX, models/sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8/)
  → transcript containing "jarvis"/"javis"/"javes"/"jilis"/etc → wake
  → "Yes?" = cached TTS clip (~50ms reflex)
  → command transcript → plan() cascade:
      Tier 0 fast_plan regex (~1ms, ~120 ops)
      Tier 1 intent::match_intent — fastembed all-MiniLM-L6-v2 cosine vs intents.json (~55 intents)
      Tier 2 llm::plan_ollama — Ollama /api/chat, llama3.2:1b, only on low confidence
      → smart_fallback heuristics → teach prompt
  → PcExecutor dispatch (~120 ops): native input (enigo), agent-desktop CLI, opencli, agent-reach, hex
  → spoken reply via sherpa-onnx TTS (supertonic-3 int8 default → pocket → edge → System.Speech), rodio/WASAPI playback
```

## Key files

- `crates/jarvis-core/src/wake.rs` — wake listener (`jarvis wake`), VAD+ASR loop, wake-word fuzzy matching, `transcribe_file`, `wake-test`
- `crates/jarvis-core/src/plan.rs` — fast_plan regex planner + normalize() filler stripping
- `crates/jarvis-core/src/intent.rs` + `intents.json` — embedding intent matcher (fastembed, engine behind Mutex)
- `crates/jarvis-core/src/llm.rs` — Ollama planner (PLANNER_PROMPT, JSON extraction, step→op translation) + smart_fallback
- `crates/jarvis-core/src/lib.rs` — `plan()` orchestrates the cascade
- `crates/jarvis-core/src/exec/mod.rs` — PcExecutor dispatch, FORBIDDEN={shell,install}, CONFIRM={delete,kill,rename_file}
- `crates/jarvis-core/src/exec/{native,desktop,web,reach,cli}.rs` — backends
- `crates/jarvis-core/src/tts.rs` — sherpa-onnx TTS backends + rodio playback
- `crates/jarvis/src/main.rs` — CLI: `jarvis "cmd"`, `--plan`, `wake`, `wake-test`, `transcribe`, `listen`, `say`, `tts <backend> "text"`, `status`

## Models (in `jarvis-rs/models/`, gitignored — must exist locally)

- `sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8/` — ASR (same model Hex uses; int8 v3 tdt pack kept as fallback)
- `silero_vad.int8.onnx` — VAD
- `sherpa-onnx-supertonic-3-tts-int8-2026-05-11/`, `sherpa-onnx-pocket-tts-int8-2026-01-26/` — TTS
- `fastembed/` — MiniLM embeddings cache
- KWS zipformer packs exist but are UNUSED (wake detection is transcript-based, not KWS)

## External deps on this machine

- Hex 3.7.0 at `%APPDATA%\hex\bin\hex.com` — `hex dictation start/stop --print`, `hex model transcribe <wav>`, `hex meetings`, `hex status`
- Ollama at `%LOCALAPPDATA%\Programs\Ollama\ollama.exe` — server on :11434, model `llama3.2:1b` (keep_alive 10m in requests)
- agent-desktop, opencli, agent-reach CLIs resolved via PATH/PATHEXT in exec/cli.rs

## Env vars

`OLLAMA_BASE_URL`, `OLLAMA_MODEL`, `JARVIS_TTS` (supertonic|pocket|edge|speech|auto), `JARVIS_TTS_THREADS`, `JARVIS_SUPERTONIC_STEPS/SPEED/SID`, `JARVIS_POCKET_VOICE`, `JARVIS_WAKE_DUMP`, `JARVIS_WAKE_DEBUG`, `KWS_THRESHOLD`, `KWS_TINY_CHUNKS`, `HEX_BIN`, `TTS_VOICE`

## Verified working

- Wake → "Yes?" → command → execute → spoken reply (full loop tested live)
- "close <app>" → desktop_press alt+f4 (added this session, parity with Python close_app_window)
- MCP server tools: jarvis_run/jarvis_plan/jarvis_execute/jarvis_status via rmcp stdio
- Phrase regression: ~345 extracted phrases, 220 clean + artifacts; bare app names now launch
- File/process ops ported (exec/files.rs): find_file (SAFE_DIRS search + open), delete (safe-dir guarded), kill (taskkill /F /IM), rename_file (Explorer selection via Shell.Application COM), screenshot (System.Drawing → data/screenshots/). Planner emits them via file_type_*/rename_*/guarded patterns; op() now preserves explicit safety_level (was resetting to "safe")
- Voice-command corpus: `tests/voice_commands.txt` (~399 phrases w/ expected ops) + `jarvis --plan-file <file>` batch mode (prints phrase/fast|intent|llm|fallback/op). Current: 399/399 plan correctly — 337 fast, 51 intent, 7 llm. Notable planner fixes: op() now writes `operation` into data (speed-dial/URL ops were dispatching as pc_action and failing); llm step_to_op preserves LLM safety_level; early-helpers block handles find-on-page/scroll/reload/keys/wait/dictation/console/incognito/memory/formatting/file-type before generic web patterns; guarded verbs incl. remove/erase/taskkill; "in APP click/type" comma optional; launch verbs incl. fire up/boot up/pull up

## Known gaps / next work

- `search_memory` stubbed — needs memory store port; `reminder` parses but doesn't schedule; `chat` returns placeholder; teach mode / learned workflows / memory unported
- LLM tier just activated — needs real-world tuning of PLANNER_PROMPT (currently simplified vs Python's full prompt in core/planner.py)
- int8 ASR still occasionally mishears rare words; fp32 unified pack (2.4GB) available if needed
- Ollama must be running (`ollama serve`) for Tier 2; consider auto-start or documenting
- Wake listener is a foreground process — no autostart/service yet

## Testing cheatsheet

```
jarvis.exe --plan "close youtube"        # dry-run any command
jarvis.exe transcribe <wav>              # offline ASR test
jarvis.exe wake-test <wav>               # offline KWS test (legacy)
jarvis.exe wake                          # live listener (log to file!)
jarvis.exe listen                        # push-to-talk via Hex dictation
jarvis.exe tts supertonic "text"         # TTS backend test
jarvis-mcp.exe                           # MCP stdio server
# A/B ASR: hex.com model transcribe --model parakeet_unified_en <wav>
# captured segments: C:\Users\cw_63\Desktop\wake_segs\seg_*.wav
```

Important: `jarvis.exe` can't be rebuilt while `jarvis wake` is running (file lock) — kill it first.
