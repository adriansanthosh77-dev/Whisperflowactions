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
    /// Semantic embedding for fuzzy matching — absent in stores written
    /// before fuzzy reflexes existed (serde default keeps them loadable).
    #[serde(default)]
    embedding: Option<Vec<f32>>,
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

/// Look up a previously learned plan by exact normalized phrase. Cheap —
/// no embedder involved, safe to run before every planning tier.
/// Hits are counted in memory; the file is rewritten on `record`.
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

/// Fuzzy lookup: cosine-match the query embedding against stored entry
/// embeddings. Called from the cascade *after* fast_plan so cheap commands
/// never touch the embedder; commands that reach it would pay the same
/// cold model load at the intent tier anyway.
/// `JARVIS_REFLEX_FUZZY=0` disables; `JARVIS_REFLEX_THRESHOLD` sets the
/// floor (default 0.80).
pub fn lookup_fuzzy(text: &str) -> Option<Vec<Op>> {
    if std::env::var("JARVIS_REFLEX_FUZZY")
        .map(|v| v == "0")
        .unwrap_or(false)
    {
        return None;
    }
    // Deliberately NOT gated on embedder_ready(): the intent tier right
    // behind us pays the same cold model load anyway, so skipping fuzzy on
    // a cold engine just guarantees a miss. embed_text() initializes
    // lazily; if init fails it returns None and we fall through.
    let phrase = normalize(text);
    if phrase.is_empty() {
        return None;
    }
    let q = crate::intent::embed_text(&phrase, true)?;
    let threshold: f32 = std::env::var("JARVIS_REFLEX_THRESHOLD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.80);
    let mut guard = store().lock().unwrap();
    // Backfill embeddings for entries recorded before the embedder was warm
    // (or before fuzzy matching existed). Capped per call so a large cold
    // store can't stall the planner; leftovers fill in on later lookups.
    const BACKFILL_PER_CALL: usize = 20;
    let mut backfilled = 0usize;
    for e in guard.entries.iter_mut() {
        if backfilled >= BACKFILL_PER_CALL {
            break;
        }
        if e.embedding.is_none() {
            if let Some(v) = crate::intent::embed_text(&e.phrase, false) {
                e.embedding = Some(v);
                backfilled += 1;
            }
        }
    }
    if backfilled > 0 {
        save(&guard);
    }
    let mut best: Option<(usize, f32)> = None;
    for (i, e) in guard.entries.iter().enumerate() {
        let Some(v) = &e.embedding else { continue };
        if v.len() != q.len() {
            continue; // stored under a different embedding model
        }
        let s = crate::intent::cosine(&q, v);
        if best.map(|(_, bs)| s > bs).unwrap_or(true) {
            best = Some((i, s));
        }
    }
    let (idx, score) = best?;
    if score < threshold {
        return None;
    }
    let e = &mut guard.entries[idx];
    e.hits += 1;
    eprintln!(
        "[reflex] fuzzy hit '{}' ~ '{}' sim={score:.2}",
        phrase, e.phrase
    );
    let ops = e.ops.clone();
    if e.hits % 25 == 0 {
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
    // Embed on the passage side so lookups match intent exemplar semantics.
    // Skip entirely when fuzzy matching is disabled — no point paying the
    // embedder cost for vectors nothing will read.
    let fuzzy_on = std::env::var("JARVIS_REFLEX_FUZZY")
        .map(|v| v != "0")
        .unwrap_or(true);
    // Only embed when the engine is already warm — record() runs on the
    // wake thread and a cold embedder init would stall the loop for ~a
    // minute on CPU. Entries recorded cold simply lack embeddings until a
    // later record refreshes them.
    let embedding = if fuzzy_on && crate::intent::embedder_ready() {
        crate::intent::embed_text(&phrase, false)
    } else {
        None
    };
    if let Some(e) = guard.entries.iter_mut().find(|e| e.phrase == phrase) {
        e.ops = ops.to_vec();
        e.learned_tier = tier.to_string();
        if embedding.is_some() {
            e.embedding = embedding;
        }
    } else {
        guard.entries.push(Entry {
            phrase,
            ops: ops.to_vec(),
            hits: 0,
            learned_tier: tier.to_string(),
            embedding,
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
