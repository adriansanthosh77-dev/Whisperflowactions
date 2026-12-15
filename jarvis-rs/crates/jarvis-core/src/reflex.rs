//! Learned reflexes — persistent `utterance -> ops` store.
//!
//! When a command can only be planned by a slow tier (embedding intent,
//! cloud/Ollama LLM, smart fallback) and executes successfully, the plan is
//! recorded here. Future occurrences of the same phrase replay the stored
//! ops in ~microseconds — the "reflex" tier sits ahead of composition in
//! `plan_with_tier`, so learned commands get faster every time they are used.
//!
//! Store file: `$JARVIS_DATA_DIR/reflexes.json`, else `~/.jarvis/reflexes.json`.

use crate::op::Op;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const MAX_ENTRIES: usize = 800;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    phrase: String,
    ops: Vec<Op>,
    hits: u64,
    learned_tier: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    entries: Vec<Entry>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store() -> &'static Mutex<Store> {
    STORE.get_or_init(|| Mutex::new(load()))
}

fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("JARVIS_DATA_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".jarvis")
}

fn store_path() -> PathBuf {
    data_dir().join("reflexes.json")
}

fn load() -> Store {
    let path = store_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(store: &Store) {
    let path = store_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(store) {
        let _ = std::fs::write(&path, json);
    }
}

/// Normalize a phrase for matching: lowercase, collapse whitespace, drop
/// trailing punctuation. Enough to absorb ASR/casing variance on repeats.
pub fn normalize(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(|c: char| c == '?' || c == '!' || c == '.')
        .to_string()
}

/// Tiers worth promoting to reflexes — the slow paths. `fast`, `compose`,
/// `reflex`, and `agent` are excluded (already fast or not replayable).
pub fn is_learnable(tier: &str) -> bool {
    matches!(tier, "intent" | "llm" | "fallback")
}

/// Ops that must never be frozen into a reflex: agent goals are contextual,
/// chat replies are generated fresh, and waits are timing artifacts.
fn replayable(ops: &[Op]) -> bool {
    !ops.is_empty()
        && ops.iter().all(|o| {
            !matches!(
                o.operation().as_str(),
                "agent_task" | "chat" | "chat_reflex" | "wait"
            )
        })
}

/// Look up a previously learned plan. Hits are counted in memory; the file
/// is rewritten on `record` (lookup-hit flushes are debounced by design).
pub fn lookup(text: &str) -> Option<Vec<Op>> {
    let phrase = normalize(text);
    if phrase.is_empty() {
        return None;
    }
    let mut guard = store().lock().unwrap();
    let idx = guard.entries.iter().position(|e| e.phrase == phrase)?;
    guard.entries[idx].hits += 1;
    let ops = guard.entries[idx].ops.clone();
    if guard.entries[idx].hits % 25 == 0 {
        save(&guard);
    }
    Some(ops)
}

/// Record a successful plan as a reflex for `phrase`.
pub fn record(text: &str, ops: &[Op], tier: &str) {
    let phrase = normalize(text);
    if phrase.is_empty() || !replayable(ops) {
        return;
    }
    let mut guard = store().lock().unwrap();
    if let Some(e) = guard.entries.iter_mut().find(|e| e.phrase == phrase) {
        e.ops = ops.to_vec();
        e.learned_tier = tier.to_string();
    } else {
        guard.entries.push(Entry {
            phrase,
            ops: ops.to_vec(),
            hits: 0,
            learned_tier: tier.to_string(),
        });
        if guard.entries.len() > MAX_ENTRIES {
            // Evict the least-used entries.
            guard.entries.sort_by_key(|e| e.hits);
            let excess = guard.entries.len() - MAX_ENTRIES;
            guard.entries.drain(..excess);
        }
    }
    save(&guard);
}

/// Stats for `jarvis status` / debugging.
pub fn stats() -> (usize, u64) {
    let guard = store().lock().unwrap();
    (
        guard.entries.len(),
        guard.entries.iter().map(|e| e.hits).sum(),
    )
}
