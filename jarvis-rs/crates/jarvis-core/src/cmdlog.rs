//! Truthful command log: one JSONL record per utterance, with the exact
//! transcript, the tier/op chosen, per-op execution results and a separate
//! verification event when an effect readback confirms (or contradicts) the
//! action. Nothing here claims a verified outcome the executor did not
//! observe: ops with no readback target are logged as such, not as success.

use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static FILE: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();

fn log_path() -> PathBuf {
    if let Ok(d) = std::env::var("JARVIS_DATA_DIR") {
        return PathBuf::from(d).join("logs").join("commands.jsonl");
    }
    PathBuf::from("logs").join("commands.jsonl")
}

fn writer() -> &'static Mutex<Option<std::fs::File>> {
    FILE.get_or_init(|| {
        let p = log_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map_err(|e| eprintln!("[log] cannot open {}: {e}", p.display()))
            .ok();
        Mutex::new(f)
    })
}

/// Append one JSON object per line. Never panics and never blocks the audio
/// loop on disk for long: one small line + flush.
pub fn record(v: Value) {
    let mut guard = writer().lock().unwrap_or_else(|e| e.into_inner());
    let Some(f) = guard.as_mut() else { return };
    let mut line = match serde_json::to_string(&v) {
        Ok(s) => s,
        Err(_) => return,
    };
    line.push('\n');
    if f.write_all(line.as_bytes()).is_err() || f.flush().is_err() {
        // Stop trying to write to a broken log rather than spam errors.
        *guard = None;
    }
}

pub fn ts() -> String {
    // RFC3339-ish UTC without pulling in a time crate: the process start
    // wall clock is enough for ordering, and the JSONL is append-only.
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

/// A command record as emitted by the worker. `verification` is "pending"
/// until the verifier thread appends a separate `verification` event.
pub fn command_start(
    transcript: &str,
    source: &str,
    phase: &str,
    duration_s: f32,
) -> Value {
    json!({
        "ts": ts(),
        "event": "command",
        "transcript": transcript,
        "source": source,
        "phase": phase,
        "duration_s": duration_s,
    })
}

pub fn command_end(
    transcript: &str,
    tier: &str,
    plan_ms: f32,
    ops: &[Value],
    exec_ok: bool,
    reply: Option<&str>,
    learned: bool,
) -> Value {
    json!({
        "ts": ts(),
        "event": "command_end",
        "transcript": transcript,
        "tier": tier,
        "plan_ms": plan_ms,
        "ops": ops,
        "exec_ok": exec_ok,
        "verification": "pending",
        "reply": reply,
        "learned": learned,
    })
}

pub fn op_result(operation: &str, ok: bool, ms: f32, msg: &str) -> Value {
    json!({
        "op": operation,
        "ok": ok,
        "ms": ms,
        "msg": msg,
    })
}

pub fn verification(transcript: &str, op: &str, verified: bool, detail: &str) -> Value {
    json!({
        "ts": ts(),
        "event": "verification",
        "transcript": transcript,
        "op": op,
        "verified": verified,
        "detail": detail,
    })
}

pub fn discarded(transcript: &str, reason: &str, source: &str, dur: f32) -> Value {
    json!({
        "ts": ts(),
        "event": "discarded",
        "transcript": transcript,
        "reason": reason,
        "source": source,
        "duration_s": dur,
    })
}