# JARVIS persistent agent session (Skydive-style) — design

Reference: OpenAI Skydive (ChatGPT computer-use) — a streaming perception→action loop where the user's input always wins, Esc stops, and an on-screen overlay shows what JARVIS is doing.

Target for JARVIS: one "hey jarvis" starts a continuous voice session. The user gives multi-step goals, hears/sees JARVIS act, and interrupts or steers mid-execution by talking ("actually click the second one", "wait, undo that").

Status: design only. No Rust code is modified by this doc. The `Op`/executor contract stays stable, and `jarvis wake` must behave identically when the session feature is off (proposed `JARVIS_SESSION=1` opt-in).

Code state this doc describes: working tree at `C:\Users\cw_63\Desktop\Projects\Whisperflowactions\jarvis-rs` (uncommitted changes present in several files; line numbers are current as of this writing, cited as areas).

## Current behavior that constrains the design

- One audio thread runs the whole wake loop: mic → resample → streaming KWS + streaming ASR + Silero VAD on every chunk (`wake.rs:586-776`). ASR decode is offloaded to a worker fed by `sync_channel(4)` (`wake.rs:360-396`, `521`, `757-759`); the audio loop never blocks on it.
- Commands go into an **unbounded** `mpsc::channel::<String>` (`wake.rs:540`) and run serially on `CommandWorker` (`wake.rs:541-551`, `1065-1158`). There is no cancellation, no progress, and the audio loop learns nothing about execution state.
- `Phase` has only `Idle` and `Listening { deadline }` (`wake.rs:497-500`). After a command is queued, `handle_utterance` already sets the follow-up `Listening` window (`wake.rs:866-873`), so the audio loop believes it is still listening while the worker may be running an agent for minutes.
- Multi-step autonomy is one `agent_task` op → `PcExecutor::run_agent` (`exec/mod.rs:529-584`): up to `JARVIS_AGENT_STEPS` (default 6, clamped 1-20) iterations of `llm::agent_next` (`llm.rs:503-566`), executing each returned batch of 1-3 ops and appending a plain-text log. There is no point inside the loop where a new utterance can be observed.
- `run_agent` executes whole batches without checking input between ops, skips nested `agent_task` ops (`exec/mod.rs:560-562`), skips confirm ops unless `JARVIS_AGENT_ALLOW_CONFIRM=1` (`563-566`), and truncates result messages to 120 chars (`575`).
- The final agent message (`say`) is returned to the caller but never spoken by `CommandWorker::run` — it only logs it and plays a chime (`wake.rs:1124-1145`). A session runner must speak it.
- TTS is a persistent rodio player thread fed by a `Vec<u8>` queue (`tts.rs:23-76`) with **no stop/flush API**; `speak_async` spawns a thread (`tts.rs:318-323`). Any spoken progress competes directly with barge-in.
- Context: `prompt_line()` is called per agent step (`llm.rs:509`), uses a 4 s snapshot TTL and a 30 s background sampler (`context.rs:18-19`, `275-280`; spawned by `wake.rs:518`). It includes foreground app/title and browser tab **domains only** (`context.rs:155-185`); `top_apps` is collected (`context.rs:26-27`, `265-271`) but not included.
- Subprocess ops block up to 30 s (`exec/cli.rs:11`, `51-121`; kills only the direct child on timeout, `87-91`), 30 s for agent-desktop (`exec/desktop.rs:9`, `114-121`), 60 s for snapshots (`desktop.rs:11`), and 45 s for browser navigation (`exec/web.rs:420-425`).

## 1. Session state machine

States: `idle → listening → executing → steerable → done`, with abort as a side exit from any active state and `done` followed by the existing follow-up window.

| State | Meaning | `wake.rs` mapping | Entry | Exit |
|---|---|---|---|---|
| idle | No session; mic/KWS/VAD hot, nothing being executed | `Phase::Idle` | start, timeout, abort, completion with no follow-up | wake or utterance → listening |
| listening | Acquiescing ("Yes?"), 10 s window for the next utterance | `Phase::Listening { deadline }` (`643-657`, `686-688`, `841-843`) | wake hit, or follow-up after a command | first utterance → executing (or new session); deadline → idle (`589-595`, `770-775`) |
| executing | A goal is being run step-by-step; mic hot; user can steer | new `Phase::Executing { session, step, since }` (or `Listening` + shared `SessionStatus`) | first utterance of a multi-step/agent goal, or a new session command | done/failed/step limit → done; steer → steerable; abort → idle/steerable |
| steerable | Paused at a step boundary; not executing; mic hot | new `Phase::Steerable { session, since }` | steer arrives while executing, or explicit pause | steer/new command → executing; abort → idle; short timeout → done |
| done | Goal finished; announce, keep a short follow-up window, then idle | transient, then `followup_or_idle()` (`784-796`, default 30 s, `JARVIS_FOLLOWUP_SECS`) | runner returns Done/Failed with a message | follow-up utterance → new session; window expiry → idle |

Proposed enum (sketch, not applied):

```rust
enum Phase {
    Idle,
    Listening { deadline: Instant },
    Executing { session: u64, step: usize, since: Instant },
    Steerable { session: u64, since: Instant },
}
```

`acked` (wake.rs:575) becomes per-session state. `Done` need not be a long-lived phase: announce, then reuse the existing 30 s follow-up `Listening` window so "close it" still works without the wake word.

**Queue mapping.** Today the queue is a plain `Vec<String>` behind one worker: commands wait in order, and a steer during an agent run executes only after the whole goal finishes (`wake.rs:540-551`). Replace with two lanes:

- control lane: `sync_channel::<Control>(8)` with `Control::{Steer(String), Stop, NewSession(String)}`; capacity 8 so control cannot be silently dropped and the audio loop can use `send_timeout` instead of blocking.
- work lane: existing unbounded channel for non-session commands, drained only when no session is active (or at a checkpoint, per policy below).

**State ownership.** The audio loop currently owns `Phase` but execution is on another thread. Make the session runner the owner of execution state and publish it (`Arc<Mutex<SessionStatus>>` or a small event channel) that the audio loop reads for routing and timeouts. Do not let both mutate `Phase`; keep the old audio-loop path when the session flag is off.

Routing policy while executing: `Stop` > `Steer` > new command. A steer preempts and re-plans; an unrelated new command queues by default, or preempts only when the session is steerable/at a checkpoint. On steer, drop pending non-steering work so the user is not ambushed by a queued action. On stop, clear the work lane.

## 2. Barge-in design

**Mic/VAD stays hot by construction — keep it that way.** The audio loop already feeds KWS, the streaming ASR, and VAD every chunk and never waits on ASR (`wake.rs:631-760`). The session runner must not run on that thread and must not call the executor from it. Keep the offloaded Parakeet path (or the streaming path) fully alive for the whole session; the only thing to add is a control lane from the audio loop to the runner. Raising the `sync_channel(4)` capacity or switching to an unbounded channel is not necessary unless segments arrive faster than the worker drains; the current drop-on-full behavior (`757-759`) would silently lose a command, so log drops.

**Routing of a new utterance while a session is active:**

| Utterance | Action |
|---|---|
| "stop", "cancel", "enough", "wait" (alone) | `Control::Stop`: abort current op, clear queue, stop TTS, go idle/steerable |
| "actually …", "undo that", "no, do X instead", "wait —" while referencing the running goal | `Control::Steer`: abort current op at the next checkpoint (or kill it), append the steer to history, re-plan |
| new independent command ("open calc") | new session: queue by default; preempt if steerable/at a checkpoint; otherwise say "queued" (or stay silent and queue) |
| implicit follow-up ("close it", "type …") | new session bound to the last app/op, mirroring the existing `last_launch_app` logic (`wake.rs:1094-1115`) |

Classification should be cheap and conservative: a small stop lexicon plus a steer heuristic (imperative verbs such as actually/instead/undo/no/wait, or a bare reference like "the second one") while a session is active; ambiguous audio falls back to queue/new session rather than interrupting. "Undo that" is a steer, not a stop: it asks the agent to invert the last op, not to abandon the goal.

**Threading/channel sketch (design sketch, not applied).** Reuse the existing `mpsc` patterns; no new crate needed:

```text
audio loop thread (existing loop, wake.rs:586):
  on each completed transcript:
      turn = classify(text, status)          // Stop > Steer > New/Queue
      let _ = turn_tx.send_timeout(turn, 50ms);   // control lane, never block the loop
      // if Full: log and drop oldest non-stop; the audio loop must not block

session runner thread (replaces CommandWorker for session mode):
  loop {
      // 1) drain control (try_recv / recv_timeout 50ms) — Stop kills the op, Steer marks a re-plan
      // 2) run one agent_next, execute ONE op, check control again
      // 3) on Steer: append {user steer, ops attempted, results} to history, break batch, re-plan
      // 4) on Done/Failed: speak the message, publish status, exit to done/steerable
  }

channels:
  mic -> audio loop: existing mpsc<Vec<f32>> (wake.rs:454, 467/481) — unchanged
  audio loop -> runner: sync_channel<UserTurn>(8)   // new
  runner -> audio/tts: mpsc<SessionEvent> or Arc<Mutex<SessionStatus>>  // new, for UI/timeouts
```

`std::sync::mpsc` has no `select!`, so the runner polls the control receiver with `try_recv` at step boundaries and uses `recv_timeout(50ms)` while waiting for the next planner turn; that keeps the dependency surface at std. If a third-party select crate is acceptable, crossbeam-channel is the natural swap, but it is not required.

**TTS barge-in gap.** There is no way to stop playback today (`tts.rs:23-76` only queues WAVs). Either add a control variant to the player channel (e.g. `PlayerCmd::Stop/Flush`) or, simpler for the first increment, do not speak during execution: use earcons (`tts::chime`, `tts.rs:298-314`) and speak only at done/steer points. If progress speech is wanted, the player must be interruptible before any of it ships.

## 3. `agent_next` / `run_agent` changes for steering

Current loop (`exec/mod.rs:529-584`): call `agent_next(goal, history)` → execute every op in the returned batch → append `Step N:` plus `- op -> ok|FAIL: message` lines → repeat. `agent_next` (`llm.rs:503-566`) builds one user string: `GOAL: …`, `CURRENT SCREEN CONTEXT: …`, `STEPS SO FAR: …`, then "Decide the next actions" (`515-517`). The reply is JSON `{"ops":[1-3]}` or `{"done":true,"say":…}` (`llm.rs:494-500`, `531-563`). Both planners are request/response with `stream:false` (`llm.rs:297`) and 30-60 s HTTP timeouts (`301-303`, `355-357`).

Required changes:

1. **Steer as a first-class input.** Add a steer parameter to `agent_next` (e.g. `agent_next(goal, history, steer: Option<&str>)`) and render it after the step log, as the newest, authoritative instruction:

```
STEPS SO FAR:
Step 1:
- click_in_app -> ok: clicked "Refresh"
USER STEER (newest, overrides the goal for the next step):
actually click the second result
Step 2:
```

   Update `AGENT_PROMPT` (`llm.rs:494-500`) with one explicit rule: the latest `USER STEER` overrides the original goal for the next step; if it conflicts with the goal, do the steer and, if the original goal is no longer achievable, reply `done` with a one-line reason. Keep the existing JSON shape so parsing and validation are untouched.

2. **Execute one op at a time and re-check between ops.** The planner already asks for 1-3 steps "so results can be checked between them" (`llm.rs:500`), but `run_agent` executes the batch blindly (`exec/mod.rs:558-579`). Change the inner loop to per-op execution; before each op and before each `agent_next`, drain control. On `Steer`: stop the current batch, append the attempted ops and results plus a `USER STEER` note, break, and call `agent_next` again with the steer. This makes steering latency equal to one op duration, not a whole batch.

3. **Mid-op cancellation is a separate problem.** An op can block 30-60 s (`exec/cli.rs:11`, `desktop.rs:9-11`, `web.rs:420-425`), so a steering message arrives while the executor is stuck. Phase 1: steer takes effect at the next op boundary. Phase 2: cooperative cancellation — the runner owns the op's process/thread and sets a cancel flag; `cli::run` needs a variant that can kill the child (today it only kills its own direct child on timeout, `cli.rs:81-91`, and not the process tree). Phase 3: explicit user confirmation for irreversible ops that cannot be safely interrupted (delete/kill/rename_file, `exec/mod.rs:17`, `43-47`).

4. **History format.** Keep the string for prompt compatibility, but make steer injection explicit and ordered (steer last, after all steps, with a sentinel) rather than mixing it into step numbers. If moving to structured turns later, map to the planners' messages array (`llm.rs:289-299`, `359-367`); today both send a single user message. Increase the 120-char result truncation (`exec/mod.rs:575`) or replace it with compact observations, because long results currently collapse and the agent may lose what it just did.

5. **Nested goals.** `agent_task` inside an agent batch is skipped, not executed (`exec/mod.rs:560-562`). For a session, keep that: one goal per session, no recursive sessions. A steer that itself looks like a new goal should be handled as a steer plus an optional new session, not as a nested `agent_task`.

6. **Outcome handling.** `Done(say)` → session runner speaks `say` (currently dropped by `CommandWorker`, `wake.rs:1124-1145`), publishes done, and enters the follow-up window. `Failed` → steerable with the error in history so the user can redirect. Step-limit hit → same, with the partial history intact. No reflex is learned from an aborted or steered run (`reflex.rs:89-97` already excludes `agent_task`, `chat`, `chat_reflex`, `wait`).

## 4. Context per step and refresh

Current behavior: `agent_next` calls `context::prompt_line()` every step (`llm.rs:509`); the snapshot is cached 4 s (`context.rs:18`) and a background sampler refreshes every 30 s (`context.rs:275-280`, spawned at `wake.rs:518`). `prompt_line` emits foreground app + title and browser tab **domains** (`context.rs:155-185`); it does not emit `top_apps` (`context.rs:265-271`), tab titles/URLs, or the current tab specifically.

What to feed each step during a session:

- foreground process + window title (helps resolve "the second one" against the active app);
- current browser tab URL + title, and up to ~5-8 other tabs with titles/URLs (domains alone are insufficient for clicking a specific result);
- a short top-apps list (currently collected but unused) for disambiguation when the foreground is transient;
- the last action/result from history (already there, but keep it compact and fresh).

Refresh cadence: the foreground probe is a PowerShell call (~300-500 ms, `context.rs:48-92`), so do not run it per op; use a snapshot at most every ~2 s during execution, and refresh immediately after each mutating op before the next `agent_next`. Tabs are an 800 ms HTTP call (`context.rs:95-122`), cached ~3-5 s. Per-step calls may use the newest snapshot (≤2 s stale); the 4 s TTL is acceptable outside a session, too slow inside one. The 30 s sampler can stay for idle warmth.

Gap to note: `context.rs` sees only the OS foreground and CDP tabs, not page/UI content. For "click the second one" the agent needs the accessibility/DOM tree from the last `opencli state`/agent-desktop snapshot; the op result should carry a compact observation (element name/role/index) appended to history. A vision model is not required for this and should not be introduced in the first increment.

## 5. Stop/abort path

There is no stop today: commands and agent steps run synchronously and cannot be interrupted; Esc exists only in the future overlay.

- **Voice (no new deps).** Add a stop check before wake/command routing in `handle_utterance` (`wake.rs:801-876`): "stop", "cancel", "enough", and a lone "wait" (tune the lexicon with tests). While a session is active this is a control message, not a command, and must bypass the work queue. While idle, ignore or play a soft chime.
- **Push-to-talk / Esc.** The current build has always-on KWS and no PTT or global hotkey. Options: (a) wake phrase (works now), (b) a global hotkey with PTT release = abort (new dependency such as `global-hotkey`/`device_query`, or an OS hook), (c) overlay click (Phase 4). Esc is the overlay's job; until then the wake phrase is the equivalent.
- **Runtime.** `Stop` → set an `Arc<AtomicBool>` cancel flag, signal the runner, kill the current op (needs a process handle/tree kill), clear pending work, stop TTS, play a short earcon, and publish steerable (partial history kept) or idle. The runner must not wait for the current `execute` to return to honor the stop; this is the main reason to move op execution into an owned task/handle rather than a synchronous call inside `run_agent`.
- **Undo vs stop.** "undo that" should not necessarily abort the whole session; classify it as a steer and let the agent invert the last op. The exec surface has an `undo` op (Ctrl+Z, `exec/mod.rs:178`) but it is app-context dependent, so the agent needs the last op from history and should confirm before destructive reversals.
- **Safety.** Check before executing a confirm-level op (`delete`, `kill`, `rename_file`, `exec/mod.rs:17`, `43-47`). If a destructive op is already running, killing the process may not undo the filesystem/process effect; log it and tell the user what may need manual action.
- **Process-tree caveat.** `cli::run` kills only the direct child (`cli.rs:87-91`); agent-desktop/opencli may spawn grandchildren that survive. Use `taskkill /T /F` or a Windows Job Object (plumbing, no new crate) if mid-op abort must be reliable.

## 6. Buildable now vs new pieces

**Now — dependencies already present** (`crates/jarvis-core/Cargo.toml`: cpal, sherpa-onnx, ureq, enigo, rodio, serde_json, fastembed, tungstenite):

- session state, routing, and the control/work channel split (std `mpsc`/`thread`/`AtomicBool`);
- barge-in classification and steer injection into `agent_next`/`run_agent` (existing LLM clients);
- voice stop via the existing KWS/ASR path (no new model);
- per-step context refresh and a richer `prompt_line` (existing PowerShell probe + CDP HTTP via ureq);
- per-op cancellation at step boundaries (existing threads; tree kill via `taskkill` plumbing);
- TTS stop/flush plumbing (rodio player exists; needs a control message, not a dependency);
- progress earcons (`tts::chime` pattern), a session log under the data dir, and speaking the final agent message (currently dropped);
- tests: routing/state unit tests, `tests/corpus_diff.py` for non-session regressions, `cargo build/test --release`.

**Needs new pieces:**

- **Vision model:** none exists; sherpa-onnx is audio/KWS only. Today's "perception" is accessibility/DOM via agent-desktop/opencli plus OS/CDP context. A real vision model needs a new dependency (local GGUF via llama.cpp/candle, or a cloud vision API via ureq) and is not required for the first session increment.
- **Overlay window:** needs a GUI stack (winit/egui/iced) or direct Win32 (`windows` crate); not needed for v1 — TTS + earcons + log suffice, and the overlay is where Esc and on-screen status would live later.
- **Global hotkey/PTT:** new dependency (`global-hotkey`/`device_query`) or OS-level hook; the always-on mic cannot do true PTT today.
- **Streaming LLM replies:** ollama/Groq currently return one complete JSON (`llm.rs:297`, `359-367`); streaming needs response streaming and incremental JSON parsing. Useful for perceived speed, not required if planner latency is bounded.

## 7. Phased implementation plan (file-level touch points)

**Phase 0 — session skeleton, default off.**
- New `crates/jarvis-core/src/session.rs`: `SessionStatus`, `UserTurn`/`Control` enums, classifier, runner skeleton, `JARVIS_SESSION` gate.
- `wake.rs`: add `Executing`/`Steerable` (or keep `Phase` minimal and read `SessionStatus`); replace the `CommandWorker` thread with the session runner when enabled; keep the old path otherwise. Touch: `497-500`, `535-551`, `801-876`, `1065-1158`.
- `lib.rs`: `pub mod session;` (near the other modules, `18` area).
- Acceptance: `jarvis wake` unchanged with the flag off; unit tests for classification/state transitions; `cargo build/test --release`.

**Phase 1 — steering between steps (no mid-op abort).**
- `llm.rs`: `agent_next` signature + steer block; `AGENT_PROMPT` precedence rule (`494-500`, `503-566`).
- `exec/mod.rs`: `run_agent` per-op execution + control checks + history format (`529-584`); keep confirm gating (`43-47`, `563-566`) and the nested-`agent_task` skip (`560-562`).
- `context.rs`: refresh policy for sessions; add current-tab URL/title and top apps to `prompt_line` (`155-185`); optionally shorten TTL during execution (`18`).
- Acceptance: "agent open notepad and type hello" then "actually type hi instead" changes the input without restarting; corpus diff still green.

**Phase 2 — stop/abort + cancellation.**
- `wake.rs`: stop lexicon/routing, control channel, abort handler (`801-876`).
- `exec/cli.rs`: cancellable `run` (child handle or cancel flag) and process-tree kill (`51-121`, kill at `87-91`); `exec/desktop.rs` and `exec/web.rs` pass/observe cancellation or bound their 30/45/60 s waits (`9-11`, `420-425`).
- `tts.rs`: player control message to stop/flush (`23-76`).
- `exec/mod.rs`: check cancel before each op, preserve partial history, do not learn reflexes from aborted runs (`529-584`; `wake.rs:1140-1142`).
- Acceptance: long agent task + "stop" → control within ~1 s, op dies, queue drained, TTS silent; "undo that" re-plans; confirm-level ops never start without policy.

**Phase 3 — session UX/polish.**
- Progress policy (earcons vs TTS), session log, follow-up behavior, implicit follow-ups bound to last app/op (extend `wake.rs:1094-1115`), and reflexes only for fully completed deterministic commands (`reflex.rs:89-97` already excludes agent/chat/wait).
- Acceptance: scripted scenarios — multi-step, steer mid-run, stop, undo, new command mid-run — with measured control latency and no lost/duplicated actions.

**Phase 4 — vision/overlay/PTT (new deps, optional).**
- Overlay window (winit/egui/iced or Win32), vision model (local GGUF/cloud), global hotkey/PTT. Out of scope for the first shipping increment; Skydive parity here.

**Risks / open questions**
- Planner latency dominates steer latency: Groq/Ollama timeouts are 30-60 s (`llm.rs:301-303`, `355-357`); bound them (e.g. 15-20 s) and use earcons while waiting.
- Op duration up to 30-60 s means step-boundary steering is not instant; mid-op abort needs process-tree kill and may leave partial effects.
- Any spoken progress competes with barge-in; prefer earcons until the player has a stop path.
- Unbounded queues: cap the control lane and define drop policy; the audio loop must never block.
- Reflexes must not learn agent/steer/chat/wait (`reflex.rs:89-97`).

**Verification:** `cargo build/test --release`; `tests/corpus_diff.py`; manual scripted runs (multi-step agent, steer mid-run, stop, undo, new command mid-run) with the session flag on and off.