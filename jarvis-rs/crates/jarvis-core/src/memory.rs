//! Persistent personal store — long-term memory notes and reminders.
//! Mirrors the Python memory/reminder executors that were planned but never
//! implemented in the Rust port.
//!
//! - `~/.jarvis/memory.md` — append-only "remember that ..." notes, one per
//!   line as `{unix_epoch} — {text}`.
//! - `~/.jarvis/reminders.json` — [{text, due_epoch}] checked by the wake
//!   loop before each command.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reminder {
    text: String,
    due_epoch: u64,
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

fn memory_path() -> PathBuf {
    data_dir().join("memory.md")
}

fn reminders_path() -> PathBuf {
    data_dir().join("reminders.json")
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_reminders() -> Vec<Reminder> {
    std::fs::read_to_string(reminders_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_reminders(list: &[Reminder]) {
    let path = reminders_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(list) {
        let _ = std::fs::write(&path, json);
    }
}

/// "remember that X" — append a note, return a spoken confirmation.
pub fn remember(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "Remember what?".into();
    }
    let path = memory_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let line = format!("{} — {}\n", now_epoch(), text);
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut f) => {
            let _ = f.write_all(line.as_bytes());
            format!("Got it — I'll remember that {text}.")
        }
        Err(e) => format!("I couldn't save that to memory: {e}"),
    }
}

/// Token-overlap search over memory notes. `scope` may be "yesterday",
/// "last_week", or "all"; `query` narrows further when present.
pub fn search(query: &str, scope: &str) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(memory_path()) else {
        return Vec::new();
    };
    let now = now_epoch();
    let min_epoch = match scope {
        "yesterday" => now.saturating_sub(86400),
        "last_week" => now.saturating_sub(7 * 86400),
        _ => 0,
    };
    let q_tokens: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 2)
        .map(String::from)
        .collect();
    let mut scored: Vec<(usize, String)> = Vec::new();
    for line in content.lines() {
        let Some((ep, body)) = line.split_once(" — ") else {
            continue;
        };
        let Ok(ep) = ep.trim().parse::<u64>() else {
            continue;
        };
        if ep < min_epoch {
            continue;
        }
        let lower = body.to_lowercase();
        let score = if q_tokens.is_empty() {
            1
        } else {
            q_tokens
                .iter()
                .filter(|t| lower.contains(t.as_str()))
                .count()
        };
        if score > 0 {
            scored.push((score, body.trim().to_string()));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.truncate(5);
    scored.into_iter().map(|(_, b)| b).collect()
}

/// Schedule a reminder `delay_seconds` from now.
pub fn add_reminder(text: &str, delay_seconds: f64) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "Remind you to do what?".into();
    }
    let mut list = read_reminders();
    list.push(Reminder {
        text: text.to_string(),
        due_epoch: now_epoch() + delay_seconds.max(0.0) as u64,
    });
    write_reminders(&list);
    let mins = (delay_seconds / 60.0).round() as u64;
    if delay_seconds < 120.0 {
        format!(
            "Okay — I'll remind you to {text} in {} seconds.",
            delay_seconds as u64
        )
    } else {
        format!("Okay — I'll remind you to {text} in {mins} minutes.")
    }
}

/// Pop all due reminders; returns their texts (caller speaks them).
pub fn due_reminders() -> Vec<String> {
    let mut list = read_reminders();
    let now = now_epoch();
    let (due, pending): (Vec<Reminder>, Vec<Reminder>) =
        list.drain(..).partition(|r| r.due_epoch <= now);
    if !due.is_empty() {
        write_reminders(&pending);
    }
    due.into_iter().map(|r| r.text).collect()
}
