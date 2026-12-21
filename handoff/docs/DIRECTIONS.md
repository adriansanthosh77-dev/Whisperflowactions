# JARVIS — New Architecture Directions

Date: 2026-12-19
Status: agreed direction, not yet implemented. Simulation-validated
(see `tools/jarvis_sim.py`); latencies below are budgets to verify on
real hardware, not measurements.

## Positioning

**Skydive for Windows — open source, local-first, free forever.
Your voice. Your machine. Your data.**

Skydive streams the desktop as video to a cloud frontier model.
JARVIS beats it on everyday commands by not needing to look: the
accessibility tree and DOM already say where everything is, locally,
in milliseconds. Pixels are the fallback sense, not the primary one.
Cloud intelligence is used only for big tasks, with the user's own
key (BYOK) or their own Claude Code CLI.

## Target hardware floor

8GB RAM, CPU only, no GPU. Resident budget ~2.0GB:

| Component | Choice | RAM |
|---|---|---|
| Wake word | openWakeWord / sherpa KWS | ~100MB |
| ASR | Parakeet-TDT 0.6B int8 / streaming zipformer | ~0.6-1.2GB |
| Intent SLM | FunctionGemma 270M int8, fine-tuned (Qwen3.5-0.8B FT if Apache licence required) | ~300-400MB |
| Embeddings/TTS/screen state | MiniLM int8, Piper, event+tree cache | ~400MB |
| JARVIS | Rust binary | ~150MB |

Vision model (SmolVLM-256M) loads on demand only, never resident.
No 4B model resident on this tier; BYOK replaces it.

## Routing (the cascade)

- **Tier 0 — Reflexes.** Exact known commands. ~1ms planner.
  Voice-to-action budget 350-450ms.
- **Tier 1 — Local intent SLM.** FunctionGemma 270M fine-tuned on
  JARVIS ops. Handles paraphrases, number words ("open two tabs"),
  pronouns bound from screen context ("close it", "search for
  this"), composed commands, chat negatives (must NOT act), and
  classification of big actions into one `agent_task` with a
  packaged goal. Budget 700-900ms, free, offline.
- **Tier 2 — BYOK big actions.**
  - Coding/install-shaped ("install this repo", "fix this error"):
    Claude Code CLI headless (`claude -p`, scoped directory,
    `--allowedTools` allowlist) if present; else API agent loop.
  - General big tasks (research, planning, multi-app): direct API
    (Claude/Gemini/Groq/OpenAI) with JARVIS ops as tools; JARVIS
    executes and verifies locally.
  - Acknowledged locally in ~900ms, completed async; voice loop
    never blocks.
  - No CLI and no key: honest degradation. Big task refused
    clearly, small commands keep working.
  - Product constraint: shipped BYOK = API keys. Do not build on
    other users' Claude subscription logins; CLI is an optional
    power-user backend only.

## Continuous screen awareness (layered by cost)

1. **Events (always on, free):** foreground app/window, tab list,
   focused element, last action, selection. This context is fed to
   Tier 1 so pronouns resolve.
2. **Structure (cached):** accessibility tree + DOM snapshot,
   invalidated on window/tab change. Exact targets, no coordinate
   guessing.
3. **Frame-diff (continuous, cheap):** 2-5fps capture, region diff.
   Detects dialogs, loading, and whether an action worked.
4. **OCR (on change only):** for canvas/custom UI.
5. **Vision model (rare):** SmolVLM-256M/500M or ShowUI-2B grounding
   only when structure+OCR cannot answer.

## Intent SLM prompt / training contract

Output ONLY a JSON array of ops:
`launch_app, close_app, new_tab{count}, close_tab{target},
web_search{query,site}, web_task, type_text, press_key, volume,
media, agent_task{goal}, ask_user{question}, chat{reply}`

Rules: resolve it/this/that from screen context; number words are
counts; big/multi-step/shell/research goals become ONE agent_task
(do not invent steps); ambiguous+risky becomes ask_user; never
guess a destructive op.

Training (closed loop, old + new scenarios):
1. Seed from the existing 701-phrase corpus + intents exemplars as
   (context, transcript) -> ops JSON.
2. Teacher-expand: paraphrases, Indian English, ASR-error variants
   ("you tube"), number words, pronoun cases with varied contexts,
   composed commands, chat negatives, risky -> ask_user.
3. New scenario class: big-action -> agent_task packaging.
4. Fine-tune, export int8/GGUF, serve resident via llama.cpp.
5. Log every real command: transcript + context + op + verified
   outcome. Failures/corrections become the next batch. Gate
   retrains on held-out eval: op accuracy, slot accuracy,
   false-action rate on chat, p50/p95 latency on 8GB CPU.
6. Never train on unverified success (that is reflex poisoning in
   model form).

## Fix order (from 2026-12-19 architecture dissection)

The design above only works if current command failures are fixed.
Do not add reflexes/ops/backends until these land.

### Week 1 — commands arrive whole and route sanely
- One canonical voice path (kill the three front doors); truthful
  wake/mic/transcript logging and HUD captions.
- Endpointing: stop fragmenting at ~400ms; fix follow-up window
  executing fragments/ambient speech; short commands
  (stop/mute/yes/no) must pass the speech gate.
- Wake-word stripping only as prefix; never delete words inside
  commands or strip punctuation from URLs/decimals/quoted text.
- Planner: remove conjunction bail-out; protect dictated/query
  content spans; composed commands ("open youtube and search for
  X") as one op; number words in reflexes.

### Week 2 — arbitration, learning safety, intent tier
- Stop reflex poisoning: no freezing fallback guesses; slot-
  template reflexes with margin, expiry and unlearn; never learn
  destructive ops.
- One generated op schema; every tier validated against it;
  embedding tier gets threshold + margin + antonym guard.
- Planner state for pronouns/follow-ups (screen context above).
- FunctionGemma FT intent tier + dataset (this document).
- Real confirmation UX for risky ops; gate arbitrary JS eval.

### Week 3 — execution truth and repo health
- Truthful setup/doctor: install/pin/bundle the CLIs the default
  path needs (agent-desktop, opencli, yt-dlp, Ollama models).
- Fix Rust web routing (web_* ops ignoring configured backend,
  headless logged-out CDP profile); logged-in browser story.
- Verify execution: focus checks, effect readback (tab/app/tree),
  no success-on-timeout, no sleep-sequenced "sent" claims.
- Fix subprocess pipe-draining hangs; harden MCP server (deps,
  transport exposure).
- Real tests: execution tests + recorded-WAV corpus + CI.
- Repo hygiene: remove committed binaries/nested repos/runtime
  artifacts, add LICENSE (MIT claim), align README with jarvis-rs.

## HUD screen + talk-back voice

The HUD is not decoration; it is the trust surface. Matrix-style
overlay (dark, green terminal aesthetic, orb/waveform centre) showing:
state (LISTENING / THINKING / SPEAKING / WORKING-async), live ASR
caption (mishears visible immediately), chosen tier + op, screen
context (foreground app, tabs), verification result, and async task
progress for Tier 2. Captions on the preferred HUD are mandatory —
the dissection found mishears were invisible.

Voice options for talk-back on 8GB CPU:
- **Kokoro-82M (default):** Apache-2.0, ~88MB int8 ONNX, natural
  prosody close to human on fixed voices, first-audio roughly
  90-400ms class on CPU, RTF ~0.18-0.35 on laptop CPUs. Best
  human-feel per millisecond that fits the budget.
- **Piper (fallback):** MIT, 15-65MB/voice, first audio <80ms,
  clearly synthetic/robotic. Use for instant acks on weak CPUs.
- **Caramel-2 (expressive, optional):** 1.1B, ~2.4GB, two English
  voices, laughs/hesitates/pause tags — most human, but tested on
  Apple Silicon Macs; on 8GB Windows CPU it would blow the resident
  budget and likely the latency budget. Treat as a premium voice
  for stronger hardware / launch films, not the 8GB default, until
  a Windows CPU build is benchmarked.
- Ack strategy: short spoken ack from the local tier (~900ms) even
  for Tier 2 tasks, then completion spoken when async work ends.
  Never make the user wait in silence for cloud work.

## Reply policy — when JARVIS speaks

Speech is information, not narration. Decide by task class:
- **Instant visible action** (mute, open/close app/tab, volume):
  no speech. Chime + HUD flash. The screen changing is the reply.
- **Instant invisible/ambiguous action** (close it, two tabs,
  search for this): one short spoken confirmation naming what was
  bound ("Closed the two tabs") — this is how the user catches
  pronoun/context mistakes.
- **Question / information:** speak the answer, short first,
  detail on HUD.
- **Long task (Tier 2):** immediate cached ack ("On it") so the
  user knows it heard and started, then silence while working —
  progress on HUD only, no spoken updates — then ONE spoken
  completion with the result ("Installed, it runs on port 3000")
  or failure with reason. Never narrate steps aloud.
- **Needs decision / risky:** speak the question, wait. This is
  the only mid-task interruption allowed, plus hard failure.
- **Chat:** speak, conversational, barge-in enabled.
- User setting: verbosity (silent / normal / chatty) overrides
  defaults per class; long-task completion always spoken unless
  silent mode, because the user has likely walked away.

## STT/TTS latency — the real speed tax, and how to cheat it

Planner speed is not the bottleneck; speech in/out is. Naive serial
pipeline budget: endpoint wait 700ms + STT final 600ms + planner
400ms + execute 150ms + TTS full-reply synth 650ms = ~2.55s before
the user hears anything. Streaming/speculative budget: ~780ms.
Rules:
- **Streaming STT with partials** (Parakeet/zipformer): transcript
  exists before the user stops talking; only a ~120ms tail decode
  remains after endpoint.
- **Speculative planning:** run reflex/SLM on stable partials;
  confirm or discard at endpoint. Most commands are decided before
  the last word.
- **Semantic endpointing:** short silence (~250ms) when partial is
  a complete command, longer when it trails off ("open...").
  Fixed 400ms/700ms timers either fragment or feel laggy.
- **Vocabulary biasing:** app names, site names, user names in ASR
  hotwords — accuracy is speed (no repeat commands).
- **Streaming TTS:** synthesise first phrase, play while rest
  renders. Never synth the full reply before speaking.
- **Cached acks:** pre-synthesised "On it / Done / Opening…" clips
  play in ~30ms and overlap planning/execution, especially Tier 2.
- **Skip speech when action is the reply:** mute/open/close need a
  chime or HUD flash, not a sentence. Speech is for information,
  confirmation of risky ops, and async completion.
- **Barge-in:** user speech stops TTS instantly; follow-up window
  stays open with screen context for "close it" style turns.
- Keep STT, SLM and TTS resident and warm; cold model load is a
  multi-second tax that must never appear mid-conversation.

## Continuous learning — teach once, then it learns

Yes: seed-teach once (corpus + teacher expansion), then a closed
loop. But never unsupervised online self-training on its own
outputs — that is reflex poisoning at model scale. The loop:
1. Log every command: audio features/transcript, screen context,
   chosen op, verified outcome, user correction if any.
2. Auto-label from verification (tab/app/tree readback = success
   label; user repeat/correction = failure label). Optional BYOK
   teacher relabels ambiguous failures overnight.
3. Weekly retrain (LoRA) of intent SLM + ASR hotword/context
   updates; gated by held-out eval (op/slot accuracy, false-action
   rate, latency). Ship only if better; keep rollback.
4. Personalisation is per-user and local: voice, apps, routines,
   pronoun habits. Fleet learning only via opt-in anonymised
   failure patterns, never raw audio/screen by default.

Simulation (10k commands, failure-budget model): proposed fixes
75% end-to-end; continuous learning at ~150 cmds/day with
auto-verified labels reaches ~91% by week 12, ~95% week 26;
with BYOK teacher relabelling ~94% week 12, ~96% week 26.
97% needs total failure budget ~3% across 7 sections (avg
0.43%/section), e.g. endpoint .3 / ASR .6 / planner .4 / context
.8 / exec .4 / verify .15 / TTS .2 (% fail). That requires
lowering floors, not just more training: better mic/placement and
ASR vocabulary, richer screen context, and counting a good
clarifying question as success rather than failure. Context
binding is the highest-leverage section (+3.3 pts if halved).

Prompt optimisation is part of the loop, not manual craft: the
BYOK teacher AI reviews weekly failures and proposes prompt/
few-shot/context-format revisions for the SLM; each candidate is
scored on the held-out eval set and only shipped if it beats the
current prompt (DSPy-style). Prompt, examples, and model version
are versioned together with rollback.

## Hobby vision: projector JARVIS (Adrian, 2026-12-19)

This is a hobby project. End vision: project the HUD on a wall/
projector, control 3D objects with camera-tracked hand motions,
fully personal assistant on screen — real JARVIS. Stack: MediaPipe
Hands (21 landmarks/hand, CPU, free) for pinch/grab/rotate/throw,
Three.js/WebGL HUD scene (orb, panels, 3D objects as spatial
widgets), voice for commands, gestures for manipulation. Voice
says what, hands say where. Calibration: camera-to-projector
homography so hand position maps to projected pixels. Build order:
voice reliability first (Weeks 1-3), then gesture layer, then
projector mode (dark UI, huge type, distance-readable).

## Simulation results (2026-12-19)

`tools/jarvis_sim.py` — 100,000-command Monte Carlo, current code
vs proposed design (failure probabilities are assumptions from the
architecture dissection, not measurements; the ranking of breakage
is the output, to be replaced by real logged outcomes):

- Current: 23.9% end-to-end success, first-feedback p50 2,746ms,
  p95 3,862ms.
- Proposed fixes: 75.6% success, p50 680ms, p95 1,230ms.
- Proposed failures per 100k: context binding 7,112; ASR mishear
  4,647; planner routing 3,567; exec backend 3,214; wake/endpoint
  2,908; false success 1,492; TTS reply 1,476. No single
  catastrophic class remains; it is small percentages compounding
  across all seven sections.

`tools/jarvis_learning_sim.py` — continuous learning on top of the
proposed fixes, ~150 commands/day with verified labels + BYOK
teacher relabelling + prompt optimisation:

- 5k commands (~5 weeks): 90.1%
- 10k (~9.5 weeks): 94.8%
- 20k (~19 weeks): 96.9%
- 30k (~29 weeks): 97.14%, settling at a 97.18% ceiling

Crossing 97% needs all three: the learning loop, floor-lowering
(mic placement + ASR hotwords, richer screen context, pinned exec
backends), and counting a good clarifying question as success.
Without floor-lowering the ceiling is ~96.3% however long it
trains. Prompt optimisation does not raise the ceiling; it reaches
"feels smart" ~3-4 weeks sooner because planner + context are the
biggest early failure sections.

Next proof needed: real ASR+SLM latency and fine-tune accuracy on
an actual 8GB CPU machine, and real command logs to replace the
assumed failure probabilities.

## Long-term roadmap + movie gap

See docs/ROADMAP.md. Summary: Phase 0 reliability (Weeks 1-3),
Phase 1 learning loop, Phase 2 projector+gestures (corner
mapping first), Phase 3 WiFi ambient + Pepper's ghost, Phase 4
floor-lowering toward 97% voice / 94% gesture. Movie parity:
~59% capability, ~85% visitor experience, hard physical ceiling
~88-92% experience. Physical limits: mid-air hologram, haptics,
acoustics floor, inference latency, sensor/actuator coverage.
Fictional limits: instant perfect knowledge, total anticipation.
