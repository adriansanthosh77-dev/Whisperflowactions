//! agent-reach + hex wrappers — media transcription, platform reads, meetings.
//! Mirrors executors/agent_reach_executor.py.

use super::cli::{last_json, resolve, run};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

pub struct Reach {
    reach: Option<String>,
    bili: Option<String>,
    ytdlp: Option<String>,
    hex: Option<String>,
}

fn needs_shell(path: &str) -> bool {
    let l = path.to_lowercase();
    l.ends_with(".cmd") || l.ends_with(".bat")
}

fn cmd_prefix(bin: &Option<String>) -> Vec<String> {
    match bin {
        None => vec![],
        Some(b) if needs_shell(b) => vec!["cmd".into(), "/c".into(), b.clone()],
        Some(b) => vec![b.clone()],
    }
}

fn resolve_hex() -> Option<String> {
    if let Ok(p) = std::env::var("HEX_BIN") {
        if PathBuf::from(&p).is_file() {
            return Some(p);
        }
    }
    if let Some(h) = resolve("", &["hex", "hex.com", "hex.exe"]) {
        return Some(h);
    }
    if cfg!(windows) {
        if let Ok(appdata) = std::env::var("APPDATA") {
            for name in ["hex.exe", "hex.com"] {
                let c = PathBuf::from(&appdata).join("hex").join("bin").join(name);
                if c.is_file() {
                    return Some(c.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

impl Reach {
    pub fn new() -> Self {
        Self {
            reach: resolve(
                "AGENT_REACH_BIN",
                &["agent-reach", "agent-reach.cmd", "agent-reach.exe"],
            ),
            bili: resolve("BILI_BIN", &["bili", "bili.cmd", "bili.exe"]),
            ytdlp: resolve("YT_DLP_BIN", &["yt-dlp", "yt-dlp.exe"]),
            hex: resolve_hex(),
        }
    }

    fn run_bin(&self, bin: &Option<String>, args: &[&str], timeout: Duration) -> Value {
        let prefix = cmd_prefix(bin);
        if prefix.is_empty() {
            return json!({"ok": false, "error": {"message": "binary not found"}});
        }
        let mut full: Vec<String> = prefix;
        full.extend(args.iter().map(|s| s.to_string()));
        let cmd0 = full.remove(0);
        let rest: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
        let out = run(&cmd0, &rest, timeout, None);
        if out.timed_out {
            return json!({"ok": false, "error": {"message": "timed out"}});
        }
        if let Some(v) = last_json(&out.stdout) {
            return v;
        }
        if out.stdout.trim().is_empty() {
            return json!({"ok": false, "error": {"message": out.stderr.chars().take(300).collect::<String>()}});
        }
        json!({"ok": true, "data": {"text": out.stdout.trim()}})
    }

    pub fn status(&self) -> Value {
        json!({
            "ok": true,
            "data": {
                "agent_reach": self.reach.is_some(),
                "yt_dlp": self.ytdlp.is_some(),
                "bili": self.bili.is_some(),
                "hex": self.hex.is_some(),
            }
        })
    }

    // ── hex ────────────────────────────────────────────────────────────

    pub fn hex_status(&self) -> Value {
        let Some(h) = &self.hex else {
            return json!({"ok": false, "error": {"message": "hex not installed"}});
        };
        self.run_bin(
            &Some(h.clone()),
            &["status", "--json"],
            Duration::from_secs(15),
        )
    }

    /// hex dictation start|stop|toggle|cancel [--raw]; auto `hex start` on demand.
    pub fn hex_dictation(&self, action: &str, raw: bool) -> Value {
        let Some(h) = &self.hex else {
            return json!({"ok": false, "error": {"message": "hex not installed"}});
        };
        let mut args = vec!["dictation", action];
        if action == "stop" {
            args.push("--print");
        }
        if raw {
            args.push("--raw");
        }
        let env = self.run_bin(&Some(h.clone()), &args, Duration::from_secs(120));
        let ok = env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        if !ok {
            // App not running — start it and retry once.
            let _ = self.run_bin(&Some(h.clone()), &["start"], Duration::from_secs(60));
            return self.run_bin(&Some(h.clone()), &args, Duration::from_secs(120));
        }
        env
    }

    /// hex meetings: list or BM25 search over recorded transcripts.
    pub fn hex_meetings(&self, query: &str, limit: usize) -> Value {
        let Some(h) = &self.hex else {
            return json!({"ok": false, "error": {"message": "hex not installed"}});
        };
        // `hex meetings list|search` — read-only, works without the app running.
        let args: Vec<String> = if query.is_empty() {
            vec!["meetings".into(), "list".into()]
        } else {
            vec![
                "meetings".into(),
                "search".into(),
                query.to_string(),
                "--limit".into(),
                limit.to_string(),
            ]
        };
        let argrefs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        self.run_bin(&Some(h.clone()), &argrefs, Duration::from_secs(30))
    }

    // ── agent-reach ────────────────────────────────────────────────────

    pub fn reach_status(&self) -> Value {
        self.status()
    }

    pub fn transcribe(&self, source: &str) -> Value {
        // Local file -> hex first (Parakeet, no key), then agent-reach.
        if PathBuf::from(source).is_file() {
            if let Some(h) = &self.hex {
                let env = self.run_bin(
                    &Some(h.clone()),
                    &["transcribe", source],
                    Duration::from_secs(600),
                );
                let ok = env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if ok {
                    return env;
                }
            }
        }
        if self.reach.is_none() {
            return json!({"ok": false, "error": {"message": "agent-reach not installed and hex unavailable"}});
        }
        self.run_bin(
            &self.reach,
            &["transcribe", source],
            Duration::from_secs(600),
        )
    }

    pub fn video_info(&self, url: &str) -> Value {
        if self.reach.is_none() {
            return json!({"ok": false, "error": {"message": "agent-reach not installed"}});
        }
        self.run_bin(
            &self.reach,
            &["youtube", "info", url],
            Duration::from_secs(60),
        )
    }

    pub fn subtitles(&self, url: &str) -> Value {
        if self.reach.is_none() {
            return json!({"ok": false, "error": {"message": "agent-reach not installed"}});
        }
        self.run_bin(
            &self.reach,
            &["youtube", "subtitles", url],
            Duration::from_secs(120),
        )
    }

    pub fn read_url(&self, url: &str) -> Value {
        if self.reach.is_none() {
            return json!({"ok": false, "error": {"message": "agent-reach not installed"}});
        }
        self.run_bin(&self.reach, &["read", url], Duration::from_secs(60))
    }

    pub fn bili_search(&self, query: &str) -> Value {
        if self.bili.is_none() {
            return json!({"ok": false, "error": {"message": "bili not installed"}});
        }
        self.run_bin(
            &self.bili,
            &["search", query, "--type", "video", "--count", "5"],
            Duration::from_secs(60),
        )
    }
}
