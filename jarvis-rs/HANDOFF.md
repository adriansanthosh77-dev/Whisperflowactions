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
  → 16kHz mono f32
  → Silero VAD segments utterances (0.4s silence endpoint)
  → KWS zipformer streams every chunk (sherpa-onnx-kws-zipformer-gigaspeech,
    English BPE pack — the zh-en pack NEVER fires on English speech;
    JARVIS_KWS_PACK=zh-en|gigaspeech|... selects models/sherpa-onnx-kws-<name>)
    KWS hit → "Yes?" + arm 10s command window (~100-300ms, mid-utterance)
  → streaming zipformer-en-20M ASR (models/sherpa-onnx-streaming-zipformer-en-20M-2023-02-17)
    emits PARTIAL text during speech — a strong "jarvis"-family match in a
    partial arms the window instantly — and ENDPOINT events ~0.4s after
    you stop talking deliver the utterance (no Parakeet decode on path).
    Disable: JARVIS_WAKE_STREAMING=0 or JARVIS_WAKE_ASR_ONLY=1 → legacy
    VAD+Parakeet path below.
  → legacy path: every VAD segment → Parakeet Unified EN 0.6B int8 decode
    (skipped while Idle when JARVIS_WAKE_KWS_ONLY=1)
  → wake_split() transcript fuzzy match (jarvis/javis/javes/jilis/etc);
    ambiguous variants (service/travis/hijab/charis) REQUIRE a KWS hit
    within last 8s; strong variants work on text alone
    → "Yes?" = cached WAV through persistent rodio stream (~10ms)
  → command text → plan() cascade:
      Tier 0 fast_plan regex (~1ms, ~120 ops)
      Tier 1 intent::match_intent — fastembed all-MiniLM-L6-v2 cosine vs intents.json (103 intents / ~800 exemplar vectors)
      Tier 2 llm::plan_ollama — Ollama /api/chat, llama3.2:1b, only on low confidence
      → smart_fallback heuristics → teach prompt
  → commands execute on a dedicated worker thread (audio loop never
    blocks on slow agent-desktop/opencli/web_task ops); ops run in order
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

- `sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8/` — ASR, legacy/fallback path + transcribe_file (wake loop uses streaming zipformer by default)
- `sherpa-onnx-streaming-zipformer-en-20M-2023-02-17/` — streaming ASR for the wake loop (int8, ~20M params)
- `silero_vad.int8.onnx` — VAD
- `sherpa-onnx-supertonic-3-tts-int8-2026-05-11/`, `sherpa-onnx-pocket-tts-int8-2026-01-26/` — TTS
- `fastembed/` — MiniLM embeddings cache
- KWS zipformer packs: gigaspeech (English, BPE keywords — USE THIS) and zh-en (ARPAbet — does NOT detect English "hey jarvis", verified on real mic capture). Select via `JARVIS_KWS_PACK`.

## External deps on this machine

- Hex 3.7.0 at `%APPDATA%\hex\bin\hex.com` — `hex dictation start/stop --print`, `hex model transcribe <wav>`, `hex meetings`, `hex status`
- Ollama at `%LOCALAPPDATA%\Programs\Ollama\ollama.exe` — server on :11434, model `llama3.2:1b` (keep_alive 10m in requests)
- agent-desktop, opencli, agent-reach CLIs resolved via PATH/PATHEXT in exec/cli.rs

## Env vars

`OLLAMA_BASE_URL`, `OLLAMA_MODEL`, `JARVIS_TTS` (supertonic|pocket|edge|speech|auto), `JARVIS_TTS_THREADS`, `JARVIS_SUPERTONIC_STEPS/SPEED/SID`, `JARVIS_POCKET_VOICE`, `JARVIS_WAKE_DUMP`, `JARVIS_WAKE_DEBUG`, `KWS_THRESHOLD`, `KWS_TINY_CHUNKS`, `JARVIS_KWS_PACK` (zh-en|gigaspeech), `JARVIS_WAKE_KWS_ONLY` (skip ASR while idle), `JARVIS_WAKE_ASR_ONLY` (legacy transcript-only wake), `JARVIS_WAKE_STREAMING=0` (disable streaming ASR), `JARVIS_WAKE_STREAM_ASR=streaming|hybrid` (default hybrid: streaming partials for early wake, Parakeet for command text), `JARVIS_STREAM_PACK` (streaming ASR pack substring, default prefers 2023-06-26), `HEX_BIN`, `TTS_VOICE`

## Verified working

- Wake → "Yes?" → command → execute → spoken reply (full loop tested live)
- "close <app>" → desktop_press alt+f4 (added this session, parity with Python close_app_window)
- MCP server tools: jarvis_run/jarvis_plan/jarvis_execute/jarvis_status via rmcp stdio
- Phrase regression: ~345 extracted phrases, 220 clean + artifacts; bare app names now launch
- File/process ops ported (exec/files.rs): find_file (SAFE_DIRS search + open), delete (safe-dir guarded), kill (taskkill /F /IM), rename_file (Explorer selection via Shell.Application COM), screenshot (System.Drawing → data/screenshots/). Planner emits them via file_type_*/rename_*/guarded patterns; op() now preserves explicit safety_level (was resetting to "safe")
- Voice-command corpus: `tests/voice_commands.txt` (701 phrases w/ expected ops, `*` = any/fallback) + `jarvis --plan-file <file>` batch mode (prints phrase/fast|intent|llm/ops; LLM tier logs to stdout so filter rows containing tabs). Current: 701/701 produce an acceptable op — 504 fast, 109 intent, 88 llm, 0 mismatches vs expected column. Coverage spans PC control, file/process ops, browser/page ops, weather/news/shopping/directions questions (→ web_task), reminders, system info, window management, and unsupported domains marked `*` (timers/alarms, calls, calendar, smart home, email/messaging, teach mode, vision). Planner fixes this round: page-scoped keys/read/extract/search/js-eval/status/tab-list/new-tab-url/switch-tab-id/close-tab-N/open-N-tabs; window chrome (new window ctrl+n, restore, snap halves); desktop_list_apps; dictate→type; volume/media/brightness parameterized phrasing ("turn the music down" was muting!); "close tab 3"/"close all tabs" no longer send alt+f4 to a bogus app; "search for X on the page" → web_task not find_on_page; live-web question fallback (weather/traffic/shopping/prices/recommendations → web_task) at end of fast_plan; folder ops accept "my/the X folder"; app_target gained command prompt
- Known-weak spots: multi-step "X and Y" commands rely on llama3.2:1b which often collapses to chat (corpus marks these `*`); unsupported domains (alarms, timers, calls, calendar, smart home, whatsapp/email send, screen vision, teach mode) fall back to chat/web search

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
jarvis.exe wake-test <wav>               # offline KWS test (set JARVIS_KWS_PACK first)
jarvis.exe wake                          # live listener (log to file!)
jarvis.exe listen                        # push-to-talk via Hex dictation
jarvis.exe tts supertonic "text"         # TTS backend test
jarvis-mcp.exe                           # MCP stdio server
# A/B ASR: hex.com model transcribe --model parakeet_unified_en <wav>
# captured segments: C:\Users\cw_63\Desktop\wake_segs\seg_*.wav
```

Important: `jarvis.exe` can't be rebuilt while `jarvis wake` is running (file lock) — kill it first.
