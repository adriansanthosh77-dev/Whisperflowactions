//! Fast-plan layer — deterministic regex command parsing.
//! Ports the high-coverage single-step paths from core/planner.py::_fast_plan.
//! Multi-step/LLM planning is intentionally out of scope for the Rust v1.

use crate::op::{Op, OpData};
use fancy_regex::Regex;
use std::sync::OnceLock;

fn re(pat: &str) -> Regex {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut m = cache.lock().unwrap();
    if let Some(r) = m.get(pat) { return r.clone(); }
    let r = Regex::new(pat).expect("bad regex");
    m.insert(pat.to_string(), r.clone());
    r
}

pub fn caps_pub(pat: &str, t: &str) -> Option<Vec<String>> {
    caps(&re(pat), t)
}

fn caps(rx: &Regex, t: &str) -> Option<Vec<String>> {
    rx.captures(t).ok().flatten().map(|c| {
        (0..c.len()).map(|i| c.get(i).map(|m| m.as_str().to_string()).unwrap_or_default()).collect()
    })
}

fn clean_app(v: &str) -> String {
    let v = v.trim().to_lowercase();
    let v = v.strip_prefix("the ").or_else(|| v.strip_prefix("app ")).or_else(|| v.strip_prefix("website ")).unwrap_or(&v);
    v.trim_matches(|c| c == ' ' || c == '.').to_string()
}

fn op(operation: &str, target: &str, data: OpData, confidence: f64, raw: &str) -> Op {
    let mut d = data;
    d.entry("safety_level".to_string()).or_insert_with(|| "safe".into());
    Op { raw: raw.to_string(), intent_type: "pc_action".into(), app: "pc".into(),
         target: target.to_string(), data: d, confidence }
}

fn web_task(raw: &str, goal: String, extra: OpData) -> Op {
    let mut d = extra;
    d.insert("operation".into(), "web_task".into());
    d.insert("goal".into(), goal.into());
    d.insert("safety_level".into(), "safe".into());
    Op { raw: raw.to_string(), intent_type: "browser_action".into(), app: "browser".into(),
         target: String::new(), data: d, confidence: 0.95 }
}

/// App aliases → executable/shell target for native launch.
fn app_target(app: &str) -> String {
    let a = app.trim().to_lowercase();
    let map: &[(&str, &str)] = &[
        ("calculator", "calc.exe"), ("calc", "calc.exe"), ("notepad", "notepad.exe"),
        ("paint", "mspaint.exe"), ("cmd", "cmd.exe"), ("terminal", "wt.exe"),
        ("windows terminal", "wt.exe"), ("powershell", "powershell.exe"),
        ("chrome", "chrome.exe"), ("edge", "msedge.exe"), ("brave", "brave.exe"),
        ("brave browser", "brave.exe"), ("vscode", "code"), ("vs code", "code"),
        ("visual studio code", "code"), ("explorer", "explorer.exe"),
        ("discord", "discord.exe"), ("spotify", "spotify.exe"), ("slack", "slack.exe"),
        ("whatsapp", "WhatsApp.exe"), ("telegram", "Telegram.exe"),
        ("teams", "ms-teams:"), ("zoom", "zoom.exe"), ("word", "winword.exe"),
        ("excel", "excel.exe"), ("powerpoint", "powerpnt.exe"), ("outlook", "outlook.exe"),
        ("obs", "obs64.exe"), ("steam", "steam.exe"), ("firefox", "firefox.exe"),
        ("settings", "ms-settings:"), ("task manager", "taskmgr.exe"),
    ];
    for (k, v) in map { if a == *k { return v.to_string(); } }
    a
}

const COMMON_APPS: &[&str] = &[
    "notepad", "calculator", "paint", "cmd", "terminal", "powershell", "code", "vscode",
    "discord", "spotify", "chrome", "edge", "brave", "word", "excel", "powerpoint",
    "outlook", "teams", "zoom", "obs", "steam", "firefox", "settings", "task manager",
];

/// The full deterministic fast-plan. Returns empty vec when the command needs
/// the (unported) LLM planner.
/// Normalize a transcript for matching: lowercase, strip trailing
/// punctuation, and peel leading filler ("can you", "please", wake words…).
pub(crate) fn normalize(raw: &str) -> String {
    let mut t = raw.trim().to_lowercase();
    while t.ends_with(|c: char| matches!(c, '?' | '!' | '.' | ',' | ';' | ':' | '"' | '\'')) {
        t.pop();
    }
    let mut t = t.trim().to_string();
    const FILLERS: &[&str] = &[
        "can you ", "could you ", "would you ", "will you ", "wont you ",
        "please ", "hey ", "okay ", "ok ", "hi ", "hello ",
        "jarvis ", "javis ", "javes ", "jilis ", "jarviz ", "jervis ", "service ",
        "i want you to ", "i need you to ", "i'd like you to ",
        "tell me ", "go ahead and ", "just ", "now ",
    ];
    loop {
        let mut hit = false;
        for f in FILLERS {
            if let Some(rest) = t.strip_prefix(f) {
                t = rest.trim_start().to_string();
                hit = true;
                break;
            }
        }
        if !hit { break; }
    }
    t
}

pub fn fast_plan(raw: &str) -> Vec<Op> {
    let t = normalize(raw);
    if t.is_empty() { return vec![]; }

    // ── dictate into field (checked early — contains "type") ──
    if let Some(c) = caps(&re(r"(?i)^dictate\s+(?:in|into|to)\s+(.+?)(?:\s+(?:and\s+)?say\s+)(.+)$"), &t) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_type".into());
            d.insert("target".into(), c[1].clone().into());
            d.insert("text".into(), c[2].clone().into());
            return vec![op("web_type", "", d, 0.96, raw)];
        }
    }
    if let Some(c) = caps(&re(r"(?i)^type\s+(.+?)\s+(?:in|into|to)\s+(.+)$"), &t) {
        if c.len() >= 3 {
            // "type hello in notepad" → type into app via desktop
            let mut d = OpData::new();
            d.insert("operation".into(), "desktop_type".into());
            d.insert("app".into(), c[2].clone().into());
            d.insert("field".into(), c[2].clone().into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("desktop_type", "", d, 0.94, raw)];
        }
    }

    // ── site search: "go to youtube and search for X", "youtube search X" ──
    const SITES: &str = "youtube|google|github|reddit|amazon|twitter|x|spotify|netflix|maps|news|translate|drive|calendar|docs|gmail";
    let site_pats: &[(&str, bool)] = &[
        // (pattern, site_is_group1)
        (r"(?i)^(?:go to|open|visit)\s+(?:the\s+)?(SITE)\s+and\s+search\s+(?:for\s+)?(.+)$", true),
        (r"(?i)^(SITE)\s+search\s+(?:for\s+)?(.+)$", true),
        (r"(?i)^search\s+(?:for\s+)?(.+?)\s+on\s+(SITE)$", false),
    ];
    for (pat_t, site_first) in site_pats {
        let pat = pat_t.replace("SITE", SITES);
        if let Some(c) = caps(&re(&pat), &t) {
            if c.len() >= 3 {
                let (site, q) = if *site_first { (c[1].clone(), c[2].clone()) } else { (c[2].clone(), c[1].clone()) };
                let mut d = OpData::new();
                d.insert("operation".into(), "web_task".into());
                d.insert("goal".into(), format!("search for {q} on {site}").into());
                d.insert("safety_level".into(), "safe".into());
                return vec![op("web_task", "", d, 0.95, raw)];
            }
        }
    }

    // ── switch to app/window ──
    for pat in [r"(?i)^switch\s+(?:to\s+)?(?:the\s+)?(.+?)(?:\s+(?:window|app|tab))?$",
                r"(?i)^go\s+to\s+(.+?)(?:\s+(?:window|app|tab))?$"] {
        if let Some(c) = caps(&re(pat), &t) {
            if c.len() >= 2 {
                let app = clean_app(&c[1]);
                if app.contains('.') && !app.ends_with(' ') {
                    let mut d = OpData::new(); d.insert("app".into(), app.clone().into()); d.insert("url".into(), format!("https://{app}").into());
                    return vec![op("launch_app", &app, d, 0.96, raw)];
                }
                let mut d = OpData::new();
                d.insert("operation".into(), "switch_window".into());
                d.insert("target".into(), app.clone().into());
                return vec![op("switch_window", &app, d, 0.96, raw)];
            }
        }
    }

    // ── reach / hex ──
    let reach_map: &[(&str, &str, usize)] = &[
        (r"(?i)^(?:reach\s+)?status$", "reach_status", 0),
        (r"(?i)^(?:agent-?reach\s+)?transcribe\s+(.+)$", "reach_transcribe", 1),
        (r"(?i)^(?:video|yt)\s+info\s+(.+)$", "reach_video_info", 1),
        (r"(?i)^(?:get\s+)?subtitles?\s+(?:for\s+|of\s+)?(.+)$", "reach_subtitles", 1),
        (r"(?i)^read\s+(?:this\s+)?(?:url|link)\s+(.+)$", "reach_read_url", 1),
        (r"(?i)^bili\s+search\s+(.+)$", "reach_bili_search", 1),
        (r"(?i)^hex\s+status$", "hex_status", 0),
        (r"(?i)^hex\s+dictation\s+(start|stop|toggle|cancel)(?:\s+(raw|as[- ]?text))?$", "hex_dictation", 1),
        (r"(?i)^search\s+my\s+meetings\s+(?:for\s+)?(.+)$", "hex_meetings", 1),
        (r"(?i)^(?:list|show)\s+my\s+meetings$", "hex_meetings", 0),
        (r"(?i)^what\s+did\s+I\s+record\s+in\s+meetings\s+(?:about|for)\s+(.+)$", "hex_meetings", 1),
    ];
    for (pat, operation, group) in reach_map {
        if let Some(c) = caps(&re(pat), &t) {
            let mut d = OpData::new();
            d.insert("operation".into(), (*operation).into());
            d.insert("safety_level".into(), "safe".into());
            if *group > 0 && c.len() > *group {
                let val = &c[*group];
                let key = match *operation {
                    "reach_transcribe" => "source",
                    "reach_video_info" | "reach_subtitles" | "reach_read_url" | "reach_bili_search" => "query",
                    "hex_meetings" => "query",
                    _ => "",
                };
                if !key.is_empty() {
                    d.insert(key.into(), val.clone().into());
                }
            }
            if *operation == "hex_dictation" {
                d.insert("action".into(), c.get(1).cloned().unwrap_or_else(|| "toggle".into()).into());
                let raw_flag = c.get(2).map(|s| s.contains("raw")).unwrap_or(false);
                d.insert("raw".into(), raw_flag.to_string().into());
            }
            return vec![op(operation, "", d, 0.95, raw)];
        }
    }


    // ── ordinal click ──
    if let Some(c) = caps(&re(r"(?i)^click\s+(?:the\s+)?(first|second|third|fourth|fifth|\d+(?:st|nd|rd|th))\s+(.+)$"), &t) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), format!("click the {} {}", c[1], c[2]).into());
            d.insert("action".into(), "click".into());
            d.insert("ordinal".into(), c[1].clone().into());
            d.insert("target".into(), c[2].clone().into());
            return vec![op("web_task", "", d, 0.96, raw)];
        }
    }


    // ── web element ops (click/type/fill X on page) ──
    let web_pats: &[(&str, &str, &str)] = &[
        (r"(?i)^click\s+(?:on\s+)?(?:the\s+)?(.+?)(?:\s+(?:button|link|tab|icon|item|element))?$", "web_click", "target"),
        (r"(?i)^press\s+(?:the\s+)?(.+?)(?:\s+(?:key|button))?$", "web_click", "target"),
        (r#"(?i)^type\s+[\"']?(.+?)[\"']?\s+(?:in|into|to)\s+(?:the\s+)?(.+?)(?:\s+(?:field|box|input))?$"#, "web_type", "text"),
        (r#"(?i)^fill\s+(?:in\s+)?(?:the\s+)?(.+?)\s+(?:with|as)\s+[\"']?(.+?)[\"']?$"#, "web_fill", "value"),
        (r#"(?i)^search\s+(?:the\s+)?(?:web|online|internet)\s+(?:for\s+)?[\"']?(.+?)[\"']?$"#, "web_task", ""),
        (r#"(?i)^search\s+(?:for\s+)?[\"']?(.+?)[\"']?$"#, "web_task", ""),
        (r"(?i)^scroll\s+(down|up|to\s+top|to\s+bottom)$", "web_scroll", "direction"),
        (r"(?i)^go\s+back$", "web_back", ""),
        (r"(?i)^go\s+forward$", "web_forward", ""),
        (r"(?i)^reload(?:\s+the\s+page)?$", "web_reload", ""),
        (r"(?i)^read\s+(?:the\s+)?(?:page|this|it)$", "web_read", ""),
        (r"(?i)^what(?:'s| is)\s+on\s+(?:the\s+)?(?:page|screen)$", "web_read", ""),
        (r"(?i)^evaluate\s+(.+)$", "web_eval", "js"),
        (r"(?i)^press\s+(enter|escape|tab|backspace|delete|up|down|left|right|space|f\d+)$", "web_keys", "key"),
    ];
    for (pat, operation, slot) in web_pats {
        if let Some(c) = caps(&re(pat), &t) {
            let mut d = OpData::new();
            d.insert("operation".into(), (*operation).into());
            d.insert("safety_level".into(), "safe".into());
            match *operation {
                "web_click" | "web_type" | "web_fill" => {
                    // first group = element/field, last = value for type/fill
                    let n = c.len();
                    if n >= 3 && *operation != "web_click" {
                        d.insert("target".into(), c[n - 2].clone().into());
                        d.insert("text".into(), c[n - 1].clone().into());
                        if *operation == "web_fill" { d.insert("value".into(), c[n - 1].clone().into()); }
                    } else if n >= 2 {
                        d.insert("target".into(), c[n - 1].clone().into());
                    }
                    return vec![op(operation, "", d, 0.93, raw)];
                }
                "web_scroll" => {
                    d.insert("direction".into(), c[1].clone().into());
                    return vec![op(operation, "", d, 0.95, raw)];
                }
                "web_keys" => {
                    d.insert("key".into(), c[1].clone().into());
                    return vec![op(operation, "", d, 0.95, raw)];
                }
                "web_eval" => {
                    d.insert("js".into(), c[1].clone().into());
                    return vec![op(operation, "", d, 0.90, raw)];
                }
                "web_task" => {
                    let q = c[1].trim_matches(|ch| ch == '"' || ch == '\'').to_string();
                    return vec![web_task(raw, format!("search for {q}"), OpData::new())];
                }
                _ => return vec![op(operation, "", d, 0.95, raw)],
            }
        }
    }

    // ── tab management ──
    if caps(&re(r"(?i)^(?:open|new|create)\s+(?:a\s+|new\s+)?tab$"), &t).is_some() {
        let mut d = OpData::new(); d.insert("operation".into(), "web_tab".into()); d.insert("tab_action".into(), "new".into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }
    if caps(&re(r"(?i)^(?:close|kill)\s+(?:this\s+|the\s+|current\s+)?tab$"), &t).is_some() {
        let mut d = OpData::new(); d.insert("operation".into(), "web_tab".into()); d.insert("tab_action".into(), "close".into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }
    // "close <app>" → focus that app via agent-desktop, then Alt+F4
    // (mirrors Python's close_app_window reflex).
    if let Some(c) = caps(&re(r"(?i)^close\s+(?:the\s+|this\s+)?(?:window\s+of\s+|app\s+)?(.+?)(?:\s+window)?$"), &t) {
        if c.len() >= 2 {
            let name = c[1].trim();
            let skip = ["window", "browser", "this", "the", "tab", "current tab", "app"];
            if !name.is_empty() && !skip.contains(&name.to_lowercase().as_str()) {
                let mut d = OpData::new();
                d.insert("operation".into(), "desktop_press".into());
                d.insert("app".into(), name.into());
                d.insert("key".into(), "alt+f4".into());
                d.insert("safety_level".into(), "confirm".into());
                return vec![op("desktop_press", name, d, 0.9, raw)];
            }
        }
    }
    if let Some(c) = caps(&re(r"(?i)^(?:switch|go)\s+to\s+tab\s+(\d+)$"), &t) {
        let mut d = OpData::new(); d.insert("operation".into(), "web_tab".into()); d.insert("tab_action".into(), "switch".into()); d.insert("tab_id".into(), c[1].clone().into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }

    // ── reminders ──
    if let Some(c) = caps(&re(r"(?i)^remind\s+me\s+(?:in\s+)?(\d+)\s*(second|minute|min|hour|hr)s?\s+to\s+(.+)$"), &t) {
        if c.len() >= 4 {
            let amount: f64 = c[1].parse().unwrap_or(1.0);
            let unit = c[2].to_lowercase();
            let delay = if unit.starts_with("sec") { amount }
                else if unit.starts_with("min") { amount * 60.0 }
                else if unit.starts_with("hr") || unit.starts_with("hour") { amount * 3600.0 }
                else { amount * 60.0 };
            let mut d = OpData::new();
            d.insert("operation".into(), "reminder".into());
            d.insert("text".into(), c[3].clone().into());
            d.insert("delay_seconds".into(), delay.into());
            return vec![op("reminder", "", d, 0.98, raw)];
        }
    }

    // ── "open X and search Y" → browser task ──
    if let Some(c) = caps(&re(r"(?i)^open\s+(.+?)\s+and\s+search\s+(?:for\s+)?(.+)$"), &t) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert("goal".into(), format!("search for {} on {}", c[2].trim_matches(|ch| ch=='.'), c[1]).into());
            d.insert("action".into(), "search".into());
            d.insert("query".into(), c[2].clone().into());
            d.insert("app".into(), c[1].clone().into());
            return vec![op("web_task", "", d, 0.95, raw)];
        }
    }

    // ── find on page / find my file / memory search ──
    if let Some(c) = caps(&re(r#"(?i)^find\s+[\"']?(.+?)[\"']?\s+(?:on|in)\s+(?:this|the)\s+page$"#), &t) {
        let mut d = OpData::new();
        d.insert("operation".into(), "find_on_page".into());
        d.insert("text".into(), c[1].clone().into());
        return vec![op("find_on_page", &c[1], d, 0.95, raw)];
    }
    if let Some(c) = caps(&re(r"(?i)^find\s+my\s+(.+)$"), &t) {
        if c.len() >= 2 && c[1].len() > 2 {
            let mut d = OpData::new();
            d.insert("operation".into(), "find_file".into());
            d.insert("query".into(), c[1].clone().into());
            return vec![op("find_file", &c[1], d, 0.92, raw)];
        }
    }

    // ── "open/find X file|folder|document" → open_file or find_file ──
    // Mirrors planner.py's file_type_suffix / file_type_prefix.
    for pat in [
        r"(?i)^(?:open|launch|show|find|search(?:\s+for)?|go\s+to)\s+(.+?)\s+(?:file|folder|document|dir|directory)$",
        r"(?i)^(?:open|launch|show|find|search(?:\s+for)?|go\s+to)\s+(?:file|folder|document|dir|directory)\s+(.+)$",
    ] {
        if let Some(c) = caps(&re(pat), &t) {
            if c.len() >= 2 {
                let target = c[1].trim_matches(|ch| ch == '.' || ch == ' ').to_string();
                let verb = t.split_whitespace().next().unwrap_or("").to_lowercase();
                let operation = if matches!(verb.as_str(), "open" | "launch" | "show") {
                    "open_file"
                } else {
                    "find_file"
                };
                let mut d = OpData::new();
                d.insert("operation".into(), operation.into());
                d.insert("path".into(), target.clone().into());
                d.insert("query".into(), target.clone().into());
                d.insert("safety_level".into(), "safe".into());
                return vec![op(operation, &target, d, 0.98, raw)];
            }
        }
    }
    let memory_triggers = ["search my memory", "search memory", "recall", "what do you know about me",
        "what do you remember", "what do you remember about me", "what have i done", "what did i do",
        "what did i do yesterday", "what did i do last week", "remember that", "what do you know"];
    if memory_triggers.contains(&t.as_str()) {
        let scope = if t.contains("yesterday") { "yesterday" } else if t.contains("last week") { "last_week" } else { "all" };
        let mut d = OpData::new();
        d.insert("operation".into(), "search_memory".into());
        d.insert("scope".into(), scope.into());
        return vec![op("search_memory", "", d, 0.96, raw)];
    }

    // ── plain web search ──
    if let Some(c) = caps(&re(r#"(?i)^(?:search|look\s+up|google|find)\s+(?:for\s+)?[\"']?(.+?)[\"']?(?:\s+(?:on|in)\s+(youtube|github|reddit|amazon|google))?$"#), &t) {
        if c.len() >= 2 {
            let q = c[1].trim_matches(|ch| ch == '"' || ch == '\'').to_string();
            let site = c.get(2).cloned().unwrap_or_default();
            let goal = if site.is_empty() { format!("search for {q} on google") } else { format!("search for {q} on {site}") };
            return vec![web_task(raw, goal, OpData::new())];
        }
    }

    // ── multi-step conjunction → needs LLM planner ──
    if [" and ", " then ", " after that "].iter().any(|c| t.contains(c)) {
        return vec![];
    }

    // ── chat reflexes ──
    let chat_map: &[(&str, &str)] = &[
        (r"(?i)^(?:good\s+)?morning(?:\s+jarvis)?$", "wake_routine"),
        (r"(?i)^(?:hello|hi|hey|yo|sup)(?:\s+jarvis)?$", "greeting"),
        (r"(?i)^(?:who\s+are\s+you|what\s+are\s+you|introduce\s+yourself)$", "identity"),
        (r"(?i)^(?:status|system\s+status|how\s+are\s+you\s+doing)$", "status"),
        (r"(?i)^what\s+(?:is\s+)?your\s+voice$", "voice_description"),
        (r"(?i)^(?:thank\s+you|thanks|thx|appreciated)$", "gratitude"),
    ];
    for (pat, topic) in chat_map {
        if caps(&re(pat), &t).is_some() {
            let mut d = OpData::new();
            d.insert("operation".into(), "chat".into());
            d.insert("topic".into(), (*topic).into());
            return vec![op("chat", "", d, 0.99, raw)];
        }
    }
    if let Some(c) = caps(&re(r#"(?i)^(?:jarvis[,\s]+)?(?:draft|write|reply|correct|rewrite)\s+[\"']?(.+?)[\"']?$"#), &t) {
        if c.len() >= 2 {
            let mode = if t.contains("reply") || t.contains("back") { "reply" } else if t.contains("correct") { "correct" } else { "draft" };
            let mut d = OpData::new();
            d.insert("operation".into(), "chat_reflex".into());
            d.insert("mode".into(), mode.into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("chat_reflex", "", d, 0.98, raw)];
        }
    }

    // ── pc_reflexes table (exact matches) ──
    let reflex: &[(&str, &str)] = &[
        ("minimize", "minimize_window"), ("minimize window", "minimize_window"), ("minimise", "minimize_window"),
        ("maximize", "maximize_window"), ("maximize window", "maximize_window"), ("maximise", "maximize_window"),
        ("close window", "close_window"), ("close app", "close_window"), ("exit", "close_window"),
        ("switch window", "switch_window"), ("switch app", "switch_window"), ("alt tab", "switch_window"),
        ("snap left", "snap_left"), ("snap right", "snap_right"), ("snap window left", "snap_left"), ("snap window right", "snap_right"),
        ("show desktop", "open_desktop"), ("hide everything", "open_desktop"), ("desktop", "open_desktop"),
        ("take a screenshot", "screenshot"), ("take screenshot", "screenshot"), ("screenshot", "screenshot"),
        ("increase brightness", "brightness_up"), ("brightness up", "brightness_up"),
        ("decrease brightness", "brightness_down"), ("brightness down", "brightness_down"),
        ("new tab", "new_tab"), ("open new tab", "new_tab"), ("close tab", "close_tab"), ("close current tab", "close_tab"),
        ("reopen tab", "reopen_closed_tab"), ("undo close tab", "reopen_closed_tab"), ("duplicate tab", "duplicate_tab"),
        ("next tab", "next_tab"), ("previous tab", "prev_tab"), ("reload", "reload"), ("refresh", "reload"),
        ("refresh page", "reload"), ("reload page", "reload"), ("hard reload", "hard_reload"),
        ("go back", "browser_back"), ("back", "browser_back"), ("go forward", "browser_forward"), ("forward", "browser_forward"),
        ("address bar", "focus_address_bar"), ("focus address bar", "focus_address_bar"),
        ("zoom in", "zoom_in"), ("zoom out", "zoom_out"), ("reset zoom", "zoom_reset"),
        ("copy url", "copy_current_url"), ("copy link", "copy_current_url"),
        ("inspect", "inspect_element"), ("inspect element", "inspect_element"), ("console", "open_console"), ("dev tools", "open_console"),
        ("history", "show_history"), ("bookmarks", "show_bookmarks"), ("downloads", "show_downloads"),
        ("incognito", "open_incognito"), ("private window", "open_incognito"),
        ("play", "media_play_pause"), ("pause", "media_play_pause"), ("play pause", "media_play_pause"),
        ("next", "media_next"), ("next track", "media_next"), ("next song", "media_next"),
        ("previous", "media_previous"), ("previous track", "media_previous"), ("previous song", "media_previous"),
        ("volume up", "volume_up"), ("volume down", "volume_down"), ("mute", "mute"), ("unmute", "unmute"),
        ("what time is it", "get_current_time"), ("what's the time", "get_current_time"), ("what time", "get_current_time"),
        ("what date is it", "get_current_date"), ("what's the date", "get_current_date"), ("what day is it", "get_current_date"),
        ("who am i", "get_current_user"), ("my username", "get_current_user"), ("my name", "get_current_user"),
        ("what's my ip", "get_ip_address"), ("what is my ip", "get_ip_address"), ("my ip", "get_ip_address"),
        ("system health", "get_system_health"), ("how's my pc", "get_system_health"),
        ("battery status", "get_battery_status"), ("how much battery", "get_battery_status"),
        ("empty recycle bin", "empty_recycle_bin"), ("empty trash", "empty_recycle_bin"),
        ("open downloads", "open_downloads"), ("open documents", "open_documents"), ("open desktop", "open_desktop"),
        ("open pictures", "open_pictures"), ("open videos", "open_videos"), ("open music", "open_music"),
        ("open recent", "open_recent"), ("recent files", "open_recent"),
        ("open settings", "open_settings"), ("settings", "open_settings"),
        ("lock pc", "lock_pc"), ("lock my pc", "lock_pc"), ("lock computer", "lock_pc"),
        ("minimize all", "open_desktop"), ("show all windows", "switch_window"),
        ("copy", "copy"), ("paste", "paste"), ("undo", "undo"), ("redo", "redo"),
        ("select all", "select_all"), ("save", "save_file"), ("save file", "save_file"),
        ("bold", "text_bold"), ("italic", "text_italic"),
        ("go to top", "go_to_top"), ("scroll to top", "go_to_top"), ("top of page", "go_to_top"),
        ("go to bottom", "go_to_bottom"), ("scroll to bottom", "go_to_bottom"),
        ("page down", "page_down"), ("page up", "page_up"), ("scroll down", "scroll_down"), ("scroll up", "scroll_up"),
        ("fullscreen", "fullscreen"), ("full screen", "fullscreen"),
        ("find on page", "find_on_page"), ("search this page", "find_on_page"),
        ("toggle night light", "toggle_night_light"), ("night light", "toggle_night_light"),
        ("focus assist", "toggle_focus_assist"),
        ("open task manager", "open_task_manager"), ("task manager", "open_task_manager"),
        ("close window please", "close_window"),
        ("increase volume", "volume_up"), ("louder", "volume_up"), ("volume up loud", "volume_up"),
        ("decrease volume", "volume_down"), ("quieter", "volume_down"), ("volume down low", "volume_down"),
        ("mute sounds", "volume_mute"), ("turn off sound", "volume_mute"), ("stop sounds", "volume_mute"),
        ("unmute", "volume_mute"),
        ("copy that", "copy"), ("paste that", "paste"), ("save this", "save_file"),
        ("find", "find_on_page"), ("cut", "cut"), ("cut that", "cut"),
        ("home", "go_to_top"), ("end", "go_to_bottom"), ("bottom of page", "go_to_bottom"),
        ("lock screen", "lock_pc"), ("recent documents", "open_recent"),
        ("current user", "get_current_user"), ("who is logged in", "get_current_user"),
        ("ip address", "get_ip_address"), ("screen resolution", "get_screen_resolution"),
        ("check battery", "get_battery_status"), ("battery level", "get_battery_status"),
        ("how is my battery", "get_battery_status"), ("how's my battery", "get_battery_status"),
        ("current time", "get_current_time"), ("the time", "get_current_time"),
        ("how is the pc", "get_system_health"), ("cpu usage", "get_system_health"),
        ("how's the pc", "get_system_health"), ("pc health", "get_system_health"),
    ];

    // Reflexes that carry extra op data (apps, hotkey keys, settings pages).
    let reflex_ex: &[(&str, &str, &[(&str, &str)])] = &[
        ("display settings", "launch_app", &[("app", "ms-settings:display")]),
        ("wifi settings", "launch_app", &[("app", "ms-settings:network-wifi")]),
        ("bluetooth settings", "launch_app", &[("app", "ms-settings:bluetooth")]),
        ("system info", "open_settings", &[("page", "about")]),
        ("control panel", "open_settings", &[]),
        ("device manager", "launch_app", &[("app", "devmgmt.msc")]),
        ("registry editor", "launch_app", &[("app", "regedit")]),
        ("disk cleanup", "launch_app", &[("app", "cleanmgr")]),
        ("resource monitor", "launch_app", &[("app", "resmon")]),
        ("system properties", "launch_app", &[("app", "control"), ("args", "sysdm.cpl")]),
        ("clipboard history", "hotkey", &[("keys", "win,v")]),
        ("show clipboard", "hotkey", &[("keys", "win,v")]),
        ("take a break", "break_timer", &[]),
        ("blue light", "toggle_night_light", &[]),
        ("focus mode", "toggle_focus_assist", &[]),
        ("do not disturb", "toggle_focus_assist", &[]),
        ("magnifier", "launch_app", &[("app", "magnify")]),
        ("narrator", "launch_app", &[("app", "narrator")]),
        ("onscreen keyboard", "launch_app", &[("app", "osk")]),
        ("snipping tool", "launch_app", &[("app", "snippingtool")]),
        ("snipping", "launch_app", &[("app", "snippingtool")]),
        ("sound mixer", "launch_app", &[("app", "sndvol")]),
        ("volume mixer", "launch_app", &[("app", "sndvol")]),
        ("projector", "launch_app", &[("app", "Windows mobility center")]),
        ("second screen", "launch_app", &[("app", "Windows mobility center")]),
        ("connect display", "launch_app", &[("app", "ms-settings:connectabledevices:devicediscovery")]),
        ("underline", "text_underline", &[]),
        ("strikethrough", "text_strikethrough", &[]),
        ("highlight", "text_highlight", &[]),
        ("indent", "indent", &[]),
        ("outdent", "outdent", &[]),
        ("bullet list", "insert_bullet_list", &[]),
        ("numbered list", "insert_numbered_list", &[]),
        ("enter", "press", &[("key", "enter")]),
        ("escape", "press", &[("key", "escape")]),
        ("tab", "press", &[("key", "tab")]),
    ];
    for (phrase, operation, extras) in reflex_ex {
        if t == *phrase {
            let mut d = OpData::new();
            d.insert("operation".into(), (*operation).into());
            for (k, v) in *extras {
                if *k == "keys" {
                    d.insert("keys".into(), serde_json::json!(v.split(',').collect::<Vec<_>>()));
                } else {
                    d.insert((*k).into(), (*v).into());
                }
            }
            return vec![op(operation, "", d, 0.97, raw)];
        }
    }

    // speed-dial URLs
    let speed_dial: &[(&str, &str)] = &[
        ("open youtube", "https://youtube.com"), ("open google", "https://google.com"),
        ("open amazon", "https://amazon.com"), ("open netflix", "https://netflix.com"),
        ("open facebook", "https://facebook.com"), ("open instagram", "https://instagram.com"),
        ("open reddit", "https://reddit.com"), ("open twitter", "https://twitter.com"),
        ("open x", "https://twitter.com"), ("open github", "https://github.com"),
        ("open chatgpt", "https://chat.openai.com"), ("open linkedin", "https://linkedin.com"),
        ("open wikipedia", "https://wikipedia.org"), ("open maps", "https://maps.google.com"),
        ("open gmail", "https://gmail.com"), ("open outlook", "https://outlook.com"),
        ("open discord web", "https://discord.com/app"), ("open spotify web", "https://open.spotify.com"),
        ("open twitch", "https://twitch.tv"), ("open stackoverflow", "https://stackoverflow.com"),
        ("open medium", "https://medium.com"), ("open quora", "https://quora.com"),
        ("open pinterest", "https://pinterest.com"), ("open ebay", "https://ebay.com"),
        ("open walmart", "https://walmart.com"), ("open apple", "https://apple.com"),
        ("open microsoft", "https://microsoft.com"), ("open yahoo", "https://yahoo.com"),
        ("open bing", "https://bing.com"), ("open duckduckgo", "https://duckduckgo.com"),
        ("open drive", "https://drive.google.com"), ("open google drive", "https://drive.google.com"),
        ("open meet", "https://meet.google.com"), ("open google meet", "https://meet.google.com"),
        ("open photos web", "https://photos.google.com"), ("open deepseek", "https://chat.deepseek.com"),
        ("open canva", "https://canva.com"), ("open grok", "https://x.com/i/grok"),
        ("open suno", "https://suno.com"), ("open notebook lm", "https://notebooklm.google.com"),
        ("open notebooklm", "https://notebooklm.google.com"), ("open eleven labs", "https://elevenlabs.io"),
        ("open hugging face", "https://huggingface.co"), ("open grammarly", "https://grammarly.com"),
        ("open replit", "https://replit.com"), ("open cursor", "https://cursor.sh"),
        ("open google maps", "https://maps.google.com"), ("open google news", "https://news.google.com"),
        ("open google translate", "https://translate.google.com"), ("open google calendar", "https://calendar.google.com"),
        ("open google docs", "https://docs.google.com"), ("open google sheets", "https://sheets.google.com"),
        ("open google slides", "https://slides.google.com"), ("open yahoo mail", "https://mail.yahoo.com"),
        ("open proton mail", "https://mail.proton.me"),
    ];
    for (phrase, url) in speed_dial {
        if t == *phrase {
            let mut d = OpData::new();
            d.insert("url".into(), (*url).into());
            return vec![op("launch_app", "", d, 0.98, raw)];
        }
    }
    for (phrase, operation) in reflex {
        if t == *phrase {
            let mut d = OpData::new();
            d.insert("operation".into(), (*operation).into());
            return vec![op(operation, "", d, 0.97, raw)];
        }
    }

    // ── generic fallbacks ──
    // bare app name: "notepad", "chrome", "task manager"
    if COMMON_APPS.contains(&t.as_str()) || app_target(&t) != t {
        let mut d = OpData::new();
        d.insert("operation".into(), "launch_app".into());
        d.insert("app".into(), app_target(&t).into());
        return vec![op("launch_app", &t, d, 0.94, raw)];
    }
    // open/launch <app>
    if let Some(c) = caps(&re(r"(?i)^(?:open|launch|start|run)\s+(?:the\s+|my\s+)?(.+?)(?:\s+(?:app|application|program))?$"), &t) {
        if c.len() >= 2 {
            let app = clean_app(&c[1]);
            if app.contains('.') && !app.ends_with(' ') && (app.contains("http") || app.contains("www") || app.split('.').count() >= 2 && !COMMON_APPS.contains(&app.as_str())) {
                let url = if app.starts_with("http") { app.clone() } else { format!("https://{app}") };
                let mut d = OpData::new(); d.insert("url".into(), url.into());
                return vec![op("launch_app", &app, d, 0.96, raw)];
            }
            if COMMON_APPS.contains(&app.as_str()) || app_target(&app) != app {
                let mut d = OpData::new();
                d.insert("operation".into(), "launch_app".into());
                d.insert("app".into(), app_target(&app).into());
                return vec![op("launch_app", &app, d, 0.96, raw)];
            }
            // unknown → google search like Python
            return vec![web_task(raw, format!("search for {app} on google"), OpData::new())];
        }
    }
    // "what time/date" covered by reflex; generic "open X folder/file"
    if let Some(c) = caps(&re(r"(?i)^(?:open|show|launch)\s+(.+?)\s+(folder|directory)$"), &t) {
        if c.len() >= 3 {
            let path = format!("shell:mydocuments\\{}", c[1]);
            let mut d = OpData::new();
            d.insert("path".into(), path.into());
            return vec![op("open_file", &c[1], d, 0.9, raw)];
        }
    }
    // desktop app control
    if let Some(c) = caps(&re(r"(?i)^desktop\s+(.+)$"), &t) {
        let mut d = OpData::new();
        d.insert("operation".into(), "desktop_status".into());
        return vec![op("desktop_status", "", d, 0.9, raw)];
    }
    // "in <app>, click/type X" desktop phrasing
    if let Some(c) = caps(&re(r"(?i)^in\s+(.+?),\s*(?:click|press|tap)\s+(.+)$"), &t) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "desktop_click".into());
            d.insert("app".into(), c[1].clone().into());
            d.insert("target".into(), c[2].clone().into());
            return vec![op("desktop_click", "", d, 0.92, raw)];
        }
    }
    if let Some(c) = caps(&re(r#"(?i)^in\s+(.+?),\s*type\s+[\"']?(.+?)[\"']?$"#), &t) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "desktop_type".into());
            d.insert("app".into(), c[1].clone().into());
            d.insert("text".into(), c[2].clone().into());
            return vec![op("desktop_type", "", d, 0.92, raw)];
        }
    }
    // ── rename (Explorer selection) + guarded verbs ──
    // Mirrors planner.py's rename_dual/rename_single and guarded patterns.
    if let Some(c) = caps(&re(r"(?i)^(?:rename|name)\s+(.+?)\s+(?:to|as|into)\s+(.+)$"), &t) {
        if c.len() >= 3 {
            let new_name = c[2].trim_matches(|ch| ch == '.' || ch == ' ').to_string();
            let mut d = OpData::new();
            d.insert("operation".into(), "rename_file".into());
            d.insert("new_name".into(), new_name.clone().into());
            d.insert("safety_level".into(), "confirm".into());
            d.insert("requires_confirmation".into(), true.into());
            return vec![op("rename_file", &new_name, d, 0.96, raw)];
        }
    }
    if let Some(c) = caps(&re(r"(?i)^(?:rename|name)\s+(?:this|it|the selected item)?\s*(?:to|as|into)\s+(.+)$"), &t) {
        if c.len() >= 2 {
            let new_name = c[1].trim_matches(|ch| ch == '.' || ch == ' ').to_string();
            let mut d = OpData::new();
            d.insert("operation".into(), "rename_file".into());
            d.insert("new_name".into(), new_name.clone().into());
            d.insert("safety_level".into(), "confirm".into());
            d.insert("requires_confirmation".into(), true.into());
            return vec![op("rename_file", &new_name, d, 0.96, raw)];
        }
    }
    if let Some(c) = caps(&re(r"(?i)^(delete|kill|run command|install)\s+(.+)$"), &t) {
        if c.len() >= 3 {
            let verb = c[1].to_lowercase();
            let target = c[2].trim().to_string();
            let operation = if verb == "run command" { "shell" } else { verb.as_str() };
            let safety = if matches!(operation, "shell" | "install") { "forbidden" } else { "confirm" };
            let mut d = OpData::new();
            d.insert("operation".into(), operation.into());
            d.insert("target".into(), target.clone().into());
            d.insert("safety_level".into(), safety.into());
            d.insert("requires_confirmation".into(), (safety == "confirm").into());
            return vec![op(operation, &target, d, 0.9, raw)];
        }
    }

    // screenshot variants
    if caps(&re(r"(?i)screenshot"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "screenshot".into());
        return vec![op("screenshot", "", d, 0.95, raw)];
    }
    // dictate/type raw text into focused window
    if let Some(c) = caps(&re(r#"(?i)^(?:type|enter|write)\s+[\"']?(.+?)[\"']?$"#), &t) {
        if c.len() >= 2 && c[1].chars().count() > 1 {
            let mut d = OpData::new();
            d.insert("operation".into(), "type".into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("type", "", d, 0.90, raw)];
        }
    }

    vec![]
}
