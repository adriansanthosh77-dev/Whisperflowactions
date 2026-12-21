# Whisperflowactions architecture dissection — why commands don't work well

Date: 2026-12-19 · Commit checked: e781915 · Read-only code inspection
(no repo code was executed; findings are code-evidence-based)

## Verdict

The idea and the cascade design are sound. The implementation has grown
into **three voice front doors, two diverging planners, and ~7 external
execution backends**, with first-match-wins routing, no confidence
arbitration, success reported without verification, and a test corpus
that measures rehearsed phrases instead of real command success. Every
layer independently eats or corrupts some commands, so the user
experience is "sometimes works, often doesn't, never tells me why."

## Layer 1 — Voice: commands are lost before planning

1. **Python wake word never records.** "Hey jarvis" triggers a greeting
   routine that sets the HUD to LISTENING but never calls
   `record_until_silence` (`core/orchestrator.py:964-1005`). Commands
   spoken after wake are simply not captured. No debounce; a silent
   exception path can kill wake detection for the session.
2. **Endpointing cuts commands in half.** 400ms silence ends a Python
   command; Rust VAD/streaming endpoint at 0.4s. Natural mid-command
   pauses are 300–700ms, so "open… YouTube and search… lo-fi" fragments
   — and Rust's 30s follow-up window then executes fragments and
   ambient speech as commands.
3. **Short commands discarded.** 0.7s minimum speech
   (`MIN_STT_SPEECH_SECONDS`) rejects "stop", "mute", "yes", "no" —
   which also breaks voice confirmation, falling through to a blocking
   console prompt.
4. **Wake-splitting eats words (Rust).** `clean_remainder` deletes
   wake-family words anywhere in the command ("open the service page"
   → "open the page"), strips punctuation (URLs, decimals, quoted
   text), and strong variants match mid-utterance ("search for jarvis
   alternatives" → command "alternatives").
5. **Mic/config traps.** Python ignores `MICROPHONE_INDEX`; Rust
   defaults to a "realtek" device (Adrian's machine hardcoded); KWS
   default pack is zh-en, which the repo's own HANDOFF says never
   fires on English; ~126 env vars, several presence-checked so
   `=0` still enables features; cloud ASR defaults to auto, silently
   sending command audio to Groq if a key exists.
6. **ASR integrity.** No vocabulary biasing for app/Indian names,
   heuristic fake confidence, hybrid double-decode paying 5–10s,
   partial transcripts thrown away while competing for the inference
   lock, HUD (rune-hud) doesn't show captions so mishears are invisible.

## Layer 2 — Planner: wrong op, first step only, or collapse

1. **Multi-step collapse (highest impact).** Compose only splits on
   and/then with both halves starting from ~45 hardcoded prefixes;
   worse, `plan.rs` returns `[]` immediately if it sees " and ",
   skipping deterministic handlers — so failed composition degrades to
   single-op intent/LLM, and "type hi and bye" breaks. Python splits
   on every "and"/comma, destroying dictated text and queries. The
   corpus itself expects truncated plans for multi-step rows.
2. **Learned-reflex poisoning.** Fallback guesses that merely execute
   get frozen and replay ahead of composition/context; fuzzy replay is
   slot-blind (cosine ≥0.80, no margin, no slot comparison) — "delete
   report.pdf" vs "delete report2.pdf" can replay old slots. No
   unlearn, no success threshold, no expiry.
3. **First-match regex misroutes.** Generic patterns steal specific
   ones (`check X` → web_check, any "screenshot" → screenshot);
   unknown app → Google search instead of launching/failing; live-web
   substring catch-all turns questions into searches; Python fuzzy
   reflex matching runs before parameterized patterns; slotless
   semantic exemplars map mute/unmute to the same op.
4. **Intent tier guesses.** Cosine ≥0.58, no second-best margin —
   antonyms (mute/unmute, up/down) live close in embedding space.
   Single-op only. Intent/fast/reflex ops bypass `validate_ops`
   entirely; op lists are hand-duplicated and already drifted.
5. **LLM tier can't plan what it doesn't know.** Rust prompt lists only
   a subset of ops (no desktop/web/memory/reminder), so novel commands
   must become chat or web search; qwen3:1.7b, 60s timeout, model
   resolution can fall back to any installed model; Groq silently
   precedes Ollama when keyed. Python LLM prompt has almost no op
   vocabulary and truncates at 128 tokens; brain_router hijacks action
   commands containing "python/research/write" into chat answers.
6. **No state.** Pronouns/follow-ups ("close it", "the second one",
   "do that again") have nothing to bind to. Memory is two
   disconnected systems; Python embeddings are never populated; Rust
   memory is substring search over markdown.
7. **Corpus overfitting.** ~130 of 788 corpus rows accept any plan
   (`*`); assertions check first op name, not slots; phrases mirror
   the regex tables; no ASR-noise/negation/follow-up cases. "701/704"
   measures rehearsal, not command success.

## Layer 3 — Executors: success without verification

1. **Setup doesn't install the defaults.** Parakeet/Kokoro deps are
   commented out in requirements; setup installs Playwright the code
   doesn't use and can abort; Ollama/model and Node CLIs never
   installed; model defaults disagree across four files.
2. **External CLI dependency web.** desktop_*/web_*/reach_*/hex_* ops
   need agent-desktop, opencli (+daemon+extension), agent-reach,
   yt-dlp, Hex — none installed or pinned; doctor reports them
   "optional" and passes when missing; binary resolution is cached at
   startup so fixing PATH mid-run does nothing.
3. **Rust web routing bug.** `cmd_owned` ignores the configured
   backend and always demands CDP; `auto` never falls back to
   opencli. The CDP browser is headless with a fresh logged-out
   profile — "open Gmail and…" lands logged out and invisible.
   `web_upload` plans fine, fails by design on CDP.
4. **Blind native ops.** Type/press fire at whatever has focus;
   launch_app reports success even on timeout; Gmail/WhatsApp are
   sleep-sequenced with no verification yet report "Message sent".
   Verification exists only in part of the Python browser path and
   never blocks.
5. **Confirmation is a label, not a prompt.** Validator fills in
   `safety_level=confirm` ("the spoken command is the confirmation");
   meanwhile `web_eval` (arbitrary JS), `empty_recycle_bin`,
   `lock_pc` are ungated. Safety model is inverted.
6. **Pipe deadlock risk (Rust).** `exec/cli.rs` polls try_wait without
   draining stdout/stderr; chatty children block on a full pipe until
   the 30–60s timeout — commands hang then fail on large pages/apps.
7. **MCP exposure.** Missing fastmcp dep breaks fresh installs;
   `fs_run` shell tool on unauthenticated 0.0.0.0:8001 SSE bypasses
   the executor layer's own shell ban.
8. **No execution tests, no CI.** 37 test files, 6 real test
   functions, 12 asserts; print-driven live-desktop scripts. Nothing
   catches regressions except Adrian noticing.

## Repo health

25 committed binaries (~166MB, 247MB clone) despite .gitignore;
nested reference repos; committed runtime data/logs; hardcoded
personal paths; no LICENSE despite MIT badge; README describes the
Python system while jarvis-rs is the frontier; Docker path cannot
work as a desktop agent.

## Fix order (impact first)

**Week 1 — stop losing commands**
1. One canonical voice path (Rust wake). Python wake either records
   or is removed. Gigaspeech KWS default; honour mic config; log
   device + raw transcript + endpoint reason per command; show
   transcript on HUD.
2. Endpointing 700–900ms + continuation merge; follow-up ≤8s;
   deadline from speech end; 0.25s short-command floor; wake phrase
   stripped only as prefix, remainder verbatim.
3. Remove conjunction bail-out; protect content spans (type/search/
   draft); compose with verb detection, not prefix list.

**Week 2 — stop wrong actions**
4. Never learn from fallback; slot-template reflexes with margin +
   unlearn; validate every tier against one generated op schema.
5. Intent tier: per-intent thresholds + margin + antonym guard;
   ambiguous → LLM/clarify instead of guessing.
6. Planner SLM upgrade: Qwen3.5-4B now; fine-tuned FunctionGemma /
   Qwen3.5-0.8B on the op schema as the real fix (see
   intent-slm-options.md). Full op vocabulary in prompt.
7. Real confirmation UX for destructive/send/eval; surface skipped ops.

**Week 3 — make execution trustworthy**
8. Truthful setup/doctor: install or remove every default dependency;
   doctor fails when a planner-emitted backend is missing; pin CLIs.
9. Fix Rust web routing + auto fallback; one browser/login story.
10. Verify focus/effect for type/click/send/launch; honest success
    messages; fix cli.rs pipe draining.
11. MCP deps + localhost/auth + gate fs_run.
12. Real tests + CI: corpus with slot assertions, ASR-noise,
    negations, follow-ups, mocked executor dispatch; recorded-WAV
    voice corpus from Adrian's mic.
13. Hygiene: purge binaries from history, add LICENSE, README = Rust
    reality (draft already written).

## What not to do

Don't add more reflexes, ops, backends or env vars until the above
lands. The system doesn't lack capability — it lacks a single path,
arbitration between tiers, and verification. Every new feature added
to three front doors and two planners makes commands less reliable.
