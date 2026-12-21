//! LLM planner fallback — Ollama /api/chat, mirroring
//! core/planner.py's `_plan_ollama` + `_smart_fallback`.
//! Only reached when the deterministic fast-plan finds nothing.

use crate::op::{Op, OpData};
use crate::validate::{validate_ops, VALID_OPS_SUMMARY};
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
  desktop: close_app (data.app="<app or site>", safety_level="confirm" — closes the app, or the browser tab when the name matches a site like "youtube"), desktop_press (data.app="<app>", data.key="alt+f4"), desktop_launch (data.app="<app>")
  files: open_file (data.path="..."), find_file (data.query="..."), delete (data.path="...", safety_level="confirm"), kill (data.process="...", safety_level="confirm"), rename_file (data.new_name="...", safety_level="confirm"), screenshot, open_desktop, open_downloads, open_documents, open_pictures
- {"intent":"chat","data":{"text":"<short spoken answer>"}} — questions, conversation, jokes, and anything no action can execute (e.g. ordering food → explain you can't, offer to search instead).
- {"intent":"summarize","data":{}} — summarize current page.
- Break multi-step commands into multiple array elements, in order.

EXAMPLES:
"close youtube" → [{"intent":"pc_action","app":"pc","target":"","data":{"operation":"close_app","app":"youtube","safety_level":"confirm"}}]
"search youtube for lofi beats" → [{"intent":"browser_action","app":"browser","data":{"action":"search","query":"lofi beats","site":"youtube"}}]
"dim the screen" → [{"intent":"pc_action","app":"pc","target":"","data":{"operation":"brightness_down","safety_level":"safe"}}]
"what's the weather" → [{"intent":"browser_action","app":"browser","data":{"action":"search","query":"weather today","safety_level":"safe"}}]
"tell me a joke" → [{"intent":"chat","data":{"text":"Why did the chicken cross the road?..."}}]

RULES: prefer pc_action/browser_action/open_app over chat. Never invent ops not listed. Keep data fields snake_case. safety_level: "safe" normally, "confirm" for destructive actions (close app, delete)."#;

fn ollama_base() -> String {
    env::var("OLLAMA_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into())
}

fn ollama_model() -> String {
    // Qwen3-1.7B Q4: best interactive planner for CPU-only ~4-core machines
    // (~20-30 tok/s; 4B-class models drop to ~8-12 tok/s = too slow for the
    // voice path). OLLAMA_MODEL=qwen3:4b for patient/offline planning.
    // See AGENTS.md "model tiers" and research_local_models.md.
    env::var("OLLAMA_MODEL").unwrap_or_else(|_| "qwen3:1.7b".into())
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
    if names
        .iter()
        .any(|n| n == &configured || n.starts_with(&format!("{configured}:")))
    {
        return Some(configured);
    }
    // Configured model missing — prefer a qwen3 if present, else first.
    if let Some(q) = names.iter().find(|n| n.contains("qwen3")) {
        return Some(q.clone());
    }
    names.into_iter().next()
}

/// True if Ollama answers quickly — gate so we don't stall commands.
fn ollama_online() -> bool {
    resolve_model().is_some()
}

fn user_message(text: &str) -> String {
    let ctx = crate::context::prompt_line();
    if ctx.is_empty() {
        format!("Command: {text}\nContext:\nnone")
    } else {
        format!("Command: {text}\nContext:\n{ctx}")
    }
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
    let intent = raw
        .get("intent")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let app = raw
        .get("app")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let target = raw
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let confidence = raw
        .get("confidence")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    let data = raw
        .get("data")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let op = match intent {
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
            d.entry("safety_level".to_string())
                .or_insert_with(|| "safe".into());
            Op::new("pc_action", "pc", &target, d)
        }
        "browser_action" => {
            let action = data
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("auto");
            // "navigate" with a url → deterministic web_navigate.
            if action == "navigate" {
                if let Some(u) = data.get("url").and_then(|v| v.as_str()) {
                    let mut d = OpData::new();
                    d.insert("operation".into(), "web_navigate".into());
                    d.insert("url".into(), u.into());
                    d.insert("safety_level".into(), "safe".into());
                    return finalize(
                        Op::new("browser_action", "browser", &target, d),
                        confidence,
                        raw_text,
                    );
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
                    "click" => format!(
                        "click {}",
                        data.get("target").and_then(|v| v.as_str()).unwrap_or("")
                    ),
                    other => other.to_string(),
                });
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), goal.into());
            d.insert("safety_level".into(), "safe".into());
            if let Some(q) = data.get("query") {
                d.insert("query".into(), q.clone());
            }
            Op::new("browser_action", "browser", &target, d)
        }
        "pc_action" => {
            let mut d = data.clone();
            d.entry("safety_level".to_string())
                .or_insert_with(|| "safe".into());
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
                .or_else(|| {
                    data.get("response")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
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

/// Raw Ollama chat completion. Returns the assistant text, None on failure.
/// `json` constrains output to JSON (planner/agent parses need it); pass
/// false for free-text replies.
fn ollama_content(system: &str, user: &str, json: bool) -> Option<String> {
    if !ollama_online() {
        return None;
    }
    let model = resolve_model()?;
    let mut payload = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "stream": false,
        "think": false,
        "keep_alive": "10m",
        "options": {"temperature": 0.0, "num_predict": 512, "num_ctx": 4096, "num_thread": 4},
    });
    if json {
        payload["format"] = json!("json");
    }
    let url = format!("{}/api/chat", ollama_base());
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .build();
    let resp = match agent.post(&url).send_json(payload) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[llm] ollama request failed: {e}");
            return None;
        }
    };
    let v: Value = match resp.into_json() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[llm] ollama bad json: {e}");
            return None;
        }
    };
    let content = v
        .pointer("/message/content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    eprintln!(
        "[llm] ollama model={model} raw={}",
        &content[..content.len().min(200)]
    );
    Some(content)
}

/// Call Ollama and parse the step array. Returns empty on any failure.
fn ask_ollama(user: &str, raw: &str) -> Vec<Op> {
    let Some(content) = ollama_content(PLANNER_PROMPT, user, true) else {
        return vec![];
    };
    let steps = extract_json_array(&content);
    eprintln!("[llm] {} steps", steps.len());
    steps.iter().filter_map(|s| step_to_op(s, raw)).collect()
}

/// Raw Groq chat completion. Returns the assistant text, None on failure.
/// Groq retires models often, so we try the configured model then a couple
/// of known-good fallbacks (GROQ_LLM_MODEL overrides the head of the list).
fn groq_content(system: &str, user: &str) -> Option<String> {
    let key = match env::var("GROQ_API_KEY") {
        Ok(k) if !k.trim().is_empty() => k,
        _ => return None,
    };
    let mut models: Vec<String> =
        vec![env::var("GROQ_LLM_MODEL").unwrap_or_else(|_| "openai/gpt-oss-120b".into())];
    for fb in ["openai/gpt-oss-120b", "qwen/qwen3.8-27b"] {
        if !models.iter().any(|m| m == fb) {
            models.push(fb.to_string());
        }
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();
    for model in &models {
        let payload = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "temperature": 0.0,
            "max_tokens": 512,
        });
        let resp = match agent
            .post("https://api.groq.com/openai/v1/chat/completions")
            .set("Authorization", &format!("Bearer {key}"))
            .send_json(payload)
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[llm] groq model={model} request failed: {e}");
                continue;
            }
        };
        let v: Value = match resp.into_json() {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[llm] groq model={model} bad json: {e}");
                continue;
            }
        };
        let content = v
            .pointer("/choices/0/message/content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        eprintln!(
            "[llm] groq model={model} raw={}",
            &content[..content.len().min(200)]
        );
        return Some(content);
    }
    None
}

/// Call Groq's OpenAI-compatible chat completions and parse the step array.
/// Same prompt + parsing as Ollama; ~1s vs ~10-20s for local llama3.2:1b.
/// Model: GROQ_LLM_MODEL (default llama-3.3-70b-versatile).
fn ask_groq(user: &str, raw: &str) -> Vec<Op> {
    let Some(content) = groq_content(PLANNER_PROMPT, user) else {
        return vec![];
    };
    let steps = extract_json_array(&content);
    eprintln!("[llm] {} steps", steps.len());
    steps.iter().filter_map(|s| step_to_op(s, raw)).collect()
}

fn ask_llm(user: &str, raw: &str) -> Vec<Op> {
    // Cloud planner first when GROQ_API_KEY is set (JARVIS_LLM_CLOUD=0
    // forces local Ollama); Ollama remains the offline fallback.
    if env::var("JARVIS_LLM_CLOUD")
        .map(|v| v != "0")
        .unwrap_or(true)
        && env::var("GROQ_API_KEY")
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false)
    {
        let ops = ask_groq(user, raw);
        if !ops.is_empty() {
            return ops;
        }
        eprintln!("[llm] groq produced nothing — trying ollama");
    }
    ask_ollama(user, raw)
}

/// Public single-shot planner (used by tools/tests).
pub fn plan_ollama(text: &str) -> Vec<Op> {
    ask_ollama(&user_message(text), text)
}

/// Planner with strict output validation: reject unknown operations/missing
/// parameters and retry once with a correction prompt before giving up.
pub fn plan_llm_checked(text: &str) -> Vec<Op> {
    let ops = ask_llm(&user_message(text), text);
    if ops.is_empty() {
        return ops;
    }
    match validate_ops(&ops) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[plan] llm plan rejected: {e}");
            let corrected = ask_llm(&correction_message(text, &e), text);
            match validate_ops(&corrected) {
                Ok(v) => {
                    eprintln!("[plan] llm retry accepted ({} ops)", v.len());
                    v
                }
                Err(e2) => {
                    eprintln!("[plan] llm retry rejected: {e2}");
                    Vec::new()
                }
            }
        }
    }
}

/// Planner with strict output validation: reject unknown operations/missing
/// parameters and retry once with a correction prompt before giving up.
pub fn plan_ollama_checked(text: &str) -> Vec<Op> {
    let ops = plan_ollama(text);
    if ops.is_empty() {
        return ops;
    }
    match validate_ops(&ops) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[plan] llm plan rejected: {e}");
            let corrected = ask_ollama(&correction_message(text, &e), text);
            match validate_ops(&corrected) {
                Ok(v) => {
                    eprintln!("[plan] llm retry accepted ({} ops)", v.len());
                    v
                }
                Err(e2) => {
                    eprintln!("[plan] llm retry rejected: {e2}");
                    Vec::new()
                }
            }
        }
    }
}

// ── agent loop (multi-step autonomy) ──────────────────────────────────────

/// One turn of the agent loop: either the next batch of ops to execute,
/// or a signal that the goal is done / the planner failed.
pub enum AgentReply {
    Ops(Vec<Op>),
    Done(String),
    Failed,
}

const AGENT_PROMPT: &str = r#"You are the planning core of JARVIS, a Windows voice assistant that can control the whole PC: windows, keyboard/mouse, media, files, browser (via CDP DOM ops and web_task), desktop apps (via agent-desktop), and web research (via agent-reach). A high-level goal was given; you see the steps already taken and their results. Decide the NEXT actions.

Reply with ONLY one JSON object inside a ```json block — no prose:
- To act: {"ops":[<step>, ...]} — 1 to 3 steps, each in planner format: {"intent":"pc_action","app":"pc","target":"","data":{"operation":"<op>", ...fields}} or {"intent":"open_app","app":"<name or url>","data":{}} or {"intent":"browser_action","app":"browser","data":{"action":"search","query":"...","site":"..."}}.
- To finish: {"done":true,"say":"<one short sentence to speak>"} — when the goal is complete, impossible with available ops, or blocked on something only the user can provide.

Rules: check results before repeating an action — if a step FAILED, adapt (different app/site/op) or finish; never retry the identical failing step. Prefer deterministic ops (launch_app, web_task "search for X on SITE", type, press, hotkey) over exploratory ones. Keep batches small so results can be checked between them. Do NOT emit "agent_task" or "shell" inside ops. Available operations: "#;

/// One agent-loop turn. Tries Groq first, then local Ollama.
pub fn agent_next(goal: &str, history: &str) -> AgentReply {
    let hist = if history.trim().is_empty() {
        "(nothing yet)".to_string()
    } else {
        history.to_string()
    };
    let ctx = crate::context::prompt_line();
    let ctx_line = if ctx.is_empty() {
        String::new()
    } else {
        format!("CURRENT SCREEN CONTEXT: {ctx}\n")
    };
    let user =
        format!("GOAL: {goal}\n{ctx_line}\nSTEPS SO FAR:\n{hist}\n\nDecide the next actions.");
    let system = format!("{AGENT_PROMPT}{VALID_OPS_SUMMARY}");
    let content = match env::var("JARVIS_LLM_CLOUD")
        .map(|v| v != "0")
        .unwrap_or(true)
        && env::var("GROQ_API_KEY")
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false)
    {
        true => groq_content(&system, &user).or_else(|| ollama_content(&system, &user, true)),
        false => ollama_content(&system, &user, true),
    };
    let Some(content) = content else {
        eprintln!("[agent] planner unavailable");
        return AgentReply::Failed;
    };

    // Preferred shape: {"ops":[...]} or {"done":true,...}
    if let Some(v) = extract_json_objects(&content).into_iter().next() {
        if v.get("done").and_then(|d| d.as_bool()).unwrap_or(false) {
            let say = v
                .get("say")
                .and_then(|s| s.as_str())
                .unwrap_or("Done.")
                .to_string();
            return AgentReply::Done(say);
        }
        if let Some(arr) = v.get("ops").and_then(|o| o.as_array()) {
            let ops: Vec<Op> = arr.iter().filter_map(|s| step_to_op(s, goal)).collect();
            if !ops.is_empty() {
                return match validate_ops(&ops) {
                    Ok(v) => AgentReply::Ops(v),
                    Err(e) => {
                        eprintln!("[agent] ops rejected: {e}");
                        AgentReply::Failed
                    }
                };
            }
        }
    }

    // Fallback: bare step array (same format as the one-shot planner).
    let steps = extract_json_array(&content);
    if !steps.is_empty() {
        let ops: Vec<Op> = steps.iter().filter_map(|s| step_to_op(s, goal)).collect();
        if !ops.is_empty() {
            if let Ok(v) = validate_ops(&ops) {
                return AgentReply::Ops(v);
            }
        }
    }
    eprintln!(
        "[agent] unparseable reply: {}",
        &content[..content.len().min(160)]
    );
    AgentReply::Failed
}

/// Conversational reply for chat ops that carry no canned text (greetings,
/// jokes, questions routed through the intent tier). Groq first, local
/// Ollama fallback; plain text, no planner JSON.
pub fn chat_reply(prompt: &str) -> Option<String> {
    const SYSTEM: &str = "You are Jarvis, a concise voice assistant on the user's \
        PC. Answer in one or two short spoken sentences. No markdown, no lists, \
        no preamble.";
    let p = prompt.trim();
    if p.is_empty() {
        return None;
    }
    groq_content(SYSTEM, p)
        .or_else(|| ollama_content(SYSTEM, p, false))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn correction_message(text: &str, error: &str) -> String {
    format!(
        "Command: {text}\nYour previous plan was rejected: {error}\nReturn a corrected JSON array using ONLY these operations: {VALID_OPS_SUMMARY}\nNotes: \"open_app\" is an intent, not an operation; use \"launch_app\" with \"app\" or \"url\". \"type\" needs a non-empty \"text\". Destructive ops (delete/kill/rename_file) need \"safety_level\":\"confirm\". Never invent operations."
    )
}

// ── smart fallback (no AI needed) ─────────────────────────────────────────

/// Phrases that request multi-step autonomy → a single `agent_task` op
/// carrying the whole utterance as the goal. Checked before composition so
/// "agent X and Y" stays one goal for the agent loop to decompose.
pub fn agent_task_op(text: &str) -> Option<Op> {
    const AGENT_PREFIXES: &[&str] = &[
        "agent ",
        "autonomous ",
        "autonomously ",
        "handle ",
        "take care of ",
        "figure out ",
        "sort out ",
        "deal with ",
    ];
    let t = text.trim().to_lowercase();
    if !AGENT_PREFIXES.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    let raw = text.trim().to_string();
    let mut d = OpData::new();
    d.insert("operation".into(), "agent_task".into());
    d.insert("goal".into(), raw.clone().into());
    d.insert("safety_level".into(), "safe".into());
    let mut o = Op::new("pc_action", "pc", "", d);
    o.confidence = 0.9;
    o.raw = raw;
    Some(o)
}

pub fn smart_fallback(text: &str) -> Vec<Op> {
    let t = text.trim().to_lowercase();
    let raw = text.trim().to_string();

    // Multi-step autonomy phrases route to the agent loop.
    if let Some(o) = agent_task_op(text) {
        return vec![o];
    }

    let launch = |app: &str, url: Option<&str>, conf: f64| -> Op {
        let mut d = OpData::new();
        d.insert("operation".into(), "launch_app".into());
        d.insert("safety_level".into(), "safe".into());
        if let Some(u) = url {
            d.insert("url".into(), u.into());
        }
        if !app.is_empty() {
            d.insert("app".into(), app.into());
        }
        let mut o = Op::new("pc_action", "pc", app, d);
        o.confidence = conf;
        o.raw = raw.clone();
        o
    };

    // "Open X" catch-all
    if let Some(c) = crate::plan::caps_pub(
        r"(?i)^(?:open|launch|start|go to|visit|navigate to)\s+(.+)$",
        &t,
    ) {
        if c.len() >= 2 {
            let target = c[1].trim().to_string();
            if target.contains('.') && !target.contains(' ') {
                let url = if target.starts_with("http") {
                    target.clone()
                } else {
                    format!("https://{target}")
                };
                return vec![launch("", Some(&url), 0.90)];
            }
            return vec![launch(&target, None, 0.85)];
        }
    }

    // "Open X folder/file"
    if let Some(c) = crate::plan::caps_pub(
        r"(?i)^(?:open|launch|show|find|search(?: for)?|go to)\s+(.+?)\s+(?:file|folder|document|dir|directory)$",
        &t,
    ) {
        if c.len() >= 2 {
            let target = c[1].trim().to_lowercase();
            let shell_map = [
                ("documents", "shell:Personal"),
                ("downloads", "shell:Downloads"),
                ("pictures", "shell:My Pictures"),
                ("music", "shell:My Music"),
                ("videos", "shell:My Video"),
                ("desktop", "shell:Desktop"),
            ];
            let path = shell_map
                .iter()
                .find(|(k, _)| *k == target)
                .map(|(_, v)| *v)
                .unwrap_or(&target);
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
    if let Some(c) = crate::plan::caps_pub(
        r"(?i)^(?:search|google|look up|find|search for|google for)\s+(.+)$",
        &t,
    ) {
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
    if let Some(c) = crate::plan::caps_pub(
        r"(?i)^(?:click|press|tap|select|hit)\s+(?:the\s+|on\s+)?(.+)$",
        &t,
    ) {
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
            let url = if target.starts_with("http") {
                target.clone()
            } else {
                format!("https://{target}")
            };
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
    d.insert(
        "text".into(),
        format!("I don't recognize '{raw}'. Teach me!").into(),
    );
    d.insert("safety_level".into(), "safe".into());
    let mut o = Op::new("pc_action", "pc", "", d);
    o.confidence = 0.0;
    o.raw = raw;
    vec![o]
}
