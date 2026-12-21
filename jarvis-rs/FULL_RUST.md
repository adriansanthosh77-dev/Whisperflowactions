# JARVIS full-Rust port — contract, audit, baseline

Status: **phase 1 complete, not full Rust yet.** This file is the source of truth
for what "full Rust" means here and what remains. Keep the legacy Python/Electron
tree for rollback until the Rust path passes parity and the user confirms removal.

## 1. Contract (default)

- App code: entrypoint, planner, executor, audio/UI/MCP loops are Rust.
- Tool integrations: the CLIs/processes the app calls are Rust clients, standalone
  Rust engines, or explicitly named exemptions.
- Model runtimes: Ollama/GGUF servers, ONNX/C++ runtimes, and CUDA kernels are
  explicit dependencies unless the user requires zero non-Rust binaries.
- Launchers/harnesses: what the user runs, autostart, and test wrappers must be
  Rust or the Rust binary's own subcommand; no hidden Python/Node.

Default interpretation used here: app + tool CLIs Rust; model runtimes are
dependencies. Stricter interpretation (zero non-Rust processes/binaries, including
Ollama and sherpa-onnx kernels) is much larger and can cost quality/speed; it is
not the default.

Named exemptions / current external pieces:
- Ollama (Go LLM server) — dependency unless replaced with an in-process Rust
  engine (llama.cpp/candle).
- sherpa-onnx (C++ runtime behind Rust bindings) — dependency unless replaced with
  a Rust-native/ONNX engine.
- opencli (Node/TypeScript browser CLI) — removed. The Rust CDP client is the
  only browser backend; there is no Node path in the strict build.
- agent-reach — external CLI/provider; replace or exempt explicitly.
- Desktop engine: agent-desktop 1.4.1 is a Rust workspace (crates/core,
  crates/windows, etc.); its npm/Node shim is bypassed and the native Rust engine
  is invoked directly. It remains a separate Rust process, not in-process UIA.
  If a strict in-process/no-subprocess rule is required, replace it with a Rust
  UI-automation client (e.g. the `uiautomation` crate) in a later pass.

## 2. Audit (active path)

Entrypoint now:
  `jarvis.exe live [log]` (Rust launcher)
    -> `jarvis.exe wake` (Rust audio/plan/exec loop)
No Python/Node wrapper in this path. The old Python harness was removed from the
active listener. The Python processes currently running are Hermes/agent
infrastructure, not JARVIS.

Legacy/reference, not active:
- `run_jarvis.bat` / `run_jarvis.ps1` and `core/`, `executors/`, `mcp_server/`
  (Python original/alternate).
- `ui/hud` (Electron/HTML) alternate; `rune-hud` (Rust) is the Rust HUD.
- `mcp_server` Python alternate; `jarvis-mcp` (Rust) is the Rust MCP.

Resolved dependencies (`jarvis.exe doctor`):
- app core: Rust (`jarvis.exe`)
- desktop engine: native `agent-desktop-win32-x64.exe` (Rust engine; Node shim bypassed)
- models: Parakeet, streaming zipformer, Supertonic-3, Pocket TTS, fastembed — present
- Ollama: reachable — external Go server, not Rust
- legacy Python launcher: present (not used by `jarvis.exe wake`)
- legacy Electron HUD: present; Rust HUD: present
- still external: agent-reach (CLI), Ollama (Go),
  sherpa-onnx (C++ runtime binding)

## 3. Parity baseline (before replacing more)

- Composition/planner tests: 15 passed + 1 ignored (GUI worker); plan_web 8
  passed; 0 failed.
- Corpus plan-only, no-LLM: 704 rows, 704 pass, 0 fail with the current CDP
  build (run as one `--plan-file` process, the live-loop shape). Fast rules cover
  "summarize the page" -> web_extract and "bookmark this page" -> show_bookmarks;
  same-site launch+search collapses to a single web_task in compose.rs (the two
  corpus rows were updated to that behavior).
- LLM tier not rerun after the latest planner/browser changes; no-LLM is the
  green gate. Build/tests green: 15/15, 8/8, 1/1 + 1 ignored; only the LNK4098
  linker warning.
- Worker follow-up test: `open notepad` -> `type hello from worker` ->
  Notepad value "hello from worker"; passes.
- Composed CLI on the new build: `open notepad and type rust compose` ->
  launch/wait/set-value all OK; Notepad value "rust compose".
- Earlier type-target suite (direct app/notepad.exe, closed app fail-closed,
  composed open+type) passed with the desktop native engine.
- Live user test: open Notepad -> type followed by closed-app safety; the old
  listener worked. The new Rust `live` launcher was started and reached
  "mic @ 48000 Hz" at ~9.9s; a live mic retest with the new launcher is pending.
- Latency notes: startup/models ~10-11s; launch ~0.07s after the hang fix;
  follow-up type ~2.1s command-to-ok including the deliberate 1.5s focus wait.

Plan-only passes are not live passes. A chat/generative op that echoes the
command is not a solved response.

## 4. Replacement order

Phase 1 (done): core loop/execution backend — desktop Node shim bypassed in
favor of the standalone Rust engine; Rust `live` launcher/harness; doctor audit;
parity checks.

Phase 2 (done/default): browser/tool CLIs — the Rust Chrome DevTools
Protocol client is the default. `jarvis browser open <url>` launches the
detected browser (Brave by default on this machine, Chrome if installed, Edge
last as a fallback) with remote debugging on a dedicated profile, waits for
`/json/list`, attaches, and opens the URL; tabs, elements, fill/check/click,
extract/eval, back/forward, reload, and screenshot are verified. The no-browser
auto path fails closed with
the `jarvis browser open` hint instead of falling back to Node. The opencli
override/code has been removed; the strict build has no Node browser path.

Browser implementation notes: the launcher installs the collector on the final
page (post-navigation eval) and registers it for new documents. The executor
attaches without installing and reconnects a fresh no-install CDP connection
before each eval, because a second `Runtime.evaluate` on one WebSocket wedges
the connection (the first eval succeeds, the next hangs). The corpus
(`--plan-file`, one persistent process) passes 704/704 including web rows.
Known limitation: a single `jarvis --op` process after `browser open` still
wedges on its web eval (the second OS process leaves the browser/renderer in a
state that hangs the next process); use the live loop/`--plan-file` persistent
path, or fix the per-process browser reset. This is why the doc records the
verified gate as the corpus/live one-process path, not the separate `--op` flow.

Phase 3: LLM — replace Ollama (Go) with an in-process Rust engine
(llama.cpp/candle) or keep a model server behind a Rust client. Validate the
704-row corpus, quality, latency, and server-unavailable fallback; model weights
remain assets.

Phase 4: ASR/TTS runtime decision — sherpa-onnx C++ binding vs Rust-native/ONNX
engine; verify live wake/command accuracy, WER/robustness variants, latency,
voice quality, fallback, and playback. Model weights remain assets.

Phase 5: unported Python features — memory/teaching/reminders/chat/story/vision/
file resolution, browser/Gmail/calendar/WhatsApp/plugins. Port or explicitly mark
unsupported; no silent Python fallback in the active path.

Phase 6: UI/MCP/legacy — Rust HUD/MCP are present; migrate/deprecate the Python
and Electron alternates; replace launchers/harnesses/autostart with Rust; remove
the legacy tree only after parity and user confirmation.

Phase 7: benchmark/CI — dependency check/process-tree audit, full corpus/live
scenarios, latency p50/p95, and a "full Rust" report only when the contract and
audit say so.

## 5. Next

Phase 2 next: fix the single-process `jarvis --op` web wedge (persistent
browser/helper or per-command browser reset), then a live mic retest with
`jarvis.exe live` (open Notepad -> type -> close -> type should fail closed),
then the LLM/runtime boundaries.