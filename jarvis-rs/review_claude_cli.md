# JARVIS Rust Port — CLI / MCP / Tests / Build Review

Scope: `jarvis-core` lib, `jarvis` CLI, `jarvis-mcp` MCP server. Reviewed the CLI binary, MCP surface, tests, and workspace/build health only (planner and audio internals are covered by their own reviews). Findings are prioritized; references are `file:line` from the workspace root.

---

## P1 — Correctness / protocol bugs

### 1. MCP reports "no plan" as success
`crates/jarvis-mcp/src/main.rs:57-61` (`jarvis_run`) and `:92` (`jarvis_plan`)

When the deterministic planner returns no ops, the tool returns a normal `CallToolResult` with `is_error` left `None` and the text "No deterministic plan — this command needs the LLM planner (not ported to Rust yet)." To any MCP client this is a **successful** tool call with an empty result, not a failure. A model orchestrating on top will believe the command was accepted. Set `is_error = Some(true)` (or return a distinct `state`) whenever no plan is produced. Contrast with the real failure paths at `:77` and `:117`, which do set `is_error`.

### 2. `jarvis_status` never signals failure
`crates/jarvis-mcp/src/main.rs:122-137`

`desktop_status` returning `available: false` (e.g. agent-desktop missing) is still reported as a successful tool call — `is_error` is never set. Same class of bug as #1: the client cannot distinguish "status OK" from "status unavailable".

### 3. `status` subcommand exits 0 on error
`crates/jarvis/src/main.rs:225-232`

On failure it prints `ERROR: {msg}` then bare `return` → process exits **0**. Every other error path uses a non-zero code. Scripts and CI cannot detect a failed status check.

### 4. Inconsistent, undocumented exit-code scheme
`crates/jarvis/src/main.rs` (throughout)

Exit codes are ad-hoc: `0` success, `1` generic error, `2` usage/parse error, `3` "no plan" (`:271`). But usage errors sometimes go to stderr with `exit(0)` (`--help`, line 25) while others use `exit(2)`; `say` uses `2` for empty text (`:28-36`); `--op` uses `2` for parse failure (`:234-249`). There is no documented contract and `3` is undocumented. Pick one scheme and document it in the header.

---

## P2 — Behavior / maintainability

### 5. `tts` silently swallows system-speak errors
`crates/jarvis/src/main.rs:38-76`

Line 56 is a catch-all `_ => Ok(())` inside the first `match backend`, followed by a second `match backend` at `:58+` that owns the real logic. The dummy arm means a backend not matched in the first pass reports success without doing anything, and `speak_system` errors are dropped. Collapse to a single `match` and surface errors with `exit(1)`.

### 6. `--op` overwrites caller-supplied `safety_level`
`crates/jarvis/src/main.rs:243-245` (`:244` is the literal insert)

It unconditionally sets `safety_level = "confirm"` on the decoded op, overriding whatever the caller passed. Fine as a safety default, but it silently ignores user intent — make it explicit (document it, or only default when absent).

### 7. `--plan-file` parses but ignores the expected-op column
`crates/jarvis/src/main.rs:167-169`

The TSV format is `phrase<TAB>tier<TAB>op1|op2`, but the second column (expected ops) is discarded — a diff/corpus tool passes expectations that are never asserted. Either validate against it (exit non-zero on mismatch) or drop it from the documented format.

### 8. Doc header documents 4 of ~14 subcommands
`crates/jarvis/src/main.rs:1-8`

The header and usage block list only `say`, `tts`, `transcribe`, `wake` (and one more), while the binary exposes `wake-test`, `stream-test`, `wake`, `live`, `doctor`, `browser`, `status`, `--op`, `--plan`, `--plan-file`, and the default NL loop. Undocumented surface is a trap for operators.

### 9. Global mutex held across the whole op loop; `unwrap()` panic risk
`crates/jarvis-mcp/src/main.rs:62`

`self.executor.lock().unwrap()` is held for the entire run of `jarvis_run`'s op loop. Serializes all execution (acceptable for a desktop agent) but a poisoned mutex panics the server thread instead of returning a tool error. Handle poisoning or use `lock().map_err(...)`.

### 10. `search_memory` / `reminder` are planned + validated but never executed
`crates/jarvis-core/src/plan.rs:357,886,889,1413,1431,1434,1505,1507,1820` (emitted) · `crates/jarvis-core/src/validate.rs:110,113` (whitelisted) · no arm in `crates/jarvis-core/src/exec/mod.rs`

The planner produces these ops and the validator accepts them, but the executor has no dispatch arm for either — they fall through as no-ops/unsupported. So a user asking to set a reminder or search memory gets a "valid" plan that silently does nothing. Either implement the executor arms or stop emitting the ops.

---

## P3 — Tests, deps, config

### 11. Test coverage is thin and misses the risky surfaces
- Only two Rust test files exist: `crates/jarvis-core/tests/plan_web.rs` and `crates/jarvis-core/tests/composition.rs` (planner + validator only, ~19 tests).
- **No** tests for the CLI (`crates/jarvis`), the MCP server (`crates/jarvis-mcp`), or the executor (`crates/jarvis-core/src/exec/mod.rs`, `exec/cdp.rs` — the two largest modules).
- Root `tests/` holds only Python corpus assets (`corpus_diff.py`, `voice_commands.txt`), no Rust integration tests.
- Untested specifically: exit-code contract (#3/#4), MCP error-vs-success framing (#1/#2), `search_memory`/`reminder` no-op (#10).

### 12. Dependency concerns
- `msedge-tts = "0.4"` (`crates/jarvis-core/Cargo.toml`) — pin to `0.4.1` (the 0.4 line has the known Edge 403 regression).
- `tokio = { features = ["full"] }` (`crates/jarvis-mcp/Cargo.toml`) — "full" pulls far more than the stdio transport needs; enumerate features.
- `enigo = "0.2"` (`crates/jarvis-core/Cargo.toml`) — 0.2 has known Windows input bugs; note the risk or bump.
- Broad ranges (`serde_json = "1"`, `regex = "1"`, `ureq = "2"`, `tungstenite = "0.29.0"` mixed with `"1"`-style) reduce build reproducibility.

### 13. Workspace deps are not actually shared
`Cargo.toml:1-11` defines `schemars` as the sole `[workspace.dependencies]` entry; every other crate pins its own copies (`serde`, `serde_json`, `jarvis-core` path deps aside). `resolver = "2"` is correct, but the inheritance pattern is barely used — either adopt `{ workspace = true }` consistently or drop the pretense.

### 14. No rustfmt / clippy config; Windows-only code unguarded
- No `rustfmt.toml`, `.rustfmt.toml`, `clippy.toml`, or `.clippy.toml` anywhere under `jarvis-rs` (verified by recursive search). Formatting/lint expectations are undefined.
- `crates/jarvis/src/main.rs` and `crates/jarvis-mcp/src/main.rs` contain Windows-specific behavior (enigo, desktop/agent-desktop calls) with **zero** `cfg(...)` gates (verified: no `cfg(` matches). The binaries won't build/behave on non-Windows targets without hand-editing.

### Positives
- No `TODO`, `FIXME`, `todo!`, `unimplemented!`, or `panic!` markers in any `.rs` under `crates/` (verified).
- Planner/validator unit tests are well-structured (`plan_web.rs`, `composition.rs`).

---

## Verdict

The Rust port is a credible working skeleton, not a finished product. The CLI works but has an inconsistent exit-code contract, a real `status`-exits-0 bug, a swallowed-error `tts` path, and an undocumented subcommand surface. The MCP server is the weakest link: it exposes **4 tools** against the Python server's **139-surface** (132 tools + 4 resources + 3 prompts, no SSE), and — most importantly — it reports "no plan" and "status unavailable" as **successful** calls, which will mislead any agent driving it. Tests cover the planner only; the CLI, MCP layer, and executor are untested, and two planner-emitted ops (`search_memory`, `reminder`) are planned and validated but never executed. Dependency pinning (`msedge-tts` 0.4), `tokio["full"]`, missing rustfmt/clippy config, and unguarded Windows-only code round out the build-health gaps. None of these are hard to fix; the MCP success/failure framing (#1/#2) and the silent no-op ops (#10) should be fixed first.
