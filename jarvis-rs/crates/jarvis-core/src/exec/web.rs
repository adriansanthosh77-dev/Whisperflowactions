//! opencli wrapper — in-page DOM automation via the Brave extension.
//! Mirrors executors/opencli_executor.py.

use super::cli::{last_json, resolve, run, DEFAULT_TIMEOUT};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const SESSION: &str = "jarvis";

pub struct OpenCli {
    bin: Option<String>,
    prefix: Vec<String>,
}

impl OpenCli {
    pub fn new() -> Self {
        let bin = resolve("OPENCLI_BIN", &["opencli", "opencli.cmd", "opencli.exe"]);
        let prefix = Self::cli_prefix(bin.as_deref());
        Self { bin, prefix }
    }

    pub fn is_available(&self) -> bool {
        self.bin.is_some()
    }

    /// npm .cmd shims mangle quotes in args — prefer `node main.js` directly.
    fn cli_prefix(bin: Option<&str>) -> Vec<String> {
        let Some(b) = bin else { return vec![] };
        let lower = b.to_lowercase();
        if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            let script = PathBuf::from(b)
                .parent()
                .map(|d| d.join("node_modules").join("@jackwener").join("opencli").join("dist").join("src").join("main.js"));
            if let Some(s) = script {
                if s.is_file() {
                    let node = resolve("", &["node"]).unwrap_or_else(|| "node".into());
                    return vec![node, s.to_string_lossy().to_string()];
                }
            }
            return vec!["cmd".into(), "/c".into(), b.to_string()];
        }
        vec![b.to_string()]
    }

    fn base(&self) -> Vec<String> {
        let mut v = self.prefix.clone();
        v.extend(["browser".into(), SESSION.into()]);
        v
    }

    fn run_browser(&self, args: &[&str], timeout: Duration) -> Value {
        if self.bin.is_none() {
            return json!({"ok": false, "error": {"message": "opencli binary not found"}});
        }
        let mut cmd: Vec<String> = self.base();
        cmd.extend(args.iter().map(|s| s.to_string()));
        let cmd0 = cmd.remove(0);
        let rest: Vec<&str> = cmd.iter().map(|s| s.as_str()).collect();
        let out = run(&cmd0, &rest, timeout, None);
        parse_output(out)
    }

    pub fn status(&self) -> Value {
        self.run_browser(&["get", "url"], Duration::from_secs(15))
    }

    /// Raw browser command passthrough for ops not wrapped below.
    pub fn cmd(&self, args: &[&str]) -> Value {
        self.run_browser(args, DEFAULT_TIMEOUT)
    }

    /// Navigate the bound tab to a URL (`opencli browser <s> open <url>`).
    pub fn open_url(&self, url: &str) -> Value {
        let url = if url.starts_with("http://") || url.starts_with("https://") {
            url.to_string()
        } else {
            format!("https://{url}")
        };
        self.run_browser(&["open", url.as_str()], Duration::from_secs(45))
    }

    /// "search for X on SITE" -> deterministic site search URL.
    /// Returns Some(url) for known sites, None otherwise.
    pub fn search_url(site: &str, query: &str) -> Option<String> {
        let q = url_encode(query);
        let url = match site.to_lowercase().as_str() {
            "youtube" => format!("https://www.youtube.com/results?search_query={q}"),
            "google" => format!("https://www.google.com/search?q={q}"),
            "github" => format!("https://github.com/search?q={q}"),
            "reddit" => format!("https://www.reddit.com/search/?q={q}"),
            "amazon" => format!("https://www.amazon.com/s?k={q}"),
            "twitter" | "x" => format!("https://x.com/search?q={q}"),
            "spotify" => format!("https://open.spotify.com/search/{q}"),
            "netflix" => format!("https://www.netflix.com/search?q={q}"),
            "maps" => format!("https://www.google.com/maps/search/{q}"),
            "news" => format!("https://news.google.com/search?q={q}"),
            "translate" => format!("https://translate.google.com/?sl=auto&tl=en&text={q}"),
            "drive" => format!("https://drive.google.com/drive/search?q={q}"),
            "gmail" => format!("https://mail.google.com/mail/u/0/#search/{q}"),
            _ => return None,
        };
        Some(url)
    }

    // ── element ops with [N]-index fallback (mirrors Python _run_element) ──

    fn state_text(&self) -> Option<String> {
        let env = self.run_browser(&["state"], Duration::from_secs(20));
        env.get("data").and_then(|d| d.as_str()).map(|s| s.to_string())
            .or_else(|| env.pointer("/result/text").and_then(|t| t.as_str()).map(|s| s.to_string()))
    }

    /// Score element-tree lines against a description; returns "[N]" index.
    fn find_index(&self, description: &str, want_input: bool) -> Option<String> {
        let text = self.state_text()?;
        let desc_tokens: Vec<String> = description
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() > 1)
            .map(|s| s.to_string())
            .collect();
        if desc_tokens.is_empty() {
            return None;
        }
        let mut best: Option<(usize, String)> = None;
        for line in text.lines() {
            let Some(idx_start) = line.find('[') else { continue };
            let Some(idx_end) = line[idx_start..].find(']') else { continue };
            let idx = &line[idx_start + 1..idx_start + idx_end];
            let hay = line.to_lowercase();
            let hits = desc_tokens.iter().filter(|t| hay.contains(t.as_str())).count();
            if hits == 0 {
                continue;
            }
            let is_input = want_input && (hay.contains("<input") || hay.contains("textbox") || hay.contains("searchbox") || hay.contains("combobox"));
            let score = hits * 10 + if is_input { 15 } else { 0 };
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, idx.to_string()));
            }
        }
        best.map(|(_, i)| format!("[{i}]"))
    }

    /// click/type/fill/select/check/hover/upload share this path:
    /// semantic locator -> [N] index -> DOM .click() eval fallback.
    pub fn element(&self, verb: &str, locator_args: &[String], index_fallback: bool) -> Value {
        let mut args: Vec<String> = vec![verb.to_string()];
        args.extend(locator_args.iter().cloned());
        let argrefs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let env = self.run_browser(&argrefs, DEFAULT_TIMEOUT);
        let ok = env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        if ok || !index_fallback {
            return env;
        }
        // Index fallback: pull the description out of --name/--text args.
        let desc = locator_args
            .windows(2)
            .find(|w| w[0] == "--name" || w[0] == "--description")
            .map(|w| w[1].clone())
            .unwrap_or_default();
        if desc.is_empty() {
            return env;
        }
        let want_input = matches!(verb, "type" | "fill" | "select" | "upload");
        if let Some(idx) = self.find_index(&desc, want_input) {
            let mut iargs: Vec<String> = vec![verb.to_string(), "--index".into(), idx];
            // carry over non-locator args (e.g. --text for type/fill)
            let mut it = locator_args.iter();
            while let Some(a) = it.next() {
                if a == "--name" || a == "--description" { it.next(); continue; }
                if a == "--index" { it.next(); continue; }
                iargs.push(a.clone());
                if let Some(v) = it.next() { iargs.push(v.clone()); }
            }
            let irefs: Vec<&str> = iargs.iter().map(|s| s.as_str()).collect();
            let ienv = self.run_browser(&irefs, DEFAULT_TIMEOUT);
            if ienv.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                return ienv;
            }
        }
        env
    }
}


fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn parse_output(out: super::cli::RunOutput) -> Value {
    if out.timed_out {
        return json!({"ok": false, "error": {"message": "opencli timed out"}});
    }
    // Filter update-trailer lines; JSON only counts at position 0.
    let lines: Vec<&str> = out.stdout.lines()
        .filter(|l| !l.trim_start().starts_with("Update available") && !l.trim_start().starts_with("Run: npm"))
        .collect();
    let text = lines.join("\n");
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        if let Some(v) = last_json(&text) {
            // eval unwraps {result: ...}
            if let Some(r) = v.get("result") {
                return json!({"ok": true, "data": r});
            }
            return v;
        }
    }
    if out.stdout.trim().is_empty() {
        return json!({"ok": false, "error": {"message": if out.stderr.is_empty() { "no output".into() } else { out.stderr.chars().take(300).collect::<String>() }}});
    }
    json!({"ok": true, "data": {"text": out.stdout.trim()}})
}
