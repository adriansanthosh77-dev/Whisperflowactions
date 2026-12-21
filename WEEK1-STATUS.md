# JARVIS Week 1 — session status (2026-12-21)

Resume here if picking this up later. Everything needed is in `handoff/`
(docs, kickoff prompt, simulators) plus the branches below.

## What this is

Phase 0 Week 1 reliability kickoff for the Whisperflowactions/JARVIS
repo (`jarvis-rs/` is the canonical Rust voice path). Full instructions:
`handoff/kickoff-prompt.txt`. Directions: `handoff/docs/DIRECTIONS.md`,
roadmap: `handoff/docs/ROADMAP.md`.

## Branches

| Branch | Contains | Status |
|---|---|---|
| `wip/week1-baseline` | WIP commit `1807c50` — the uncommitted jarvis-rs changes that existed before kickoff | baseline snapshot |
| `week1-hermes` | `1807c50` + `c62ebb7` — Hermes agent's Week 1 implementation | DONE (see below) |
| `week1-opencode` | `1807c50` only | agent died on network error, no changes |

## Hermes result (`week1-hermes`, commit c62ebb7)

914 insertions, 13 files under `jarvis-rs/`:

- `cmdlog.rs` (new): append-only JSONL per command — transcript, source,
  phase, duration, tier, plan ms, per-op ok/ms/msg, reply, learned flag.
- `hud.rs` (new): loopback WebSocket server publishing captions/state/
  verification events; wired into `jarvis live` via `--hud-port`.
- `wake.rs`: endpointing (0.9s trailing silence, 0.8s VAD silence, 0.2s
  speech floor), short-command allow-list, self-speech no longer re-arms
  window, discards logged with reasons.
- `wake_text.rs`: fixed bare wake-word-at-end bug; wake stripping no
  longer deletes mid-utterance words or content punctuation.
- `plan.rs`: raw-text type/dictate (URLs/decimals/quotes survive), spoken
  number words (fixed parse_count off-by-one), conjunction bail-out
  removed, "open a new tab" fallthrough fixed.
- `exec/`: `verify_launch`/`verify_typed` readbacks — real verification.

Build green; `cargo test --release -p jarvis-core` green except one
ignored Windows-only integration test.

### Known issues to fix before demo

1. Corpus diff 701/704 — three mismatches:
   - "open new tab" → `new_tab` instead of `web_tab` (needs ruling)
   - **"write an email to my boss" → `type` instead of chat (regression,
     must fix)**
   - "open the calculator and multiply 12 by 8" → `web_task` instead of
     composed launch_app (needs triage)
2. No real-audio verification — endpointing changes are untested with a
   mic. Run `jarvis wake`/`jarvis live` on Windows and check
   `logs/commands.jsonl` for real success rate + p50 latency.
3. `jarvis-rs/HANDOFF.md` was never read by the agent — env-var wiring
   docs unverified.
4. HUD feed not visually verified (rune-hud not built; Electron HUD not
   pointed at the new server).

## To resume

```powershell
cd jarvis-rs
cargo build --release -p jarvis
cargo test --release -p jarvis-core
.\target\release\jarvis.exe --plan "open two tabs"   # inspect planner
.\target\release\jarvis.exe wake                     # live mic test
```

Compare `week1-hermes` vs a fresh run if desired; merge the better one
into `master`. Week 2 scope is in `handoff/docs/DIRECTIONS.md` (fix
order section) — do NOT start it until Week 1 exit criteria pass:
~75% end-to-end voice success, p50 feedback <800ms.
