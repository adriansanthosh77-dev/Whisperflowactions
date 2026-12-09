//! LLM planner fallback — Ollama /api/chat, mirroring
//! core/planner.py's `_plan_ollama` + `_smart_fallback`.
//! Only reached when the deterministic fast-plan finds nothing.

use crate::op::{Op, OpData};
use serde_json::{json, Value};
use std::env;
use std::time::Duration;

const PLANNER_PROMPT: &str = r#"You are a JSON action planner for JARVIS, a Windows voice assistant. Output ONLY a JSON array inside a ```json block — no prose.

INTENTS and how to use them:
- {"intent":"open_app","app":"<name or url>","data":{}} — launch an application or open a website. app may be a process name ("notepad","chrome","spotify") or a URL/domain ("youtube.com","gmail").
- {"intent":"browser_action","app":"browser","data":{"action":"search","query":"..."}} — web search. Use action "navigate" + "url" to open a specific site.
- {"intent":"pc_action","app":"pc","target":"","data":{"operation":"<op>", ...fields}} — any PC control. Ops:
  window: close_window, minimize_window, maximize_window, switch_window, close_tab, new_tab, reopen_closed_tab, next_tab, prev_tab, reload, browser_back, browser_forward, fullscreen, snap_left, snap_right
  keys: press (data.key="enter|esc|f5|..."), hotkey (data.keys=["ctrl","s"]), type (data.text="...")
  media: volume_up, volume_down, mute, media_play_pause, media_next, media_previous
  system: lock_pc, open_task_manager, empty_recycle_bin, get_current_time, get_battery_status, brightness_up, brightness_down, break_timer, open_settings
  desktop: desktop_press (data.app="<app>", data.key="alt+f4"), desktop_launch (data.app="<app>")
  files: open_file (data.path="..."), find_file (data.query="..."), delete (data.path="...", safety_level="confirm"), kill (data.process="...", safety_level="confirm"), rename_file (data.new_name="...", safety_level="confirm"), screenshot, open_desktop, open_downloads, open_documents, open_pictures
- {"intent":"chat","data":{"text":"<short spoken answer>"}} — questions, conversation, jokes, and anything no action can execute (e.g. ordering food → explain you can't, offer to search instead).
- {"intent":"summarize","data":{}} — summarize current page.
- Break multi-step commands into multiple array elements, in order.

EXAMPLES:
"close youtube" → [{"intent":"pc_action","app":"pc","target":"","data":{"operation":"desktop_press","app":"youtube","key":"alt+f4","safety_level":"confirm"}}]
"search youtube for lofi beats" → [{"intent":"browser_action","app":"browser","data":{"action":"search","query":"lofi beats","site":"youtube"}}]
"dim the screen" → [{"intent":"pc_action","app":"pc","target":"","data":{"operation":"brightness_down","safety_level":"safe"}}]
"what's the weather" → [{"intent":"browser_action","app":"browser","data":{"action":"search","query":"weather today","safety_level":"safe"}}]
"tell me a joke" → [{"intent":"chat","data":{"text":"Why did the chicken cross the road?..."}}]

RULES: prefer pc_action/browser_action/open_app over chat. Never invent ops not listed. Keep data fields snake_case. safety_level: "safe" normally, "confirm" for destructive actions (close app, delete)."#;

fn ollama_base() -> String {
    env::var("OLLAMA_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into())
}

fn ollama_model() -> String {
    env::var("OLLAMA_MODEL").unwrap_or_else(|_| "llama3.2:1b".into())
}

/// Pick the configured model if present in /api/tags, else the first
/// available model (mirrors _resolve_ollama_model).
fn resolve_model() -> Option<String> {
    let url = format!("{}/api/tags", ollama_base());
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(1500))
        .build();
    let resp = agent.get(&url).call().ok()?;
    let v: Value = resp.into_json().ok()?;
    let names: Vec<String> = v
        .pointer("/models")
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if names.is_empty() {
        return None;
    }
    let configured = ollama_model();
    if names.iter().any(|n| n == &configured || n.starts_with(&format!("{configured}:"))) {
        return Some(configured);
    }
    names.into_iter().next()
}

/// True if Ollama answers quickly — gate so we don't stall commands.
fn ollama_online() -> bool {
    resolve_model().is_some()
}

fn user_message(text: &str) -> String {
    // Context object isn't ported yet — command only, same as Python's
    // "Context: none" path.
    format!("Command: {text}\nContext:\nnone")
}

/// Strip markdown fences / think blocks, then pull out the first JSON array
/// (or bare objects) — mirrors _extract_json_array.
fn extract_json_array(text: &str) -> Vec<Value> {
    let mut cleaned = text.replace("```json", "").replace("```", "");
    // remove <think>...</think>
    if let Some(s) = cleaned.find("<think>") {
        if let Some(e) = cleaned[s..].find("</think>") {
            cleaned.replace_range(s..s + e + 8, "");
        }
    }
    let cleaned = cleaned.trim().trim_matches('`').trim().to_string();
    if let Ok(v) = serde_json::from_str::<Value>(&cleaned) {
        return match v {
            Value::Array(a) => a,
            other => vec![other],
        };
    }
    if let (Some(start), Some(end)) = (cleaned.find('['), cleaned.rfind(']')) {
        if end > start {
            if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(&cleaned[start..=end]) {
                return a;
            }
        }
    }
    extract_json_objects(&cleaned)
}

fn extract_json_objects(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, ch) in text.char_indices() {
        match ch {
            '{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start {
                        if let Ok(v) = serde_json::from_str::<Value>(&text[s..=i]) {
                            out.push(v);
                        }
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }
    out
}

/// Translate an LLM step {intent, app, target, data} into an executable Op.
fn step_to_op(raw: &Value, raw_text: &str) -> Option<Op> {
    let intent = raw.get("intent").and_then(|v| v.as_str()).unwrap_or("unknown");
    let app = raw.get("app").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
    let target = raw.get("target").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let confidence = raw.get("confidence").and_then(|v| v.as_f64()).unwrap_or(1.0);
    let data = raw.get("data").and_then(|v| v.as_object()).cloned().unwrap_or_default();

    let mut op = match intent {
        "open_app" => {
            let mut d = data.clone();
            if !d.contains_key("operation") {
                d.insert("operation".into(), "launch_app".into());
                if !d.contains_key("app") && app != "unknown" {
                    d.insert("app".into(), app.clone().into());
                }
            }
            // URL/domain app names route through the url field → browser.
            let app_val = d.get("app").and_then(|v| v.as_str()).unwrap_or("");
            if app_val.contains('.') && !d.contains_key("url") {
                d.insert("url".into(), app_val.into());
            }
            d.entry("safety_level".to_string()).or_insert_with(|| "safe".into());
            Op::new("pc_action", "pc", &target, d)
        }
        "browser_action" => {
            let action = data.get("action").and_then(|v| v.as_str()).unwrap_or("auto");
            // "navigate" with a url → deterministic web_navigate.
            if action == "navigate" {
                if let Some(u) = data.get("url").and_then(|v| v.as_str()) {
                    let mut d = OpData::new();
                    d.insert("operation".into(), "web_navigate".into());
                    d.insert("url".into(), u.into());
                    d.insert("safety_level".into(), "safe".into());
                    return finalize(Op::new("browser_action", "browser", &target, d), confidence, raw_text);
                }
            }
            // Route through web_task with a goal derived from the action.
            let goal = data
                .get("goal")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| match action {
                    "search" => {
                        let q = data.get("query").and_then(|v| v.as_str()).unwrap_or("");
                        match data.get("site").and_then(|v| v.as_str()) {
                            Some(site) if !site.is_empty() => format!("search for {q} on {site}"),
                            _ => format!("search for {q}"),
                        }
                    }
                    "click" => format!("click {}", data.get("target").and_then(|v| v.as_str()).unwrap_or("")),
                    other => other.to_string(),
                });
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), goal.into());
            d.insert("safety_level".into(), "safe".into());
            if let Some(q) = data.get("query") { d.insert("query".into(), q.clone()); }
            Op::new("browser_action", "browser", &target, d)
        }
        "pc_action" => {
            let mut d = data.clone();
            d.entry("safety_level".to_string()).or_insert_with(|| "safe".into());
            Op::new("pc_action", "pc", &target, d)
        }
        "chat" => {
            let mut d = data.clone();
            d.insert("operation".into(), "chat".into());
            d.insert("safety_level".into(), "safe".into());
            Op::new("pc_action", "pc", "", d)
        }
        "summarize" => {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_extract".into());
            d.insert("safety_level".into(), "safe".into());
            Op::new("browser_action", "browser", "current_page", d)
        }
        _ => {
            // Unknown/unsupported intent — answer conversationally using
            // whatever text the model produced, else a honest fallback.
            let reply = data
                .get("text")
                .and_then(|v| v.as_str())
                .map(String::from)
                .or_else(|| data.get("response").and_then(|v| v.as_str()).map(String::from))
                .unwrap_or_else(|| format!("I understood '{intent}' but can't execute that yet."));
            let mut d = OpData::new();
            d.insert("operation".into(), "chat".into());
            d.insert("text".into(), reply.into());
            d.insert("safety_level".into(), "safe".into());
            Op::new("pc_action", "pc", "", d)
        }
    };
    finalize(op, confidence, raw_text)
}

fn finalize(mut op: Op, confidence: f64, raw: &str) -> Option<Op> {
    op.confidence = confidence;
    op.raw = raw.to_string();
    Some(op)
}

/// Call Ollama and parse the step array. Returns empty on any failure.
pub fn plan_ollama(text: &str) -> Vec<Op> {
    if !ollama_online() {
        return vec![];
    }
    let Some(model) = resolve_model() else { return vec![] };
    let payload = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": PLANNER_PROMPT},
            {"role": "user", "content": user_message(text)},
        ],
        "stream": false,
        "format": "json",
        "keep_alive": "10m",
        "options": {"temperature": 0.0, "num_predict": 256, "num_ctx": 4096, "num_thread": 4},
    });
    let url = format!("{}/api/chat", ollama_base());
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).build();
    let resp = match agent.post(&url).send_json(payload) {
        Ok(r) => r,
        Err(e) => { eprintln!("[llm] ollama request failed: {e}"); return vec![]; }
    };
    let v: Value = match resp.into_json() {
        Ok(v) => v,
        Err(e) => { eprintln!("[llm] ollama bad json: {e}"); return vec![]; }
    };
    let content = v.pointer("/message/content").and_then(|c| c.as_str()).unwrap_or("");
    eprintln!("[llm] model={model} raw={}", &content[..content.len().min(200)]);
    let steps = extract_json_array(content);
    eprintln!("[llm] {} steps", steps.len());
    steps.iter().filter_map(|s| step_to_op(s, text)).collect()
}

// ── smart fallback (no AI needed) ─────────────────────────────────────────

pub fn smart_fallback(text: &str) -> Vec<Op> {
    let t = text.trim().to_lowercase();
    let raw = text.trim().to_string();

    let launch = |app: &str, url: Option<&str>, conf: f64| -> Op {
        let mut d = OpData::new();
        d.insert("operation".into(), "launch_app".into());
        d.insert("safety_level".into(), "safe".into());
        if let Some(u) = url { d.insert("url".into(), u.into()); }
        if !app.is_empty() { d.insert("app".into(), app.into()); }
        let mut o = Op::new("pc_action", "pc", app, d);
        o.confidence = conf;
        o.raw = raw.clone();
        o
    };

    // "Open X" catch-all
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:open|launch|start|go to|visit|navigate to)\s+(.+)$", &t) {
        if c.len() >= 2 {
            let target = c[1].trim().to_string();
            if target.contains('.') && !target.contains(' ') {
                let url = if target.starts_with("http") { target.clone() } else { format!("https://{target}") };
                return vec![launch("", Some(&url), 0.90)];
            }
            return vec![launch(&target, None, 0.85)];
        }
    }

    // "Open X folder/file"
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:open|launch|show|find|search(?: for)?|go to)\s+(.+?)\s+(?:file|folder|document|dir|directory)$", &t) {
        if c.len() >= 2 {
            let target = c[1].trim().to_lowercase();
            let shell_map = [
                ("documents", "shell:Personal"), ("downloads", "shell:Downloads"),
                ("pictures", "shell:My Pictures"), ("music", "shell:My Music"),
                ("videos", "shell:My Video"), ("desktop", "shell:Desktop"),
            ];
            let path = shell_map.iter().find(|(k, _)| *k == target).map(|(_, v)| *v).unwrap_or(&target);
            let mut d = OpData::new();
            d.insert("operation".into(), "launch_app".into());
            d.insert("app".into(), "explorer".into());
            d.insert("args".into(), path.into());
            d.insert("safety_level".into(), "safe".into());
            let mut o = Op::new("pc_action", "pc", &target, d);
            o.confidence = 0.95;
            o.raw = raw.clone();
            return vec![o];
        }
    }

    // "Search for X" → google
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:search|google|look up|find|search for|google for)\s+(.+)$", &t) {
        if c.len() >= 2 {
            let q = c[1].trim().to_string();
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), format!("search for {q}").into());
            d.insert("query".into(), q.clone().into());
            d.insert("safety_level".into(), "safe".into());
            let mut o = Op::new("browser_action", "google", &q, d);
            o.confidence = 0.90;
            o.raw = raw.clone();
            return vec![o];
        }
    }

    // "Click X"
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:click|press|tap|select|hit)\s+(?:the\s+|on\s+)?(.+)$", &t) {
        if c.len() >= 2 {
            let target = c[1].trim().to_string();
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), format!("click {target}").into());
            d.insert("action".into(), "click".into());
            d.insert("target".into(), target.clone().into());
            d.insert("safety_level".into(), "safe".into());
            let mut o = Op::new("browser_action", "browser", &target, d);
            o.confidence = 0.85;
            o.raw = raw.clone();
            return vec![o];
        }
    }

    // "Type X"
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:type|enter|input)\s+(.+)$", &t) {
        if c.len() >= 2 {
            let content = c[1].trim().to_string();
            let mut d = OpData::new();
            d.insert("operation".into(), "type".into());
            d.insert("text".into(), content.into());
            d.insert("safety_level".into(), "safe".into());
            let mut o = Op::new("pc_action", "pc", "", d);
            o.confidence = 0.85;
            o.raw = raw.clone();
            return vec![o];
        }
    }

    // "Summarize"
    if t.contains("summarize") || t.contains("summary") {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_extract".into());
        d.insert("safety_level".into(), "safe".into());
        let mut o = Op::new("browser_action", "browser", "current_page", d);
        o.confidence = 0.80;
        o.raw = raw.clone();
        return vec![o];
    }

    // "Go to X" URL-like
    if let Some(c) = crate::plan::caps_pub(r"(?i)^(?:go to|navigate to|head to)\s+(.+)$", &t) {
        if c.len() >= 2 {
            let target = c[1].trim().to_string();
            let url = if target.starts_with("http") { target.clone() } else { format!("https://{target}") };
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), format!("go to {target}").into());
            d.insert("action".into(), "navigate".into());
            d.insert("url".into(), url.into());
            d.insert("safety_level".into(), "safe".into());
            let mut o = Op::new("browser_action", "browser", &target, d);
            o.confidence = 0.85;
            o.raw = raw.clone();
            return vec![o];
        }
    }

    // Nothing matched
    let mut d = OpData::new();
    d.insert("operation".into(), "chat_reflex".into());
    d.insert("mode".into(), "teach_prompt".into());
    d.insert("text".into(), format!("I don't recognize '{raw}'. Teach me!").into());
    d.insert("safety_level".into(), "safe".into());
    let mut o = Op::new("pc_action", "pc", "", d);
    o.confidence = 0.0;
    o.raw = raw;
    vec![o]
}
