# jarvis-rs — JARVIS in Rust

Incremental Rust port of the Python JARVIS (`../core`, `../executors`).
Strategy: **parity by phases** — the Python pipeline keeps running until the
Rust binary covers everything; ops are designed to be interchangeable.

## Status

| Phase | Scope | State |
|---|---|---|
| 1 | Workspace, op model, CLI subprocess layer | ✅ done |
| 2 | Fast-plan regex layer (`core/planner.py::_fast_plan`) | ✅ ~80% of deterministic single-step commands |
| 3 | PC executor dispatch (`executors/pc_executor.py`) | ✅ native + agent-desktop + opencli + agent-reach + hex |
| 4 | `jarvis` CLI: text → plan → execute → result | ✅ working, verified live |
| 5 | MCP server (`rmcp`) | ✅ `jarvis-mcp` — jarvis_run/plan/execute/status tools, stdio |
| 6 | HUD | ✅ already done — see `../rune-hud` |
| 7 | Voice I/O | ✅ Hex dictation (Parakeet ASR) for STT; local neural TTS via sherpa-onnx — Supertonic-3 int8 (RTF ~0.6) + Pocket TTS int8 w/ voice cloning; Edge (`en-GB-RyanNeural`) + System.Speech fallbacks |

## Layout

- `crates/jarvis-core` — library: `op` (Op model mirroring `IntentResult.data`),
  `plan` (fast-plan), `exec` (PcExecutor + cli/desktop/web/reach/native backends)
- `crates/jarvis` — `jarvis` binary
- `crates/jarvis-mcp` — `jarvis-mcp` binary: MCP server over stdio
  (tools: `jarvis_run`, `jarvis_plan`, `jarvis_execute`, `jarvis_status`)

## Usage

```
cargo build --workspace
./target/debug/jarvis.exe "open notepad"        # natural-language command
./target/debug/jarvis.exe --plan "<cmd>"        # show planned ops, don't execute
./target/debug/jarvis.exe --op '<json>'         # raw op object
./target/debug/jarvis.exe status                # agent-desktop backend check
./target/debug/jarvis.exe say "hello"           # TTS (auto: local → Edge → System.Speech)
./target/debug/jarvis.exe tts pocket "hi"        # force a backend (pocket|supertonic|edge|system)
./target/debug/jarvis.exe tts status              # probe local model packs
./target/debug/jarvis.exe listen                # Hex push-to-talk → plan → execute → speak
```

Op JSON shape = Python `IntentResult.data` plus `safety_level`. `--op` forces
`safety_level=confirm` so guarded ops pass the executor's policy check.

## Backend coverage

- **native** (enigo + PowerShell): type/press/hotkey, ~40 window/browser/media
  hotkeys, app launch (`cmd /c start` + alias table), shell folders, battery/
  time/date/user/IP/resolution/health, brightness via WMI
- **agent-desktop**: status, apps, task, click/type/set/press/launch
- **opencli**: browser session `jarvis` — state/extract/eval/keys/scroll/tab/
  task/goto + element ops with `[N]`-index fallback
- **agent-reach**: status, transcribe (hex→cloud fallback), video_info,
  subtitles, read_url, bili_search
- **hex**: status, dictation start/stop/toggle, meetings list/search

## Plan pipeline

`jarvis_core::plan(text)`:
1. `compose::plan_composed` — deterministic "open/act X and/then <action>" →
   ordered ops, with a ~1.5s focus wait before a type/click/press after a
   launch/close/switch. Tries full splits, then 2-part splits; does not
   split "search for cats and dogs" or break "type hi and bye".
2. `plan::fast_plan` — deterministic regex layer (~283 reflex triggers)
3. `intent::plan_intent` — embedding intent match (~50 ms)
4. `llm::plan_ollama_checked` — Ollama `/api/chat` with strict output
   validation (allowlist, required params, alias normalization) and one
   correction retry; `JARVIS_NO_LLM=1` skips this tier.
5. `llm::smart_fallback` — rule-based catch-alls + teach prompt.

`validate::validate_ops` runs on every LLM plan before execution; unknown
operations/missing params are rejected, not sent to the executor. The wake
command worker prepends a 1.5s wait before a follow-up type after a recent
app launch and keeps a 30s follow-up window (`JARVIS_FOLLOWUP_SECS`).

## Not yet ported / limited

- LLM-only multi-step commands (no open/and pattern) still rely on the 1B
  model and can collapse to chat or emit only the first op; deterministic
  composition covers the common "open X and type Y" cases.
- teach mode, learned workflows, semantic matcher, memory
- `delete`/`kill`/`rename_file` file-resolution paths, `screenshot`,
  `find_file`, `search_memory`, night-light/focus-assist toggles
- Reminder scheduling (op parses; no timer yet), chat/LLM replies
- Story/chat generation: the LLM chat op echoes the command text; no
  generative story/answer content yet (plan-level `chat` works, content does not)

## Third-party references

- [`references/asr-robustness.md`](references/asr-robustness.md) — same
  words, different acoustics: research notes and repos (Speech Robust Bench,
  telephony-wer-bench, Mega-ASR) plus a plan for testing Parakeet/KWS on
  noisy/codec/tempo/level variants. `agent-reach transcribe` needs a Groq or
  OpenAI key; it was not configured here.

## Build notes (Windows)

Rust 1.99.1 via rustup; `cargo` at `~/.cargo/bin`. enigo/windows crates need
the MSVC linker — run inside a vcvars64 dev prompt (VS BuildTools 2022 +
Windows SDK 10.0.26100), same as `../rune-hud/build.bat`.

## Measured performance (release build, Windows)

- `--plan` latency: **~40–55 ms** cold process (regex layer, no executor init)
- MCP server mode: planner stays resident → planning is effectively instant
- Python equivalent (`Planner()` import + plan): **~1.8 s** cold
- `exec "what time is it"`: ~690 ms, dominated by the PowerShell spawn for
  the system query — the Rust side itself is microseconds

## Rust-native replacement audit

| Python piece | Rust path | Effort |
|---|---|---|
| MCP server | `rmcp` ✅ done | — |
| HUD | Rune (`../rune-hud`) ✅ done | — |
| STT (faster-whisper) | `whisper-rs` (whisper.cpp bindings) or hex/sherpa-onnx | medium |
| TTS (Kokoro) | `ort` (ONNX Runtime) — needs phonemizer; System.Speech already used for break_timer | high |
| Wake word (openWakeWord) | `ort` — models are already ONNX | medium |
| Audio capture | `cpal` | low |
| LLM planner | `reqwest` → OpenAI/Anthropic HTTP | low |
| Reminders/scheduler | `tokio` | low |
