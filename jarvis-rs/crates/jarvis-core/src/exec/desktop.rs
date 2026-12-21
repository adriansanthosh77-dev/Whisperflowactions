//! agent-desktop wrapper — accessibility-tree UI automation.
//! Mirrors executors/agent_desktop_executor.py.

use super::cli::{last_json, resolve, run, RunOutput};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
// Browsers have huge AX trees — needs the longer budget Python uses.
const BROWSER_TIMEOUT: Duration = Duration::from_secs(60);

/// agent-desktop's `--app` matches the window/app name, not always the
/// executable name. Try "notepad" before "notepad.exe" (and vice versa) so
/// composed launch+type plans do not miss the target.
fn app_candidates(app: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |v: &mut Vec<String>, s: String| {
        if !v.contains(&s) {
            v.push(s);
        }
    };
    if let Some(stem) = app.strip_suffix(".exe") {
        push(&mut out, stem.to_string());
    }
    push(&mut out, app.to_string());
    push(&mut out, format!("{app}.exe"));
    out
}

pub struct AgentDesktop {
    bin: Option<String>,
}

/// Prefer the standalone native engine over the npm/Node shim when it is
/// installed in the global npm prefix. The CLI protocol is identical; this
/// removes the Node process from the desktop automation path.
fn native_agent_desktop() -> Option<String> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = Path::new(&appdata)
            .join("npm/node_modules/agent-desktop/bin/agent-desktop-win32-x64.exe");
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

impl AgentDesktop {
    pub fn new() -> Self {
        let env_bin = std::env::var("AGENT_DESKTOP_BIN")
            .ok()
            .filter(|p| Path::new(p).is_file());
        let bin = env_bin.or_else(native_agent_desktop).or_else(|| {
            resolve(
                "AGENT_DESKTOP_BIN",
                &[
                    "agent-desktop",
                    "agent-desktop-win32-x64",
                    "agent-desktop-win32-x64.exe",
                ],
            )
        });
        Self { bin }
    }

    pub fn binary(&self) -> Option<&str> {
        self.bin.as_deref()
    }

    pub fn is_available(&self) -> bool {
        self.bin.is_some()
    }

    fn run(&self, args: &[&str], timeout: Duration, headed: bool) -> Value {
        let Some(bin) = &self.bin else {
            return json!({"ok": false, "error": {"message": "agent-desktop binary not found. Install: npm i -g agent-desktop"}});
        };
        let mut full: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        if headed {
            full.push("--headed".into());
        }
        let argrefs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
        let out = run(bin, &argrefs, timeout, None);
        parse_envelope(out)
    }

    /// Run with automatic --headed retry for actions that need a real session
    /// (menus, physical input). Mirrors the Python headed-fallback.
    fn run_action(&self, args: &[&str], timeout: Duration) -> Value {
        let env = self.run(args, timeout, false);
        let ok = env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let needs_headed = !ok && env.to_string().to_lowercase().contains("headed")
            || env
                .pointer("/error/code")
                .and_then(|c| c.as_str())
                .map(|c| c.contains("HEADLESS") || c.contains("NOT_ACTIONABLE"))
                .unwrap_or(false);
        if needs_headed {
            return self.run(args, timeout, true);
        }
        env
    }

    pub fn status(&self) -> Value {
        self.run(&["status"], Duration::from_secs(10), false)
    }

    pub fn list_apps(&self) -> Value {
        self.run(&["list-apps"], Duration::from_secs(10), false)
    }

    /// `desktop_task`: run a natural-language goal through agent-desktop.
    pub fn task(&self, app: &str, goal: &str) -> Value {
        let mut args = vec!["task", goal];
        if !app.is_empty() {
            args.push("--app");
            args.push(app);
        }
        self.run_action(&args, TIMEOUT)
    }

    /// `desktop_click` / `desktop_type`: element-level actions by name.
    pub fn click(&self, app: &str, target: &str) -> Value {
        let mut args = vec!["click", "--name", target];
        if !app.is_empty() {
            args.extend(["--app", app]);
        }
        self.run_action(&args, TIMEOUT)
    }

    pub fn set_value(&self, app: &str, target: &str, value: &str) -> Value {
        let mut args = vec!["set-value", "--name", target, "--value", value];
        if !app.is_empty() {
            args.extend(["--app", app]);
        }
        self.run_action(&args, TIMEOUT)
    }

    fn run_stdin(&self, args: &[&str], timeout: Duration, text: &str) -> Value {
        let Some(bin) = &self.bin else {
            return json!({"ok": false, "error": {"message": "agent-desktop binary not found"}});
        };
        let out = run(bin, args, timeout, Some(text));
        parse_envelope(out)
    }

    fn run_action_stdin(&self, args: &[&str], timeout: Duration, text: &str) -> Value {
        let first = self.run_stdin(args, timeout, text);
        if first.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return first;
        }
        let Some(bin) = &self.bin else {
            return first;
        };
        let mut full: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        full.push("--headed".into());
        let refs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
        let out = run(bin, &refs, timeout, Some(text));
        parse_envelope(out)
    }

    /// Type into an app's text field through the accessibility tree:
    /// find a textfield ref, set-value (or type) it. This is the app-bound
    /// path; if the app/field is gone it returns ok=false and the caller must
    /// not fall back to the foreground window (Hermes/other).
    pub fn type_into_app(&self, app: &str, text: &str) -> Value {
        let candidates = app_candidates(app);
        for candidate in &candidates {
            for role in ["textfield", "document"] {
                let found = self.run(
                    &["find", "--app", candidate, "--role", role, "--first"],
                    TIMEOUT,
                    false,
                );
                if !found.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue;
                }
                let ref_id = found
                    .pointer("/data/match/ref_id")
                    .or_else(|| found.pointer("/data/matches/0/ref_id"))
                    .and_then(|v| v.as_str());
                let Some(ref_id) = ref_id else {
                    continue;
                };
                let sv = self.run_action_stdin(&["set-value", ref_id, "--stdin"], TIMEOUT, text);
                if sv.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    return sv;
                }
                let ty = self.run_action_stdin(&["type", ref_id, "--stdin"], TIMEOUT, text);
                if ty.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    return ty;
                }
                return ty;
            }
        }
        json!({"ok": false, "error": {"message": format!("No text field found in {app}")}})
    }

    pub fn type_text(&self, app: &str, target: &str, text: &str) -> Value {
        let mut args = vec!["type", "--text", text];
        if !target.is_empty() {
            args.extend(["--name", target]);
        }
        if !app.is_empty() {
            args.extend(["--app", app]);
        }
        self.run_action(&args, TIMEOUT)
    }

    pub fn press(&self, app: &str, key: &str) -> Value {
        let mut args = vec!["press", key];
        if !app.is_empty() {
            args.extend(["--app", app]);
        }
        self.run_action(&args, TIMEOUT)
    }

    /// `desktop_launch`: resolve app name -> launch via agent-desktop.
    pub fn launch(&self, app: &str) -> Value {
        self.run_action(&["launch", "--app", app], TIMEOUT)
    }

    /// Snapshot for find_best matching: name/role tree of an app's windows.
    pub fn snapshot(&self, app: &str) -> Value {
        let mut args = vec!["snapshot", "--app", app, "--include-bounds"];
        args.push("--timeout-ms");
        args.push("30000");
        self.run(&args, BROWSER_TIMEOUT, false)
    }

    pub fn list_windows(&self, app: &str) -> Vec<Value> {
        let mut args = vec!["list-windows"];
        if !app.is_empty() {
            args.extend(["--app", app]);
        }
        let env = self.run(&args, Duration::from_secs(15), true);
        env.pointer("/data")
            .and_then(|d| {
                if d.is_array() {
                    Some(d.clone())
                } else {
                    d.get("windows").cloned()
                }
            })
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    }

    /// Simplified find_best: score snapshot nodes against a description.
    /// Returns the best node's ref_id or None. Mirrors the Python matcher.
    pub fn find_ref(&self, app: &str, description: &str) -> Option<String> {
        let env = self.snapshot(app);
        let nodes = env
            .pointer("/data/nodes")
            .or_else(|| env.pointer("/data/tree"))
            .cloned()
            .unwrap_or(Value::Null);
        let nodes = match nodes {
            Value::Array(a) => a,
            Value::Object(o) => o
                .get("nodes")
                .and_then(|n| n.as_array())
                .cloned()
                .unwrap_or_default(),
            _ => return None,
        };
        score_nodes(&nodes, description)
    }
}

/// Snapshot every accessible `value` (field text) in an agent-desktop
/// envelope, recursively. Used for effect readback: after typing into an
/// app we re-read the tree and check the text actually landed.
pub(crate) fn collect_values(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            if let Some(val) = o.get("value").and_then(|v| v.as_str()) {
                if !val.is_empty() {
                    out.push(val.to_string());
                }
            }
            for x in o.values() {
                collect_values(x, out);
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_values(x, out);
            }
        }
        _ => {}
    }
}

fn parse_envelope(out: RunOutput) -> Value {
    if out.timed_out {
        return json!({"ok": false, "error": {"message": "agent-desktop timed out"}});
    }
    if out.stdout.trim().is_empty() {
        return json!({"ok": false, "error": {"message": if out.stderr.is_empty() { "no output".into() } else { out.stderr.chars().take(300).collect::<String>() }}});
    }
    match last_json(&out.stdout) {
        Some(v) => v,
        None => {
            json!({"ok": false, "error": {"message": format!("unparseable output: {}", out.stdout.chars().take(300).collect::<String>())}})
        }
    }
}

const STOPWORDS: &[&str] = &[
    "the", "a", "an", "in", "on", "at", "of", "to", "for", "with", "and", "or", "button", "link",
    "menu", "item", "field", "box", "app", "window",
];

/// Token-overlap scoring over snapshot nodes — port of find_best's essence.
fn score_nodes(nodes: &[Value], description: &str) -> Option<String> {
    let desc_tokens: Vec<String> = description
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 1 && !STOPWORDS.contains(t))
        .map(|s| s.to_string())
        .collect();
    if desc_tokens.is_empty() {
        return None;
    }
    let mut best: Option<(f32, String)> = None;
    for node in nodes {
        let name = node.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let role = node.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let hay = format!("{} {}", name.to_lowercase(), role.to_lowercase());
        let hits = desc_tokens
            .iter()
            .filter(|t| hay.contains(t.as_str()))
            .count();
        if hits == 0 {
            continue;
        }
        // Prefer interactive roles; penalize unnamed containers.
        let interactive = matches!(
            role,
            "button"
                | "link"
                | "menuitem"
                | "tab"
                | "checkbox"
                | "radio"
                | "edit"
                | "textfield"
                | "combobox"
                | "listitem"
                | "treeitem"
        );
        if !interactive && name.is_empty() {
            continue;
        }
        let score = hits as f32 / desc_tokens.len() as f32 + if interactive { 0.15 } else { 0.0 };
        if node.get("ref_id").is_none() && node.get("ref").is_none() {
            continue;
        }
        let rid = node
            .get("ref_id")
            .or_else(|| node.get("ref"))
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string();
        if rid.is_empty() {
            continue;
        }
        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, rid));
        }
    }
    best.map(|(_, r)| r)
}
