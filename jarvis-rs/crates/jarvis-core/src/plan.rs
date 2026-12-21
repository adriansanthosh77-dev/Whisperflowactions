//! Fast-plan layer — deterministic regex command parsing.
//! Ports the high-coverage single-step paths from core/planner.py::_fast_plan.
//! Multi-step/LLM planning is intentionally out of scope for the Rust v1.

use crate::op::{Op, OpData};
use fancy_regex::Regex;
use std::sync::OnceLock;

fn re(pat: &str) -> Regex {
    static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Regex>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut m = cache.lock().unwrap();
    if let Some(r) = m.get(pat) {
        return r.clone();
    }
    let r = Regex::new(pat).expect("bad regex");
    m.insert(pat.to_string(), r.clone());
    r
}

pub fn caps_pub(pat: &str, t: &str) -> Option<Vec<String>> {
    caps(&re(pat), t)
}

fn caps(rx: &Regex, t: &str) -> Option<Vec<String>> {
    rx.captures(t).ok().flatten().map(|c| {
        (0..c.len())
            .map(|i| c.get(i).map(|m| m.as_str().to_string()).unwrap_or_default())
            .collect()
    })
}

fn clean_app(v: &str) -> String {
    let v = v.trim().to_lowercase();
    let v = v
        .strip_prefix("the ")
        .or_else(|| v.strip_prefix("app "))
        .or_else(|| v.strip_prefix("website "))
        .unwrap_or(&v);
    v.trim_matches(|c| c == ' ' || c == '.').to_string()
}

fn clean_web_target(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    s = s.trim_matches(|c| c == '"' || c == '\'').to_string();
    if let Some(rest) = s.strip_prefix("the ") {
        s = rest.trim().to_string();
    }
    for suffix in [" form field", " field", " input", " textbox", " box"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
            break;
        }
    }
    s.trim_matches(|c| c == ' ' || c == '.').to_string()
}

fn clean_web_text(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_string()
}

/// Typed text usually precedes the target keyword; find its first occurrence
/// in the raw so casing is preserved without picking up a later word.
fn preserve_first(raw: &str, lower: &str) -> String {
    if lower.is_empty() {
        return String::new();
    }
    let lr = raw.to_lowercase();
    match lr.find(lower) {
        Some(i) => raw[i..i + lower.len()].to_string(),
        None => lower.to_string(),
    }
}

/// `normalize` lowercases the command, but typed text and form values must
/// keep their original casing. Re-find the lowercased capture in the raw
/// command and slice the original casing from there.
fn preserve_after(raw: &str, lower: &str, keywords: &[&str]) -> String {
    if lower.is_empty() {
        return String::new();
    }
    let lr = raw.to_lowercase();
    let mut start = 0;
    for kw in keywords {
        if let Some(pos) = lr.rfind(kw) {
            let s = pos + kw.len();
            if s > start {
                start = s;
            }
        }
    }
    if let Some(off) = lr[start..].find(lower) {
        let i = start + off;
        return raw[i..i + lower.len()].to_string();
    }
    lower.to_string()
}

fn op(operation: &str, target: &str, data: OpData, confidence: f64, raw: &str) -> Op {
    let mut d = data;
    d.entry("operation".to_string())
        .or_insert_with(|| operation.into());
    d.entry("safety_level".to_string())
        .or_insert_with(|| "safe".into());
    Op {
        raw: raw.to_string(),
        intent_type: "pc_action".into(),
        app: "pc".into(),
        target: target.to_string(),
        data: d,
        confidence,
    }
}

fn web_task(raw: &str, goal: String, extra: OpData) -> Op {
    let mut d = extra;
    d.insert("operation".into(), "web_task".into());
    d.insert("goal".into(), goal.into());
    d.insert("safety_level".into(), "safe".into());
    Op {
        raw: raw.to_string(),
        intent_type: "browser_action".into(),
        app: "browser".into(),
        target: String::new(),
        data: d,
        confidence: 0.95,
    }
}

/// App aliases → executable/shell target for native launch.
fn app_target(app: &str) -> String {
    let a = app.trim().to_lowercase();
    let map: &[(&str, &str)] = &[
        ("calculator", "calc.exe"),
        ("calc", "calc.exe"),
        ("notepad", "notepad.exe"),
        ("note pad", "notepad.exe"),
        ("note-pad", "notepad.exe"),
        ("command prompt", "cmd.exe"),
        ("cmd prompt", "cmd.exe"),
        ("paint", "mspaint.exe"),
        ("cmd", "cmd.exe"),
        ("terminal", "wt.exe"),
        ("windows terminal", "wt.exe"),
        ("powershell", "powershell.exe"),
        ("chrome", "chrome.exe"),
        ("edge", "msedge.exe"),
        ("brave", "brave.exe"),
        ("brave browser", "brave.exe"),
        ("vscode", "code"),
        ("vs code", "code"),
        ("visual studio code", "code"),
        ("explorer", "explorer.exe"),
        ("file explorer", "explorer.exe"),
        ("windows explorer", "explorer.exe"),
        ("discord", "discord.exe"),
        ("spotify", "spotify.exe"),
        ("slack", "slack.exe"),
        ("whatsapp", "WhatsApp.exe"),
        ("telegram", "Telegram.exe"),
        ("teams", "ms-teams:"),
        ("zoom", "zoom.exe"),
        ("word", "winword.exe"),
        ("excel", "excel.exe"),
        ("powerpoint", "powerpnt.exe"),
        ("outlook", "outlook.exe"),
        ("obs", "obs64.exe"),
        ("steam", "steam.exe"),
        ("firefox", "firefox.exe"),
        ("settings", "ms-settings:"),
        ("task manager", "taskmgr.exe"),
    ];
    for (k, v) in map {
        if a == *k {
            return v.to_string();
        }
    }
    a
}

const COMMON_APPS: &[&str] = &[
    "notepad",
    "calculator",
    "paint",
    "cmd",
    "terminal",
    "powershell",
    "code",
    "vscode",
    "discord",
    "spotify",
    "chrome",
    "edge",
    "brave",
    "word",
    "excel",
    "powerpoint",
    "outlook",
    "teams",
    "zoom",
    "obs",
    "steam",
    "firefox",
    "settings",
    "task manager",
];

/// The full deterministic fast-plan. Returns empty vec when the command needs
/// the (unported) LLM planner.
/// Normalize a transcript for matching: lowercase, strip trailing
/// punctuation, and peel leading filler ("can you", "please", wake words…).
pub(crate) fn normalize(raw: &str) -> String {
    // Wake word is stripped only as a prefix; the command text is matched
    // lowercased but otherwise untouched (wake_text never deletes words).
    let mut t = match crate::wake_text::split_wake(raw) {
        Some((cmd, _)) => cmd.to_lowercase(),
        None => raw.trim().to_lowercase(),
    };
    // Trailing sentence punctuation is a routing convenience only; content
    // ops (type/dictate) read the raw transcript instead so URLs/decimals/
    // quotes keep their exact punctuation.
    while t.ends_with(|c: char| matches!(c, '?' | '!' | '.' | ',' | ';' | ':' | '"' | '\'')) {
        t.pop();
    }
    if let Some(rest) = t.strip_suffix(" please") {
        t = rest.trim_end().to_string();
    }
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t = t.trim().to_string();
    const FILLERS: &[&str] = &[
        "can you ",
        "can u ",
        "could you ",
        "could u ",
        "would you ",
        "would u ",
        "will you ",
        "will u ",
        "wont you ",
        "please ",
        "hey ",
        "okay ",
        "ok ",
        "hi ",
        "hello ",
        "i want you to ",
        "i need you to ",
        "i'd like you to ",
        "tell me ",
        "go ahead and ",
        "just ",
        "now ",
        "then ",
        "so ",
        "um ",
        "uh ",
        "erm ",
        "hmm ",
        "like ",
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
        if !hit {
            break;
        }
    }
    // Leading punctuation left behind by stripped fillers/wake words
    // ("then , open youtube" → "open youtube").
    let t = t
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_string();
    t
}

/// Parse a spoken/digit count: "3", "two", "twenty". Used for tab counts so
/// "open two tabs" works without the user saying digits.
fn parse_count(s: &str) -> Option<usize> {
    let s = s.trim();
    if let Ok(n) = s.parse::<usize>() {
        return Some(n);
    }
    const WORDS: &[&str] = &[
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ];
    WORDS.iter().position(|w| *w == s)
}

pub fn fast_plan(raw: &str) -> Vec<Op> {
    let t = normalize(raw);
    if t.is_empty() {
        return vec![];
    }

    // "open two tabs" / "open 3 tabs" → N native new_tab ops (spoken counts).
    // An unknown count word ("open several tabs") is refused rather than
    // turned into a launch of an app literally named "several tabs".
    if let Some(c) = caps(&re(r"(?i)^open\s+([a-z]+|\d+)\s+(?:new\s+)?tabs?$"), &t) {
        if let Some(n) = parse_count(&c[1]).map(|n| n.clamp(1, 10)) {
            return (0..n)
                .map(|_| {
                    let mut d = OpData::new();
                    d.insert("operation".into(), "new_tab".into());
                    op("new_tab", "", d, 0.95, raw)
                })
                .collect();
        }
        // "open a/new/the [new] tab" is the single-tab rule, not a count.
        // Anything else with an unknown count word ("open several tabs") is
        // refused rather than launched as an app named after the count.
        let article = matches!(c[1].to_lowercase().as_str(), "a" | "an" | "the" | "new");
        if !article
            && !re(r"(?i)^open\s+(?:a|another|the)\s+(?:new\s+)?tab$")
                .is_match(&t)
                .unwrap_or(false)
        {
            return vec![];
        }
    }

    // ── browser tabs and form fields (deterministic, before generic switches) ──
    if caps(
        &re(r"(?i)^(?:open|new|create)\s+(?:a\s+|another\s+)?(?:new\s+)?tab$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_tab".into());
        d.insert("tab_action".into(), "new".into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:close|kill|shut)\s+(?:the\s+|this\s+)?(first|second|third|fourth|last|\d+)?\s*tab$",
        ),
        &t,
    ) {
        match c.get(1).filter(|s| !s.is_empty()) {
            Some(id) => {
                let mut d = OpData::new();
                d.insert("operation".into(), "web_tab".into());
                d.insert("tab_action".into(), "close".into());
                d.insert("tab_id".into(), id.clone().into());
                return vec![op("web_tab", "", d, 0.96, raw)];
            }
            None => {
                let mut d = OpData::new();
                d.insert("operation".into(), "close_tab".into());
                return vec![op("close_tab", "", d, 0.97, raw)];
            }
        }
    }
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:switch|go)\s+to\s+(?:the\s+)?(first|second|third|fourth|last|\d+)(?:\s+tab)?$",
        ),
        &t,
    ) {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_tab".into());
        d.insert("tab_action".into(), "switch".into());
        d.insert("tab_id".into(), c[1].clone().into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }
    if let Some(c) = caps(
        &re(r"(?i)^(?:set|fill)\s+(?:the\s+)?(.+?)\s+(?:to|with)\s+(.+)$"),
        &t,
    ) {
        let target = c[1].to_lowercase();
        let blocked = [
            "timer",
            "remind",
            "reminder",
            "alarm",
            "volume",
            "brightness",
            "zoom",
            "screenshot",
            "mouse",
        ];
        if !blocked.iter().any(|b| target.contains(b)) {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_fill".into());
            d.insert("target".into(), clean_web_target(&c[1]).into());
            d.insert(
                "value".into(),
                preserve_after(raw, &clean_web_text(&c[2]), &[" to ", " with "]).into(),
            );
            return vec![op("web_fill", "", d, 0.96, raw)];
        }
    }
    if let Some(c) = caps(&re(r"(?i)^(check|uncheck)\s+(?:the\s+)?(.+)$"), &t) {
        let target = c[2].to_lowercase();
        let blocked = [
            "time",
            "date",
            "email",
            "mail",
            "system",
            "pc",
            "computer",
            "battery",
            "ip",
            "calendar",
            "weather",
            "disk",
            "space",
            "drive",
            "memory",
            "cpu",
            "temperature",
            "network",
            "internet",
        ];
        if !blocked.iter().any(|b| target.contains(b)) {
            let operation = if c[1] == "check" {
                "web_check"
            } else {
                "web_uncheck"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), operation.into());
            d.insert("target".into(), clean_web_target(&c[2]).into());
            return vec![op(operation, "", d, 0.96, raw)];
        }
    }
    if caps(&re(r"(?i)^(?:go\s+)?back$"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_back".into());
        return vec![op("web_back", "", d, 0.97, raw)];
    }
    if caps(&re(r"(?i)^(?:go\s+)?forward$"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_forward".into());
        return vec![op("web_forward", "", d, 0.97, raw)];
    }
    if caps(
        &re(r"(?i)^(?:reload|refresh)\s+(?:the\s+)?(?:page|tab)$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_reload".into());
        return vec![op("web_reload", "", d, 0.97, raw)];
    }
    if caps(
        &re(r"(?i)^(?:take\s+)?(?:a\s+)?screenshot\s+(?:of\s+)?(?:the\s+)?(?:page|tab|website)$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_screenshot".into());
        return vec![op("web_screenshot", "", d, 0.97, raw)];
    }

    // ── dictate into field (checked early — contains "type") ──
    if let Some(c) = caps(
        &re(r"(?i)^dictate\s+(?:in|into|to)\s+(.+?)(?:\s+(?:and\s+)?say\s+)(.+)$"),
        &t,
    ) {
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
            let field = c[2].to_lowercase();
            let web_field = [
                "page", "web", "search", "field", "box", "input", "form", "site", "browser",
            ]
            .iter()
            .any(|w| field.contains(w));
            let mut d = OpData::new();
            if web_field {
                // "type hello in the search box" → in-page field via CDP
                d.insert("operation".into(), "web_type".into());
                d.insert("target".into(), clean_web_target(&c[2]).into());
                d.insert(
                    "text".into(),
                    preserve_first(raw, &clean_web_text(&c[1])).into(),
                );
                return vec![op("web_type", "", d, 0.94, raw)];
            }
            // "type hello in notepad" → type into app via desktop
            d.insert("operation".into(), "desktop_type".into());
            d.insert("app".into(), clean_app(&c[2]).into());
            d.insert("field".into(), clean_web_target(&c[2]).into());
            d.insert(
                "text".into(),
                preserve_first(raw, &clean_web_text(&c[1])).into(),
            );
            return vec![op("desktop_type", "", d, 0.94, raw)];
        }
    }

    // ── dictated text with no target: "type hi and bye" ──
    // Take the rest of the RAW transcript so "and", URLs, decimals and quotes
    // are preserved verbatim. The targeted "type X in Y" rule above wins when
    // an app/field is named.
    if let Some(c) = caps(&re(r"(?i)^(?:type|enter|write)\s+(.+)$"), raw) {
        let text = c[1].trim();
        let low = text.to_lowercase();
        let has_target =
            low.starts_with("in ") || low.starts_with("into ") || low.starts_with("to ");
        // Correspondence/agent-shaped requests are not dictation: "write an
        // email to my boss" must reach chat/LLM, not type into a field.
        const CORRESPONDENCE: &[&str] =
            &["email", "e-mail", "mail", "letter", "draft"];
        let is_correspondence = CORRESPONDENCE.iter().any(|k| low.contains(k));
        if !text.is_empty() && !has_target && !is_correspondence {
            let mut d = OpData::new();
            d.insert("operation".into(), "type".into());
            d.insert("text".into(), text.to_string().into());
            return vec![op("type", text, d, 0.90, raw)];
        }
    }

    // ── site search: "go to youtube and search for X", "youtube search X" ──
    const SITES: &str = "youtube|google|github|reddit|amazon|twitter|x|spotify|netflix|maps|news|translate|drive|calendar|docs|gmail";
    let site_pats: &[(&str, bool)] = &[
        // (pattern, site_is_group1)
        (
            r"(?i)^(?:go to|open|visit)\s+(?:the\s+)?(SITE)\s+and\s+search\s+(?:for\s+)?(.+)$",
            true,
        ),
        (r"(?i)^(SITE)\s+search\s+(?:for\s+)?(.+)$", true),
        (r"(?i)^search\s+(?:for\s+)?(.+?)\s+on\s+(SITE)$", false),
    ];
    for (pat_t, site_first) in site_pats {
        let pat = pat_t.replace("SITE", SITES);
        if let Some(c) = caps(&re(&pat), &t) {
            if c.len() >= 3 {
                let (site, q) = if *site_first {
                    (c[1].clone(), c[2].clone())
                } else {
                    (c[2].clone(), c[1].clone())
                };
                let mut d = OpData::new();
                d.insert("operation".into(), "web_task".into());
                d.insert("goal".into(), format!("search for {q} on {site}").into());
                d.insert("safety_level".into(), "safe".into());
                return vec![op("web_task", "", d, 0.95, raw)];
            }
        }
    }

    // "go to/switch to the next|previous tab" → native tab hotkeys. Must
    // run before the generic switch-to-app pattern, which would otherwise
    // emit switch_window with target "next".
    if let Some(c) = caps(
        &re(r"(?i)^(?:go|switch)\s+to\s+(?:the\s+)?(next|previous|prev)\s+tab$"),
        &t,
    ) {
        let operation = if c[1].eq_ignore_ascii_case("next") {
            "next_tab"
        } else {
            "prev_tab"
        };
        let mut d = OpData::new();
        d.insert("operation".into(), operation.into());
        return vec![op(operation, "", d, 0.97, raw)];
    }

    // ── switch to app/window ──
    for pat in [
        r"(?i)^switch\s+(?:to\s+)?(?:the\s+)?(.+?)(?:\s+(?:window|app|tab))?$",
        r"(?i)^go\s+to\s+(.+?)(?:\s+(?:window|app|tab))?$",
    ] {
        let is_go_to = pat.starts_with("(?i)^go\\s+to");
        if let Some(c) = caps(&re(pat), &t) {
            if c.len() >= 2 {
                let app = clean_app(&c[1]);
                // "go to top/bottom" is page scroll; "go/switch to tab N" is
                // handled by the tab-switch pattern below — don't steal them.
                // "go to the next tab" must reach next_tab, not switch_window.
                if matches!(
                    app.as_str(),
                    "top" | "bottom" | "next" | "prev" | "previous" | "new" | "close" | "last"
                        | "first" | "second" | "third" | "fourth"
                ) || app.starts_with("tab")
                {
                    continue;
                }
                let url = if app.contains('.') && !app.ends_with(' ') {
                    Some(format!("https://{app}"))
                } else if is_go_to {
                    crate::exec::site_url(&app)
                } else {
                    None
                };
                if let Some(url) = url {
                    let mut d = OpData::new();
                    d.insert("app".into(), app.clone().into());
                    d.insert("url".into(), url.into());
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
        (
            r"(?i)^(?:agent-?reach\s+)?transcribe\s+(.+)$",
            "reach_transcribe",
            1,
        ),
        (r"(?i)^(?:video|yt)\s+info\s+(.+)$", "reach_video_info", 1),
        (
            r"(?i)^(?:get\s+)?subtitles?\s+(?:for\s+|of\s+)?(.+)$",
            "reach_subtitles",
            1,
        ),
        (
            r"(?i)^read\s+(?:this\s+)?(?:url|link)\s+(.+)$",
            "reach_read_url",
            1,
        ),
        (r"(?i)^bili\s+search\s+(.+)$", "reach_bili_search", 1),
        (r"(?i)^hex\s+status$", "hex_status", 0),
        (
            r"(?i)^hex\s+dictation\s+(start|stop|toggle|cancel)(?:\s+(raw|as[- ]?text))?$",
            "hex_dictation",
            1,
        ),
        (
            r"(?i)^search\s+my\s+meetings\s+(?:for\s+)?(.+)$",
            "hex_meetings",
            1,
        ),
        (r"(?i)^(?:list|show)\s+my\s+meetings$", "hex_meetings", 0),
        (
            r"(?i)^what\s+did\s+I\s+record\s+in\s+meetings\s+(?:about|for)\s+(.+)$",
            "hex_meetings",
            1,
        ),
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
                    "reach_video_info" | "reach_subtitles" | "reach_read_url"
                    | "reach_bili_search" => "query",
                    "hex_meetings" => "query",
                    _ => "",
                };
                if !key.is_empty() {
                    d.insert(key.into(), val.clone().into());
                }
            }
            if *operation == "hex_dictation" {
                d.insert(
                    "action".into(),
                    c.get(1).cloned().unwrap_or_else(|| "toggle".into()).into(),
                );
                let raw_flag = c.get(2).map(|s| s.contains("raw")).unwrap_or(false);
                d.insert("raw".into(), raw_flag.to_string().into());
            }
            return vec![op(operation, "", d, 0.95, raw)];
        }
    }

    // ── ordinal click ──
    if let Some(c) = caps(
        &re(
            r"(?i)^click\s+(?:the\s+)?(first|second|third|fourth|fifth|\d+(?:st|nd|rd|th))\s+(.+)$",
        ),
        &t,
    ) {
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

    // ── early helpers: specific handlers that must beat the generic
    // web_pats/search fallbacks below (find-on-page, scroll, reload,
    // bare keys, wait, dictation, console, incognito, memory prefix,
    // formatting verbs, file/folder type phrases) ──
    for (pat, make) in [
        // find [X] on/in (this|the) page → find_on_page
        (
            r#"(?i)^(?:find|look\s+for)(?:\s+for)?\s+[\"']?(.+?)[\"']?\s+(?:on|in)\s+(?:this|the)\s+page$"#,
            0usize,
        ),
        (
            r"(?i)^(?:find|search|look\s+for)(?:\s+for)?\s+(?:(?:on|in)\s+)?(?:(?:this|the)\s+)?page$",
            1usize,
        ),
        (r"(?i)^search\s+(?:this|the)\s+page$", 1usize),
        // scroll variants → native scroll/go_to ops
        (
            r"(?i)^scroll\s+(down|up)(?:\s+(?:the\s+|this\s+)?page)?$",
            2usize,
        ),
        (
            r"(?i)^scroll\s+to\s+(?:the\s+)?(top|bottom)(?:\s+of\s+(?:the\s+)?page)?$",
            3usize,
        ),
        // reload / hard reload
        (
            r"(?i)^(?:(hard|force)\s+)?(?:reload|refresh)(?:\s+(?:the\s+)?page)?$",
            4usize,
        ),
        // bare key presses → native press (enigo works on any focused app)
        (
            r"(?i)^(?:press|hit|push)\s+(enter|escape|esc|tab|backspace|delete|up|down|left|right|space|home|end|pageup|pagedown|f\d{1,2})$",
            5usize,
        ),
        // wait N seconds/minutes
        (
            r"(?i)^wait\s+(\d+(?:\.\d+)?)\s*(seconds?|secs?|second|sec|minutes?|mins?|minute|min|hours?|hrs?|hour|hr)?$",
            6usize,
        ),
        // dictation without the "hex" prefix
        (
            r"(?i)^(start|stop|toggle|begin|end|pause)\s+dictation$",
            7usize,
        ),
        // devtools console
        (
            r"(?i)^(?:open|show|launch|bring\s+up|pull\s+up)\s+(?:the\s+|my\s+)?(?:(?:dev|developer|javascript|js)\s+)?console$",
            8usize,
        ),
        // incognito / private window
        (
            r"(?i)^open\s+(?:an?\s+)?(incognito|private)(?:\s+(?:window|mode|browser|session))?$",
            9usize,
        ),
        // "search my memory for X" → memory op with query text
        (
            r"(?i)^search\s+my\s+memory\s+(?:for\s+|about\s+)?(.+)$",
            10usize,
        ),
        // "make/set this bold" formatting verbs
        (
            r"(?i)^(?:make|set)\s+(?:this|it|the\s+text|selected\s+text|the\s+selection)\s+(?:text\s+)?(bold|italic|underline|strikethrough|highlight(?:ed)?)$",
            11usize,
        ),
        // "open/find X file|folder|document" → open_file or find_file
        (
            r"(?i)^(?:open|launch|show|find|search(?:\s+for)?|go\s+to)\s+(.+?)\s+(?:file|folder|document|dir|directory)$",
            12usize,
        ),
        (
            r"(?i)^(?:open|launch|show|find|search(?:\s+for)?|go\s+to)\s+(?:file|folder|document|dir|directory)\s+(.+)$",
            13usize,
        ),
        // page-scoped keys must beat the generic web_click "press the X" rule
        (
            r"(?i)^press\s+(enter|escape|esc|tab|backspace|delete|up|down|left|right|space|home|end|pageup|pagedown|f\d{1,2})\s+on\s+(?:the|this|my|that)\s+page$",
            14usize,
        ),
        // in-page reads/extracts
        (
            r"(?i)^read\s+(?:the\s+|this\s+)?(?:article|post|page|content|story|blog(?:\s+post)?)(?:\s+(?:on|from)\s+(?:the\s+|this\s+)?(?:page|site|web|internet))?$",
            15usize,
        ),
        (
            r"(?i)^extract\s+(?:the\s+)?(?:text|content|article)\s+from\s+(?:this|the)\s+page$",
            16usize,
        ),
        // in-page search box
        (r"(?i)^search\s+(?:this|the)\s+page\s+for\s+(.+)$", 17usize),
        (
            r"(?i)^search\s+for\s+(.+?)\s+on\s+(?:this|the)\s+page$",
            18usize,
        ),
        // run/evaluate javascript
        (
            r"(?i)^(?:(?:run|execute|eval)\s+)?(?:javascript|js|script)\s+(.+)$",
            19usize,
        ),
        // browser/page status
        (
            r"(?i)^(?:what'?s|what is|show|check|get)\s+(?:the\s+)?(?:browser|page|web(?:site)?)\s+status$|^(?:browser|page)\s+status$",
            20usize,
        ),
        // list/show tabs (must beat the "open tab" reflexes and intent tier)
        (
            r"(?i)^(?:list|show|what are|display|see)\s+(?:me\s+)?(?:(?:the|my|open|all|current)\s+)*tabs$",
            21usize,
        ),
        // "new tab with X" / "open new tab to X" → CDP new+url
        (
            r"(?i)^(?:new\s+tab\s+(?:with|to|for|opening)|open\s+(?:a\s+|new\s+)?new\s+tab\s+(?:with|to|for|opening))\s*(.+)$",
            22usize,
        ),
        // "switch/go to tab <id>" non-numeric → CDP select
        (
            r"(?i)^(?:switch|go)\s+to\s+tab\s+([a-z0-9][a-z0-9\-]*)$",
            23usize,
        ),
        // close tab variants that have no native hotkey equivalent
        (r"(?i)^close\s+(?:all|every)\s+tabs?$", 24usize),
        (r"(?i)^close\s+tab\s+(\d+)$", 25usize),
        // "open 3 tabs" → N native new_tab ops
        (r"(?i)^open\s+(\d+)\s+(?:new\s+)?tabs?$", 26usize),
        // window chrome: new window / restore / snap halves
        (
            r"(?i)^(?:open|create|new)\s+(?:(?:a|new|the)\s+)*window(?:\s+in\s+(.+))?$",
            27usize,
        ),
        (r"(?i)^restore\s+(?:this\s+|the\s+)?window$", 28usize),
        (
            r"(?i)^(?:snap|move)\s+(?:this\s+|the\s+)?window\s+(?:to\s+)?(left|right)(?:\s+(?:half|side))?$",
            29usize,
        ),
        // running-app inventory
        (
            r"(?i)^(?:list|show|what)\s+(?:are\s+)?(?:(?:the|my|open|running|all)\s+)*(?:apps|applications|windows|programs)$|^what apps are open$|^show me my windows$",
            30usize,
        ),
        // "dictate X" → raw type (dictate-in-app handled above)
        (r"(?i)^dictate\s+(.+)$", 31usize),
        // hardware/system queries → get_system_health
        (
            r"(?i)^check\s+(?:my\s+)?(?:disk\s+space|cpu|gpu|memory|ram|storage|system\s+health)$|^(?:cpu|gpu|disk)\s+(?:usage|temperature|temp|stats)$",
            32usize,
        ),
        // direct formatting verbs
        (
            r"(?i)^(highlight|strike\s*through|strikethrough)\s+(?:this|the|it|that|selected\s+text)\s*(?:text|selection)?$",
            33usize,
        ),
        // stop page loading → escape
        (r"(?i)^stop\s+loading$", 34usize),
        // open current link in a new tab
        (
            r"(?i)^open\s+(?:this\s+|the\s+|current\s+)?link\s+in\s+(?:a\s+)?new\s+tab$",
            35usize,
        ),
        // "open my downloads" / "show pictures folder" — bare shell-folder
        // opens with no file/folder suffix (must beat web-search fallback)
        (
            r"(?i)^(?:open|launch|pull\s+up|bring\s+up)\s+(?:my\s+|the\s+|our\s+)?(desktop|downloads?|documents?|docs?|pictures?|photos?|videos?|music|recent(?:\s+files)?|downloads\s+folder|documents\s+folder)(?:\s+(?:folder|directory))?$",
            36usize,
        ),
        // "find my cv" / "locate my resume" — possessive "my" means a local
        // file, not a web search (must beat the search_web fallback)
        (
            r"(?i)^(?:find|locate|look\s+for|track\s+down)\s+my\s+(.+?)(?:\s+(?:file|document|folder|please))?$",
            37usize,
        ),
    ] {
        if let Some(c) = caps(&re(pat), &t) {
            let mut d = OpData::new();
            match make {
                0 => {
                    d.insert("operation".into(), "find_on_page".into());
                    d.insert("text".into(), c.get(1).cloned().unwrap_or_default().into());
                }
                1 => {
                    d.insert("operation".into(), "find_on_page".into());
                    d.insert("text".into(), "".into());
                }
                2 => {
                    let opname = if c[1].eq_ignore_ascii_case("down") {
                        "scroll_down"
                    } else {
                        "scroll_up"
                    };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                3 => {
                    let opname = if c[1].eq_ignore_ascii_case("top") {
                        "go_to_top"
                    } else {
                        "go_to_bottom"
                    };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                4 => {
                    // caps() yields "" for non-participating groups, not None.
                    let hard = c.get(1).map(|s| !s.is_empty()).unwrap_or(false);
                    let opname = if hard { "hard_reload" } else { "reload" };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                5 => {
                    let key = match c[1].to_lowercase().as_str() {
                        "esc" => "escape".to_string(),
                        k => k.to_string(),
                    };
                    d.insert("operation".into(), "press".into());
                    d.insert("key".into(), key.into());
                    return vec![op("press", "", d, 0.95, raw)];
                }
                6 => {
                    let n: f64 = c[1].parse().unwrap_or(1.0);
                    let unit = c.get(2).map(|s| s.to_lowercase()).unwrap_or_default();
                    let secs = if unit.starts_with("h") {
                        n * 3600.0
                    } else if unit.starts_with("m") {
                        n * 60.0
                    } else {
                        n
                    };
                    d.insert("operation".into(), "wait".into());
                    d.insert("seconds".into(), secs.into());
                    return vec![op("wait", "", d, 0.95, raw)];
                }
                7 => {
                    let verb = c[1].to_lowercase();
                    let action = match verb.as_str() {
                        "begin" | "start" => "start",
                        "end" | "stop" => "stop",
                        _ => "toggle",
                    };
                    d.insert("operation".into(), "hex_dictation".into());
                    d.insert("action".into(), action.into());
                    d.insert("raw".into(), "false".into());
                    return vec![op("hex_dictation", "", d, 0.95, raw)];
                }
                8 => {
                    d.insert("operation".into(), "open_console".into());
                    return vec![op("open_console", "", d, 0.95, raw)];
                }
                9 => {
                    d.insert("operation".into(), "open_incognito".into());
                    return vec![op("open_incognito", "", d, 0.95, raw)];
                }
                10 => {
                    d.insert("operation".into(), "search_memory".into());
                    d.insert("text".into(), c.get(1).cloned().unwrap_or_default().into());
                    d.insert("scope".into(), "all".into());
                    return vec![op("search_memory", "", d, 0.95, raw)];
                }
                11 => {
                    let word = c[1].to_lowercase();
                    let opname = match word.as_str() {
                        "bold" => "text_bold",
                        "italic" => "text_italic",
                        "underline" => "text_underline",
                        "strikethrough" => "text_strikethrough",
                        _ => "text_highlight",
                    };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                12 | 13 => {
                    let target = c[1].trim_matches(|ch| ch == '.' || ch == ' ').to_string();
                    let verb = t.split_whitespace().next().unwrap_or("").to_lowercase();
                    // "open downloads folder" → the dedicated folder op, not a
                    // file search that can't resolve "downloads".
                    let folder_op = {
                        let mut key = target.to_lowercase();
                        for pre in ["my ", "the "] {
                            if let Some(rest) = key.strip_prefix(pre) {
                                key = rest.to_string();
                            }
                        }
                        match key.as_str() {
                            "desktop" => Some("open_desktop"),
                            "downloads" | "download" => Some("open_downloads"),
                            "documents" | "document" | "docs" => Some("open_documents"),
                            "pictures" | "photos" | "pictures folder" | "photo" => {
                                Some("open_pictures")
                            }
                            "videos" => Some("open_videos"),
                            "music" => Some("open_music"),
                            "recent" | "recent files" => Some("open_recent"),
                            _ => None,
                        }
                    };
                    if matches!(verb.as_str(), "open" | "launch" | "show") {
                        if let Some(fop) = folder_op {
                            d.insert("operation".into(), fop.into());
                            return vec![op(fop, &target, d, 0.97, raw)];
                        }
                        // "open file explorer" / "open explorer file" → the app,
                        // not a filesystem path that can't resolve.
                        if matches!(target.to_lowercase().as_str(), "explorer" | "file explorer") {
                            d.insert("operation".into(), "launch_app".into());
                            d.insert("app".into(), "explorer.exe".into());
                            return vec![op("launch_app", &target, d, 0.95, raw)];
                        }
                        d.insert("operation".into(), "open_file".into());
                        d.insert("path".into(), target.clone().into());
                        return vec![op("open_file", &target, d, 0.95, raw)];
                    }
                    d.insert("operation".into(), "find_file".into());
                    d.insert("query".into(), target.clone().into());
                    return vec![op("find_file", &target, d, 0.92, raw)];
                }
                14 => {
                    let key = match c[1].to_lowercase().as_str() {
                        "esc" => "escape".to_string(),
                        k => k.to_string(),
                    };
                    d.insert("operation".into(), "web_keys".into());
                    d.insert("key".into(), key.into());
                    return vec![op("web_keys", "", d, 0.95, raw)];
                }
                15 | 16 => {
                    d.insert("operation".into(), "web_extract".into());
                    return vec![op("web_extract", "", d, 0.95, raw)];
                }
                17 | 18 => {
                    let q = c[1].trim().to_string();
                    return vec![web_task(
                        raw,
                        format!("type {q} into the search box then press enter"),
                        OpData::new(),
                    )];
                }
                19 => {
                    d.insert("operation".into(), "web_eval".into());
                    d.insert("js".into(), c[1].clone().into());
                    d.insert("safety_level".into(), "confirm".into());
                    return vec![op("web_eval", "", d, 0.90, raw)];
                }
                20 => {
                    d.insert("operation".into(), "web_status".into());
                    return vec![op("web_status", "", d, 0.95, raw)];
                }
                21 => {
                    d.insert("operation".into(), "web_tab".into());
                    d.insert("tab_action".into(), "list".into());
                    return vec![op("web_tab", "", d, 0.95, raw)];
                }
                22 => {
                    d.insert("operation".into(), "web_tab".into());
                    d.insert("tab_action".into(), "new".into());
                    d.insert("url".into(), c[1].clone().into());
                    return vec![op("web_tab", "", d, 0.93, raw)];
                }
                23 => {
                    let id = c[1].clone();
                    let action = if id.chars().all(|ch| ch.is_ascii_digit()) {
                        "switch"
                    } else {
                        "select"
                    };
                    d.insert("operation".into(), "web_tab".into());
                    d.insert("tab_action".into(), action.into());
                    d.insert("tab_id".into(), id.into());
                    return vec![op("web_tab", "", d, 0.93, raw)];
                }
                24 => {
                    return vec![web_task(raw, "close all open tabs".into(), OpData::new())];
                }
                25 => {
                    let n = c[1].clone();
                    return vec![web_task(raw, format!("close tab {n}"), OpData::new())];
                }
                26 => {
                    let n: usize = c[1].parse().unwrap_or(1).clamp(1, 10);
                    let mut d = OpData::new();
                    d.insert("operation".into(), "new_tab".into());
                    return vec![op("new_tab", "", d, 0.95, raw); n];
                }
                27 => {
                    let mut d = OpData::new();
                    d.insert("operation".into(), "desktop_press".into());
                    d.insert("key".into(), "ctrl+n".into());
                    if let Some(app) = c.get(1).filter(|s| !s.is_empty()) {
                        d.insert("app".into(), app.clone().into());
                    }
                    return vec![op("desktop_press", "", d, 0.93, raw)];
                }
                28 => {
                    d.insert("operation".into(), "maximize_window".into());
                    return vec![op("maximize_window", "", d, 0.93, raw)];
                }
                29 => {
                    let opname = if c[1].eq_ignore_ascii_case("left") {
                        "snap_left"
                    } else {
                        "snap_right"
                    };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                30 => {
                    d.insert("operation".into(), "desktop_list_apps".into());
                    return vec![op("desktop_list_apps", "", d, 0.95, raw)];
                }
                31 => {
                    let text = c[1].trim().to_string();
                    d.insert("operation".into(), "type".into());
                    d.insert("text".into(), text.clone().into());
                    return vec![op("type", &text, d, 0.90, raw)];
                }
                32 => {
                    d.insert("operation".into(), "get_system_health".into());
                    return vec![op("get_system_health", "", d, 0.92, raw)];
                }
                33 => {
                    let word = c[1].to_lowercase();
                    let opname = if word.starts_with("strike") {
                        "text_strikethrough"
                    } else {
                        "text_highlight"
                    };
                    d.insert("operation".into(), opname.into());
                    return vec![op(opname, "", d, 0.95, raw)];
                }
                34 => {
                    d.insert("operation".into(), "press".into());
                    d.insert("key".into(), "escape".into());
                    return vec![op("press", "", d, 0.90, raw)];
                }
                35 => {
                    return vec![web_task(
                        raw,
                        "open the current link in a new tab".into(),
                        OpData::new(),
                    )];
                }
                36 => {
                    let key = c.get(1).cloned().unwrap_or_default().to_lowercase();
                    let key = key
                        .strip_prefix("my ")
                        .or_else(|| key.strip_prefix("the "))
                        .unwrap_or(&key)
                        .to_string();
                    let fop = match key.as_str() {
                        "desktop" => "open_desktop",
                        "downloads" | "download" | "downloads folder" => "open_downloads",
                        "documents" | "document" | "docs" | "documents folder" => "open_documents",
                        "pictures" | "photos" | "pictures folder" | "photo" => "open_pictures",
                        "videos" => "open_videos",
                        "music" => "open_music",
                        "recent" | "recent files" => "open_recent",
                        _ => "",
                    };
                    if !fop.is_empty() {
                        d.insert("operation".into(), fop.into());
                        return vec![op(fop, "", d, 0.97, raw)];
                    }
                }
                37 => {
                    d.insert("operation".into(), "find_file".into());
                    d.insert("query".into(), c.get(1).cloned().unwrap_or_default().into());
                    return vec![op("find_file", "", d, 0.95, raw)];
                }
                _ => {}
            }
            if make <= 1 {
                return vec![op("find_on_page", "", d, 0.95, raw)];
            }
        }
    }

    // ── volume / media / brightness phrasing ──
    // Parameterized forms the exact-match reflex table can't cover:
    // "turn it up", "turn the music down", "make it louder", "dim the screen".
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:turn|make|crank|pump|bring|adjust|set)\s+(?:the\s+|it\s+|this\s+|my\s+)?(?:(?:volume|sound|music|audio|speaker)\s+)?(up|down|louder|quieter)$",
        ),
        &t,
    ) {
        if c.len() >= 2 {
            let dir = c[1].to_lowercase();
            let opname = if matches!(dir.as_str(), "up" | "louder") {
                "volume_up"
            } else {
                "volume_down"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), opname.into());
            return vec![op(opname, "", d, 0.95, raw)];
        }
    }
    if let Some(c) = caps(
        &re(r"(?i)^(?:volume|sound|audio)\s+(up|down|mute|unmute)$"),
        &t,
    ) {
        if c.len() >= 2 {
            let v = c[1].to_lowercase();
            let opname = if v == "up" {
                "volume_up"
            } else if v == "down" {
                "volume_down"
            } else {
                "volume_mute"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), opname.into());
            return vec![op(opname, "", d, 0.95, raw)];
        }
    }
    if caps(&re(r"(?i)^(?:turn|switch|set)\s+(?:the\s+|it\s+|this\s+)?(?:volume|sound|music|audio)\s+(?:unmute|on)$"), &t).is_some() {
            let mut d = OpData::new();
            d.insert("operation".into(), "unmute".into());
            return vec![op("unmute", "", d, 0.93, raw)];
        }
    if caps(&re(r"(?i)^(?:turn|switch|set)\s+(?:the\s+|it\s+|this\s+)?(?:volume|sound|music|audio)\s+(?:off|on|mute|unmute)$"), &t).is_some() {
            let mut d = OpData::new();
            d.insert("operation".into(), "volume_mute".into());
            return vec![op("volume_mute", "", d, 0.93, raw)];
        }
    if let Some(c) = caps(
        &re(r"(?i)^(?:brightness|screen\s+brightness)\s+(up|down|max|maximize|minimum|minimize)$"),
        &t,
    ) {
        if c.len() >= 2 {
            let dir = c[1].to_lowercase();
            let opname = if matches!(dir.as_str(), "up" | "max" | "maximize") {
                "brightness_up"
            } else {
                "brightness_down"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), opname.into());
            return vec![op(opname, "", d, 0.95, raw)];
        }
    }
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:make|turn|set|dim|brighten|lower|raise)\s+(?:the\s+|it\s+|this\s+|my\s+)?(?:screen\s+|display\s+)?(brighter|dimmer|dim|bright|lower|higher)$",
        ),
        &t,
    ) {
        if c.len() >= 2 {
            let w = c[1].to_lowercase();
            let opname = if matches!(w.as_str(), "brighter" | "bright" | "higher") {
                "brightness_up"
            } else {
                "brightness_down"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), opname.into());
            return vec![op(opname, "", d, 0.93, raw)];
        }
    }
    if caps(
        &re(r"(?i)^dim\s+(?:the\s+|my\s+)?(?:screen|display|monitor)$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "brightness_down".into());
        return vec![op("brightness_down", "", d, 0.93, raw)];
    }
    // "play some jazz/rock/..." → web search; generic media still below.
    if let Some(c) = caps(
        &re(
            r"(?i)^play\s+(?:some\s+)?(jazz|rock|pop|hip\s*hop|hiphop|classical|metal|blues|country|edm|lofi|lo-fi|reggae|soul|folk|punk|indie|electronic)$",
        ),
        &t,
    ) {
        let q = c[1]
            .to_lowercase()
            .replace("hip hop", "hip-hop")
            .replace("hiphop", "hiphop");
        return vec![web_task(raw, format!("search for {q}"), OpData::new())];
    }
    // media transport phrasing
    if caps(&re(r"(?i)^(?:play|pause|resume|unpause|stop)\s+(?:the\s+|my\s+|this\s+|some\s+)?(?:music|song|track|media|video|audio|it|that)?$"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "media_play_pause".into());
        return vec![op("media_play_pause", "", d, 0.93, raw)];
    }
    if caps(
        &re(r"(?i)^(?:skip|next)\s+(?:this\s+|the\s+|my\s+)?(?:song|track|video|one)?$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "media_next".into());
        return vec![op("media_next", "", d, 0.93, raw)];
    }
    if caps(
        &re(r"(?i)^(?:previous|prev|back)\s+(?:this\s+|the\s+|my\s+)?(?:song|track|video|one)?$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "media_previous".into());
        return vec![op("media_previous", "", d, 0.93, raw)];
    }

    // ── web element ops (click/type/fill X on page) ──
    // NOTE: bare keys/scroll/back/forward/reload are handled by the early
    // helpers above (native enigo ops) — only page-scoped variants belong here.
    let web_pats: &[(&str, &str, &str)] = &[
        // bare key names → native press (must precede the web_click "press" rule)
        (
            r"(?i)^(?:press|hit|push)\s+(enter|escape|esc|tab|backspace|delete|up|down|left|right|space|home|end|pageup|pagedown|f\d{1,2})$",
            "press",
            "key",
        ),
        (
            r"(?i)^click\s+(?:on\s+)?(?:the\s+)?(.+?)(?:\s+(?:button|link|tab|icon|item|element))?$",
            "web_click",
            "target",
        ),
        (
            r"(?i)^press\s+(?:the\s+)?(.+?)(?:\s+(?:key|button))?$",
            "web_click",
            "target",
        ),
        (
            r#"(?i)^type\s+[\"']?(.+?)[\"']?\s+(?:in|into|to)\s+(?:the\s+)?(.+?)(?:\s+(?:field|box|input))?$"#,
            "web_type",
            "text",
        ),
        (
            r#"(?i)^fill\s+(?:in\s+)?(?:the\s+)?(.+?)\s+(?:with|as)\s+[\"']?(.+?)[\"']?$"#,
            "web_fill",
            "value",
        ),
        (
            r#"(?i)^search\s+(?:the\s+)?(?:web|online|internet)\s+(?:for\s+)?[\"']?(.+?)[\"']?$"#,
            "web_task",
            "",
        ),
        (
            r#"(?i)^search\s+(?:for\s+)?[\"']?(.+?)[\"']?$"#,
            "web_task",
            "",
        ),
        (r"(?i)^evaluate\s+(.+)$", "web_eval", "js"),
        (r"(?i)^read\s+(?:the\s+)?(?:page|this|it)$", "web_read", ""),
        (r"(?i)^read\s+(?:this|the)\s+page$", "web_read", ""),
        (r"(?i)^read\s+(?:this|the)\s+(?:url|link)$", "web_read", ""),
        (
            r"(?i)^what(?:'s| is)\s+on\s+(?:the\s+)?(?:page|screen)$",
            "web_read",
            "",
        ),
    ];
    for (pat, operation, _slot) in web_pats {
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
                        if *operation == "web_fill" {
                            d.insert("value".into(), c[n - 1].clone().into());
                        }
                    } else if n >= 2 {
                        d.insert("target".into(), c[n - 1].clone().into());
                    }
                    return vec![op(operation, "", d, 0.93, raw)];
                }
                "web_scroll" => {
                    d.insert("direction".into(), c[1].clone().into());
                    return vec![op(operation, "", d, 0.95, raw)];
                }
                "web_keys" | "press" => {
                    let key = c[1].to_lowercase();
                    let key = if key == "esc" { "escape".into() } else { key };
                    d.insert("key".into(), key.into());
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
    // Open/close use native hotkeys (work in any app); web_tab is kept for
    // switching to a numbered tab, which has no native equivalent.
    if caps(&re(r"(?i)^(?:open|new|create)\s+(?:a\s+|new\s+)?tab$"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "new_tab".into());
        return vec![op("new_tab", "", d, 0.97, raw)];
    }
    if caps(
        &re(r"(?i)^(?:close|kill|shut)\s+(?:this\s+|the\s+|current\s+)?tab$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "close_tab".into());
        return vec![op("close_tab", "", d, 0.97, raw)];
    }
    // Window-qualified closes target the foreground window, not the whole app.
    if caps(
        &re(r"(?i)^close\s+(?:the\s+|this\s+)?(?:[a-z0-9 +_.-]*\s+)?window$"),
        &t,
    )
    .is_some()
    {
        let mut d = OpData::new();
        d.insert("operation".into(), "close_window".into());
        d.insert("safety_level".into(), "safe".into());
        return vec![op("close_window", "", d, 0.95, raw)];
    }
    // "close <app>" → close_app: process match → graceful window close;
    // site names ("youtube") → browser-tab close via window title.
    if let Some(c) = caps(
        &re(r"(?i)^close\s+(?:the\s+|this\s+)?(?:window\s+of\s+|app\s+)?(.+?)(?:\s+window)?$"),
        &t,
    ) {
        if c.len() >= 2 {
            let name = c[1].trim();
            let lname = name.to_lowercase();
            // Pronouns can't name an app — close the foreground window.
            if matches!(
                lname.as_str(),
                "it" | "that" | "this" | "the" | "everything"
            ) {
                let mut d = OpData::new();
                d.insert("operation".into(), "close_window".into());
                d.insert("safety_level".into(), "safe".into());
                return vec![op("close_window", "", d, 0.9, raw)];
            }
            let skip = [
                "window",
                "browser",
                "this",
                "the",
                "tab",
                "current tab",
                "app",
            ];
            // "close tab 3" / "close all tabs" / "close all windows" must not
            // become alt+f4 on a bogus app name — tabs/windows have their own ops.
            let tab_or_all =
                lname.contains("tab") || lname.starts_with("all ") || lname.starts_with("every ");
            if !name.is_empty() && !skip.contains(&lname.as_str()) && !tab_or_all {
                let mut d = OpData::new();
                d.insert("operation".into(), "close_app".into());
                d.insert("app".into(), name.into());
                d.insert("safety_level".into(), "confirm".into());
                return vec![op("close_app", name, d, 0.9, raw)];
            }
        }
    }
    if let Some(c) = caps(&re(r"(?i)^(?:switch|go)\s+to\s+tab\s+(\d+)$"), &t) {
        let mut d = OpData::new();
        d.insert("operation".into(), "web_tab".into());
        d.insert("tab_action".into(), "switch".into());
        d.insert("tab_id".into(), c[1].clone().into());
        return vec![op("web_tab", "", d, 0.97, raw)];
    }

    // ── reminders ──
    if let Some(c) = caps(
        &re(r"(?i)^remind\s+me\s+(?:in\s+)?(\d+)\s*(second|minute|min|hour|hr)s?\s+to\s+(.+)$"),
        &t,
    ) {
        if c.len() >= 4 {
            let amount: f64 = c[1].parse().unwrap_or(1.0);
            let unit = c[2].to_lowercase();
            let delay = if unit.starts_with("sec") {
                amount
            } else if unit.starts_with("min") {
                amount * 60.0
            } else if unit.starts_with("hr") || unit.starts_with("hour") {
                amount * 3600.0
            } else {
                amount * 60.0
            };
            let mut d = OpData::new();
            d.insert("operation".into(), "reminder".into());
            d.insert("text".into(), c[3].clone().into());
            d.insert("delay_seconds".into(), delay.into());
            return vec![op("reminder", "", d, 0.98, raw)];
        }
    }

    // ── timers: "set a timer for 5 minutes", "timer for two minutes" ──
    // Maps onto reminder (speech at due time) — there is no separate
    // countdown op, and teach_prompt was the previous outcome.
    if let Some(c) = caps(
        &re(r"(?i)^(?:(?:set|start|create)\s+)?(?:a\s+|an\s+|the\s+)?timer\s+(?:for\s+)?(.+?)$"),
        &t,
    ) {
        if c.len() >= 2 {
            if let Some(m) = caps(
                &re(r"(?i)^(\d+|[a-z]+)\s*(seconds?|minutes?|mins?|hours?|hrs?)$"),
                c[1].trim(),
            ) {
                if m.len() >= 3 {
                    if let Some(amount) = parse_count(&m[1]) {
                        let unit = m[2].to_lowercase();
                        let delay = if unit.starts_with("sec") {
                            amount as f64
                        } else if unit.starts_with("min") {
                            amount as f64 * 60.0
                        } else {
                            amount as f64 * 3600.0
                        };
                        let mut d = OpData::new();
                        d.insert("operation".into(), "reminder".into());
                        d.insert("text".into(), "Timer finished".into());
                        d.insert("delay_seconds".into(), delay.into());
                        return vec![op("reminder", "", d, 0.97, raw)];
                    }
                }
            }
        }
    }

    // ── "open X and search Y" → browser task ──
    if let Some(c) = caps(
        &re(r"(?i)^open\s+(.+?)\s+and\s+search\s+(?:for\s+)?(.+)$"),
        &t,
    ) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "web_task".into());
            d.insert(
                "goal".into(),
                format!(
                    "search for {} on {}",
                    c[2].trim_matches(|ch| ch == '.'),
                    c[1]
                )
                .into(),
            );
            d.insert("action".into(), "search".into());
            d.insert("query".into(), c[2].clone().into());
            d.insert("app".into(), c[1].clone().into());
            return vec![op("web_task", "", d, 0.95, raw)];
        }
    }

    // ── find on page / find my file / memory search ──
    if let Some(c) = caps(
        &re(r#"(?i)^find\s+[\"']?(.+?)[\"']?\s+(?:on|in)\s+(?:this|the)\s+page$"#),
        &t,
    ) {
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

    // ── "remember that X" → store a memory note ──
    if let Some(c) = caps(&re(r"(?i)^remember(?:\s+that)?\s+(.+)$"), &t) {
        if c.len() >= 2 && c[1].len() > 2 {
            let mut d = OpData::new();
            d.insert("operation".into(), "remember".into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("remember", "", d, 0.95, raw)];
        }
    }

    // ── "search my memory for X" → memory query ──
    if let Some(c) = caps(
        &re(r"(?i)^search\s+(?:my\s+)?memory(?:\s+for)?\s+(.+)$"),
        &t,
    ) {
        if c.len() >= 2 {
            let mut d = OpData::new();
            d.insert("operation".into(), "search_memory".into());
            d.insert("query".into(), c[1].clone().into());
            d.insert("scope".into(), "all".into());
            return vec![op("search_memory", "", d, 0.95, raw)];
        }
    }

    // (file/folder type phrases are handled in the early-helpers block above)
    let memory_triggers = [
        "search my memory",
        "search memory",
        "recall",
        "what do you know about me",
        "what do you remember",
        "what do you remember about me",
        "what have i done",
        "what did i do",
        "what did i do yesterday",
        "what did i do last week",
        "remember that",
        "what do you know",
    ];
    if memory_triggers.contains(&t.as_str()) {
        let scope = if t.contains("yesterday") {
            "yesterday"
        } else if t.contains("last week") {
            "last_week"
        } else {
            "all"
        };
        let mut d = OpData::new();
        d.insert("operation".into(), "search_memory".into());
        d.insert("scope".into(), scope.into());
        return vec![op("search_memory", "", d, 0.96, raw)];
    }

    // ── plain web search ──
    if let Some(c) = caps(
        &re(
            r#"(?i)^(?:search|look\s+up|google|find)\s+(?:for\s+)?[\"']?(.+?)[\"']?(?:\s+(?:on|in)\s+(youtube|github|reddit|amazon|google))?$"#,
        ),
        &t,
    ) {
        if c.len() >= 2 {
            let q = c[1].trim_matches(|ch| ch == '"' || ch == '\'').to_string();
            let site = c.get(2).cloned().unwrap_or_default();
            let goal = if site.is_empty() {
                format!("search for {q} on google")
            } else {
                format!("search for {q} on {site}")
            };
            return vec![web_task(raw, goal, OpData::new())];
        }
    }

    // ── story requests (chat, not chat_reflex) ──
    if caps(&re(r"(?i)^(?:(?:tell me|make up|suggest)\s+(?:me\s+)?)?(?:a\s+)?(?:story|something interesting|an interesting story)$"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "chat".into());
        d.insert("topic".into(), "story".into());
        return vec![op("chat", "", d, 0.95, raw)];
    }

    // ── chat reflexes ──
    let chat_map: &[(&str, &str)] = &[
        (r"(?i)^(?:good\s+)?morning(?:\s+jarvis)?$", "wake_routine"),
        (r"(?i)^(?:hello|hi|hey|yo|sup)(?:\s+jarvis)?$", "greeting"),
        (
            r"(?i)^(?:who\s+are\s+you|what\s+are\s+you|introduce\s+yourself)$",
            "identity",
        ),
        (
            r"(?i)^(?:status|system\s+status|how\s+are\s+you\s+doing)$",
            "status",
        ),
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
    if let Some(c) = caps(
        &re(r#"(?i)^(?:jarvis[,\s]+)?(?:draft|write|reply|correct|rewrite)\s+[\"']?(.+?)[\"']?$"#),
        &t,
    ) {
        if c.len() >= 2 {
            let mode = if t.contains("reply") || t.contains("back") {
                "reply"
            } else if t.contains("correct") {
                "correct"
            } else {
                "draft"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), "chat_reflex".into());
            d.insert("mode".into(), mode.into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("chat_reflex", "", d, 0.98, raw)];
        }
    }

    // ── pc_reflexes table (exact matches) ──
    let reflex: &[(&str, &str)] = &[
        ("minimize", "minimize_window"),
        ("minimize window", "minimize_window"),
        ("minimise", "minimize_window"),
        ("maximize", "maximize_window"),
        ("maximize window", "maximize_window"),
        ("maximise", "maximize_window"),
        ("close window", "close_window"),
        ("close app", "close_window"),
        ("exit", "close_window"),
        ("switch window", "switch_window"),
        ("switch app", "switch_window"),
        ("alt tab", "switch_window"),
        ("snap left", "snap_left"),
        ("snap right", "snap_right"),
        ("snap window left", "snap_left"),
        ("snap window right", "snap_right"),
        ("show desktop", "open_desktop"),
        ("hide everything", "open_desktop"),
        ("desktop", "open_desktop"),
        ("take a screenshot", "screenshot"),
        ("take screenshot", "screenshot"),
        ("screenshot", "screenshot"),
        ("increase brightness", "brightness_up"),
        ("brightness up", "brightness_up"),
        ("decrease brightness", "brightness_down"),
        ("brightness down", "brightness_down"),
        ("new tab", "new_tab"),
        ("open new tab", "new_tab"),
        ("close tab", "close_tab"),
        ("close current tab", "close_tab"),
        ("reopen tab", "reopen_closed_tab"),
        ("undo close tab", "reopen_closed_tab"),
        ("duplicate tab", "duplicate_tab"),
        ("next tab", "next_tab"),
        ("previous tab", "prev_tab"),
        ("reload", "reload"),
        ("refresh", "reload"),
        ("refresh page", "reload"),
        ("reload page", "reload"),
        ("hard reload", "hard_reload"),
        ("go back", "browser_back"),
        ("back", "browser_back"),
        ("go forward", "browser_forward"),
        ("forward", "browser_forward"),
        ("address bar", "focus_address_bar"),
        ("focus address bar", "focus_address_bar"),
        ("zoom in", "zoom_in"),
        ("zoom out", "zoom_out"),
        ("reset zoom", "zoom_reset"),
        ("copy url", "copy_current_url"),
        ("copy link", "copy_current_url"),
        ("inspect", "inspect_element"),
        ("inspect element", "inspect_element"),
        ("console", "open_console"),
        ("dev tools", "open_console"),
        ("history", "show_history"),
        ("bookmarks", "show_bookmarks"),
        ("downloads", "show_downloads"),
        ("incognito", "open_incognito"),
        ("private window", "open_incognito"),
        ("play", "media_play_pause"),
        ("pause", "media_play_pause"),
        ("play pause", "media_play_pause"),
        ("next", "media_next"),
        ("next track", "media_next"),
        ("next song", "media_next"),
        ("previous", "media_previous"),
        ("previous track", "media_previous"),
        ("previous song", "media_previous"),
        ("volume up", "volume_up"),
        ("volume down", "volume_down"),
        ("mute", "mute"),
        ("unmute", "unmute"),
        ("what time is it", "get_current_time"),
        ("what's the time", "get_current_time"),
        ("what time", "get_current_time"),
        ("what date is it", "get_current_date"),
        ("what's the date", "get_current_date"),
        ("what day is it", "get_current_date"),
        ("who am i", "get_current_user"),
        ("my username", "get_current_user"),
        ("my name", "get_current_user"),
        ("what's my ip", "get_ip_address"),
        ("what is my ip", "get_ip_address"),
        ("my ip", "get_ip_address"),
        ("system health", "get_system_health"),
        ("how's my pc", "get_system_health"),
        ("battery status", "get_battery_status"),
        ("how much battery", "get_battery_status"),
        ("empty recycle bin", "empty_recycle_bin"),
        ("empty trash", "empty_recycle_bin"),
        ("open downloads", "open_downloads"),
        ("open documents", "open_documents"),
        ("open desktop", "open_desktop"),
        ("open pictures", "open_pictures"),
        ("open videos", "open_videos"),
        ("open music", "open_music"),
        ("open recent", "open_recent"),
        ("recent files", "open_recent"),
        ("open settings", "open_settings"),
        ("settings", "open_settings"),
        ("lock pc", "lock_pc"),
        ("lock my pc", "lock_pc"),
        ("lock computer", "lock_pc"),
        ("minimize all", "open_desktop"),
        ("show all windows", "switch_window"),
        ("copy", "copy"),
        ("paste", "paste"),
        ("undo", "undo"),
        ("redo", "redo"),
        ("select all", "select_all"),
        ("save", "save_file"),
        ("save file", "save_file"),
        ("bold", "text_bold"),
        ("italic", "text_italic"),
        ("go to top", "go_to_top"),
        ("scroll to top", "go_to_top"),
        ("top of page", "go_to_top"),
        ("go to bottom", "go_to_bottom"),
        ("scroll to bottom", "go_to_bottom"),
        ("page down", "page_down"),
        ("page up", "page_up"),
        ("scroll down", "scroll_down"),
        ("scroll up", "scroll_up"),
        ("fullscreen", "fullscreen"),
        ("full screen", "fullscreen"),
        ("find on page", "find_on_page"),
        ("search this page", "find_on_page"),
        ("toggle night light", "toggle_night_light"),
        ("night light", "toggle_night_light"),
        ("focus assist", "toggle_focus_assist"),
        ("open task manager", "open_task_manager"),
        ("task manager", "open_task_manager"),
        ("close window please", "close_window"),
        ("increase volume", "volume_up"),
        ("louder", "volume_up"),
        ("volume up loud", "volume_up"),
        ("decrease volume", "volume_down"),
        ("quieter", "volume_down"),
        ("volume down low", "volume_down"),
        ("mute sounds", "volume_mute"),
        ("turn off sound", "volume_mute"),
        ("stop sounds", "volume_mute"),
        ("unmute", "unmute"),
        ("copy that", "copy"),
        ("paste that", "paste"),
        ("save this", "save_file"),
        ("find", "find_on_page"),
        ("cut", "cut"),
        ("cut that", "cut"),
        ("home", "go_to_top"),
        ("end", "go_to_bottom"),
        ("bottom of page", "go_to_bottom"),
        ("lock screen", "lock_pc"),
        ("recent documents", "open_recent"),
        ("current user", "get_current_user"),
        ("who is logged in", "get_current_user"),
        ("ip address", "get_ip_address"),
        ("screen resolution", "get_screen_resolution"),
        ("check battery", "get_battery_status"),
        ("battery level", "get_battery_status"),
        ("how is my battery", "get_battery_status"),
        ("how's my battery", "get_battery_status"),
        ("current time", "get_current_time"),
        ("the time", "get_current_time"),
        ("how is the pc", "get_system_health"),
        ("cpu usage", "get_system_health"),
        ("how's the pc", "get_system_health"),
        ("pc health", "get_system_health"),
        // browser nav synonyms
        ("browser back", "browser_back"),
        ("browser forward", "browser_forward"),
        ("back a page", "browser_back"),
        ("forward a page", "browser_forward"),
        // summarize / bookmark phrasing
        ("summarize the page", "web_extract"),
        ("summarize page", "web_extract"),
        ("summarize this page", "web_extract"),
        ("bookmark this page", "show_bookmarks"),
        ("bookmark the page", "show_bookmarks"),
        ("bookmark page", "show_bookmarks"),
        // devtools console / incognito phrasing
        ("open console", "open_console"),
        ("show console", "open_console"),
        ("developer console", "open_console"),
        ("javascript console", "open_console"),
        ("open devtools", "open_console"),
        ("devtools", "open_console"),
        ("open incognito window", "open_incognito"),
        ("incognito window", "open_incognito"),
        ("incognito mode", "open_incognito"),
        ("private browsing", "open_incognito"),
        ("open private window", "open_incognito"),
        ("private window", "open_incognito"),
        // list / formatting synonyms
        ("bulleted list", "insert_bullet_list"),
        ("unordered list", "insert_bullet_list"),
        ("ordered list", "insert_numbered_list"),
        ("numbered list", "insert_numbered_list"),
        ("highlight text", "text_highlight"),
        ("highlight this", "text_highlight"),
        ("make text bold", "text_bold"),
        ("make text italic", "text_italic"),
        // indent/outdent phrasing
        ("tab in", "indent"),
        ("dedent", "outdent"),
        ("shift tab", "outdent"),
        ("tab out", "outdent"),
        // zoom phrasing
        ("normal zoom", "zoom_reset"),
        ("zoom normal", "zoom_reset"),
        ("actual size", "zoom_reset"),
        ("zoom to actual size", "zoom_reset"),
        ("make text bigger", "zoom_in"),
        ("make text smaller", "zoom_out"),
        ("bigger text", "zoom_in"),
        ("smaller text", "zoom_out"),
        // redo phrasing
        ("do that again", "redo"),
        ("repeat that", "redo"),
        ("do it again", "redo"),
        ("never mind that", "undo"),
        // system status / inventory phrasing
        ("pc status", "get_system_health"),
        ("computer status", "get_system_health"),
        ("open recent files", "open_recent"),
        ("show recent files", "open_recent"),
        ("recent documents", "open_recent"),
        ("start task manager", "open_task_manager"),
        ("launch task manager", "open_task_manager"),
        ("open control panel", "open_settings"),
        ("control panel", "open_settings"),
        ("open photos app", "open_pictures"),
        ("photos app", "open_pictures"),
        ("start a break", "break_timer"),
        ("start break", "break_timer"),
        ("begin a break", "break_timer"),
        ("break reminder", "break_timer"),
        ("remind me to take a break", "break_timer"),
    ];

    // Reflexes that carry extra op data (apps, hotkey keys, settings pages).
    let reflex_ex: &[(&str, &str, &[(&str, &str)])] = &[
        (
            "display settings",
            "launch_app",
            &[("app", "ms-settings:display")],
        ),
        (
            "open display settings",
            "launch_app",
            &[("app", "ms-settings:display")],
        ),
        (
            "sound settings",
            "launch_app",
            &[("app", "ms-settings:sound")],
        ),
        (
            "open sound settings",
            "launch_app",
            &[("app", "ms-settings:sound")],
        ),
        ("quiet hours", "toggle_focus_assist", &[]),
        ("quiet mode", "toggle_focus_assist", &[]),
        (
            "wifi settings",
            "launch_app",
            &[("app", "ms-settings:network-wifi")],
        ),
        (
            "bluetooth settings",
            "launch_app",
            &[("app", "ms-settings:bluetooth")],
        ),
        ("system info", "open_settings", &[("page", "about")]),
        ("control panel", "open_settings", &[]),
        ("device manager", "launch_app", &[("app", "devmgmt.msc")]),
        ("registry editor", "launch_app", &[("app", "regedit")]),
        ("disk cleanup", "launch_app", &[("app", "cleanmgr")]),
        ("resource monitor", "launch_app", &[("app", "resmon")]),
        (
            "system properties",
            "launch_app",
            &[("app", "control"), ("args", "sysdm.cpl")],
        ),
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
        (
            "projector",
            "launch_app",
            &[("app", "Windows mobility center")],
        ),
        (
            "second screen",
            "launch_app",
            &[("app", "Windows mobility center")],
        ),
        (
            "connect display",
            "launch_app",
            &[("app", "ms-settings:connectabledevices:devicediscovery")],
        ),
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
                    d.insert(
                        "keys".into(),
                        serde_json::json!(v.split(',').collect::<Vec<_>>()),
                    );
                } else {
                    d.insert((*k).into(), (*v).into());
                }
            }
            return vec![op(operation, "", d, 0.97, raw)];
        }
    }

    // speed-dial URLs
    let speed_dial: &[(&str, &str)] = &[
        ("open youtube", "https://youtube.com"),
        ("open google", "https://google.com"),
        ("open amazon", "https://amazon.com"),
        ("open netflix", "https://netflix.com"),
        ("open facebook", "https://facebook.com"),
        ("open instagram", "https://instagram.com"),
        ("open reddit", "https://reddit.com"),
        ("open twitter", "https://twitter.com"),
        ("open x", "https://twitter.com"),
        ("open github", "https://github.com"),
        ("open chatgpt", "https://chat.openai.com"),
        ("open linkedin", "https://linkedin.com"),
        ("open wikipedia", "https://wikipedia.org"),
        ("open maps", "https://maps.google.com"),
        ("open gmail", "https://gmail.com"),
        ("open outlook", "https://outlook.com"),
        ("open discord web", "https://discord.com/app"),
        ("open spotify web", "https://open.spotify.com"),
        ("open twitch", "https://twitch.tv"),
        ("open stackoverflow", "https://stackoverflow.com"),
        ("open medium", "https://medium.com"),
        ("open quora", "https://quora.com"),
        ("open pinterest", "https://pinterest.com"),
        ("open ebay", "https://ebay.com"),
        ("open walmart", "https://walmart.com"),
        ("open apple", "https://apple.com"),
        ("open microsoft", "https://microsoft.com"),
        ("open yahoo", "https://yahoo.com"),
        ("open bing", "https://bing.com"),
        ("open duckduckgo", "https://duckduckgo.com"),
        ("open drive", "https://drive.google.com"),
        ("open google drive", "https://drive.google.com"),
        ("open meet", "https://meet.google.com"),
        ("open google meet", "https://meet.google.com"),
        ("open photos web", "https://photos.google.com"),
        ("open deepseek", "https://chat.deepseek.com"),
        ("open canva", "https://canva.com"),
        ("open grok", "https://x.com/i/grok"),
        ("open suno", "https://suno.com"),
        ("open notebook lm", "https://notebooklm.google.com"),
        ("open notebooklm", "https://notebooklm.google.com"),
        ("open eleven labs", "https://elevenlabs.io"),
        ("open hugging face", "https://huggingface.co"),
        ("open grammarly", "https://grammarly.com"),
        ("open replit", "https://replit.com"),
        ("open cursor", "https://cursor.sh"),
        ("open google maps", "https://maps.google.com"),
        ("open google news", "https://news.google.com"),
        ("open google translate", "https://translate.google.com"),
        ("open google calendar", "https://calendar.google.com"),
        ("open google docs", "https://docs.google.com"),
        ("open google sheets", "https://sheets.google.com"),
        ("open google slides", "https://slides.google.com"),
        ("open yahoo mail", "https://mail.yahoo.com"),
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

    // ── rename (Explorer selection) + guarded verbs ──
    // Mirrors planner.py's rename_dual/rename_single/guarded, plus natural
    // variants ("name this file X", "remove/erase X"). Runs before the
    // generic app-launch fallbacks so "run command X" isn't eaten by `run`.
    if let Some(c) = caps(
        &re(r"(?i)^(?:rename|name)\s+(.+?)\s+(?:to|as|into)\s+(.+)$"),
        &t,
    ) {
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
    if let Some(c) = caps(
        &re(r"(?i)^(?:rename|name)\s+(?:this|it|the selected item)?\s*(?:to|as|into)\s+(.+)$"),
        &t,
    ) {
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
    // "name this file taxes2026" / "rename it report" (no to/as/into)
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:rename|name)\s+(?:the selected item|this file|the file|that file|this|it)\s+(.+)$",
        ),
        &t,
    ) {
        if c.len() >= 2 {
            let new_name = c[1].trim_matches(|ch| ch == '.' || ch == ' ').to_string();
            if !new_name.is_empty() {
                let mut d = OpData::new();
                d.insert("operation".into(), "rename_file".into());
                d.insert("new_name".into(), new_name.clone().into());
                d.insert("safety_level".into(), "confirm".into());
                d.insert("requires_confirmation".into(), true.into());
                return vec![op("rename_file", &new_name, d, 0.94, raw)];
            }
        }
    }
    if let Some(c) = caps(
        &re(r"(?i)^(delete|remove|erase|kill|taskkill|run\s+command|install)\s+(.+)$"),
        &t,
    ) {
        if c.len() >= 3 {
            let verb = c[1].to_lowercase();
            let target = c[2].trim().to_string();
            let operation: &str = match verb.as_str() {
                "run command" => "shell",
                "remove" | "erase" => "delete",
                "taskkill" => "kill",
                _ => verb.as_str(),
            };
            let safety = if matches!(operation, "shell" | "install") {
                "forbidden"
            } else {
                "confirm"
            };
            let mut d = OpData::new();
            d.insert("operation".into(), operation.into());
            d.insert("target".into(), target.clone().into());
            d.insert("safety_level".into(), safety.into());
            d.insert("requires_confirmation".into(), (safety == "confirm").into());
            return vec![op(operation, &target, d, 0.9, raw)];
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
    // open/launch <app> — generous verb set for natural phrasing
    if let Some(c) = caps(
        &re(
            r"(?i)^(?:open|launch|start|run|fire\s+up|boot\s+up|spin\s+up|pull\s+up|bring\s+up|activate|open\s+up|fire|boot|start\s+up|load)\s+(?:the\s+|my\s+|a\s+|an\s+)?(.+?)(?:\s+(?:app|application|program))?$",
        ),
        &t,
    ) {
        if c.len() >= 2 {
            let app = clean_app(&c[1]);
            if app.contains('.')
                && !app.ends_with(' ')
                && (app.contains("http")
                    || app.contains("www")
                    || app.split('.').count() >= 2 && !COMMON_APPS.contains(&app.as_str()))
            {
                let url = if app.starts_with("http") {
                    app.clone()
                } else {
                    format!("https://{app}")
                };
                let mut d = OpData::new();
                d.insert("url".into(), url.into());
                return vec![op("launch_app", &app, d, 0.96, raw)];
            }
            if COMMON_APPS.contains(&app.as_str()) || app_target(&app) != app {
                let mut d = OpData::new();
                d.insert("operation".into(), "launch_app".into());
                d.insert("app".into(), app_target(&app).into());
                return vec![op("launch_app", &app, d, 0.96, raw)];
            }
            // unknown → google search like Python
            return vec![web_task(
                raw,
                format!("search for {app} on google"),
                OpData::new(),
            )];
        }
    }
    // "what time/date" covered by reflex; generic "open X folder/file"
    if let Some(c) = caps(
        &re(r"(?i)^(?:open|show|launch)\s+(.+?)\s+(folder|directory)$"),
        &t,
    ) {
        if c.len() >= 3 {
            let path = format!("shell:mydocuments\\{}", c[1]);
            let mut d = OpData::new();
            d.insert("path".into(), path.into());
            return vec![op("open_file", &c[1], d, 0.9, raw)];
        }
    }
    // desktop app control
    if let Some(_c) = caps(&re(r"(?i)^desktop\s+(.+)$"), &t) {
        let mut d = OpData::new();
        d.insert("operation".into(), "desktop_status".into());
        return vec![op("desktop_status", "", d, 0.9, raw)];
    }
    // "in <app>, click/type X" desktop phrasing (comma optional)
    if let Some(c) = caps(
        &re(r"(?i)^in\s+(.+?)\s*,?\s*(?:click|press|tap)\s+(.+)$"),
        &t,
    ) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "desktop_click".into());
            d.insert("app".into(), c[1].clone().into());
            d.insert("target".into(), c[2].clone().into());
            return vec![op("desktop_click", "", d, 0.92, raw)];
        }
    }
    if let Some(c) = caps(
        &re(r#"(?i)^in\s+(.+?)\s*,?\s*type\s+[\"']?(.+?)[\"']?$"#),
        &t,
    ) {
        if c.len() >= 3 {
            let mut d = OpData::new();
            d.insert("operation".into(), "desktop_type".into());
            d.insert("app".into(), c[1].clone().into());
            d.insert("text".into(), c[2].clone().into());
            return vec![op("desktop_type", "", d, 0.92, raw)];
        }
    }
    // screenshot variants
    if caps(&re(r"(?i)screenshot"), &t).is_some() {
        let mut d = OpData::new();
        d.insert("operation".into(), "screenshot".into());
        return vec![op("screenshot", "", d, 0.95, raw)];
    }
    // "save it" / "save" → ctrl+s
    if matches!(t.as_str(), "save it" | "save" | "save that") {
        let mut d = OpData::new();
        d.insert("operation".into(), "save_file".into());
        d.insert("safety_level".into(), "safe".into());
        return vec![op("save_file", "", d, 0.90, raw)];
    }

    // "copy everything" implies select-all then copy.
    if caps(&re(r"(?i)^copy\s+(everything|all|the\s+text|it)$"), &t).is_some() {
        let mut d1 = OpData::new();
        d1.insert("operation".into(), "select_all".into());
        let mut d2 = OpData::new();
        d2.insert("operation".into(), "copy".into());
        return vec![
            op("select_all", "", d1, 0.90, raw),
            op("copy", "", d2, 0.90, raw),
        ];
    }

    // dictate/type raw text into focused window
    if let Some(c) = caps(&re(r#"(?i)^(?:type|enter|write)\s+["']?(.+?)["']?$"#), &t) {
        if c.len() >= 2 && c[1].chars().count() > 1 {
            let mut d = OpData::new();
            d.insert("operation".into(), "type".into());
            d.insert("text".into(), c[1].clone().into());
            return vec![op("type", "", d, 0.90, raw)];
        }
    }

    // ── arithmetic → web search ──
    // "multiply 12 by 8", "what is 12 times 8", "calculate 5 plus 3".
    // Normalized to a "what is ..." Google query — the answer card shows the
    // result. Anchored patterns only, so dictated text is unaffected.
    {
        // "what is 20 percent of 50" — Google answers percent-of directly.
        let percent = re(
            r"(?i)^(?:(?:what\s+is|what's|whats|calculate|compute)\s+)?(\d+(?:\.\d+)?)\s*percent\s+of\s+(\d+(?:\.\d+)?)$",
        );
        if let Some(c) = caps(&percent, &t) {
            if c.len() >= 3 {
                let q = format!("what is {} percent of {}", c[1], c[2]);
                return vec![web_task(raw, format!("search for {q}"), OpData::new())];
            }
        }
        let infix = re(
            r"(?i)^(?:(?:what\s+is|what's|whats|calculate|compute|solve|how\s+much\s+is)\s+)?(\d+(?:\.\d+)?)\s*(\*\*?|times|multiplied\s+by|\+|plus|minus|added\s+to|divided\s+by|/|over)\s*(\d+(?:\.\d+)?)$",
        );
        if let Some(c) = caps(&infix, &t) {
            if c.len() >= 4 {
                let op_l = c[2].to_lowercase();
                let word = match op_l.as_str() {
                    "*" | "**" | "times" | "multiplied by" => "times",
                    "+" | "plus" | "added to" => "plus",
                    "-" | "minus" => "minus",
                    "/" | "divided by" | "over" => "divided by",
                    other => other,
                };
                let q = format!("what is {} {} {}", c[1], word, c[3]);
                return vec![web_task(raw, format!("search for {q}"), OpData::new())];
            }
        }
        let prefix = re(
            r"(?i)^(multiply|divide|add|subtract)\s+(\d+(?:\.\d+)?)\s+(?:by|and|from)\s+(\d+(?:\.\d+)?)$",
        );
        if let Some(c) = caps(&prefix, &t) {
            if c.len() >= 4 {
                let q = match c[1].to_lowercase().as_str() {
                    "multiply" => format!("what is {} times {}", c[2], c[3]),
                    "divide" => format!("what is {} divided by {}", c[2], c[3]),
                    "add" => format!("what is {} plus {}", c[2], c[3]),
                    "subtract" => format!("what is {} minus {}", c[3], c[2]),
                    _ => unreachable!(),
                };
                return vec![web_task(raw, format!("search for {q}"), OpData::new())];
            }
        }
    }

    // plain web search ("search for X" / "search X")
    if let Some(c) = caps(&re(r"(?i)^search\s+(?:for\s+)?(.+)$"), &t) {
        if c.len() >= 2 {
            let q = c[1].trim();
            if !q.is_empty() {
                let mut d = OpData::new();
                d.insert("operation".into(), "web_task".into());
                d.insert("goal".into(), format!("search for {q} on google").into());
                d.insert("query".into(), q.into());
                d.insert("safety_level".into(), "safe".into());
                return vec![op("web_task", "", d, 0.93, raw)];
            }
        }
    }

    // ── live-web questions → web_task ──
    // Questions about weather, traffic, shopping, prices, recommendations etc.
    // need current web data — route them to a browser search instead of chat.
    // Runs last so every specific handler above wins first.
    {
        const Q_PREFIX: &[&str] = &[
            "what",
            "what's",
            "whats",
            "how",
            "how's",
            "hows",
            "is",
            "are",
            "will",
            "would",
            "should",
            "do",
            "does",
            "did",
            "who",
            "whom",
            "whose",
            "when",
            "where",
            "which",
            "can",
            "could",
            "shall",
            "may",
            "might",
            "check",
            "track",
            "find",
            "search",
            "latest",
            "look up",
            "look for",
            "show",
            "get",
            "give me",
            "tell me",
            "recommend",
            "suggest",
            "book",
            "order",
            "buy",
            "add",
            "put",
            "update",
            "read",
            "navigate",
        ];
        const WEB_TOPIC: &[&str] = &[
            "weather",
            "rain",
            "snow",
            "forecast",
            "temperature",
            "traffic",
            "directions",
            "route",
            "navigate",
            "flight",
            "flights",
            "hotel",
            "airbnb",
            "uber",
            "lyft",
            "order",
            "takeout",
            "delivery",
            "pizza",
            "buy",
            "purchase",
            "cart",
            "checkout",
            "amazon",
            "ebay",
            "package",
            "track",
            "shipment",
            "recommend",
            "suggest",
            "movie",
            "netflix",
            "hulu",
            "disney",
            "series",
            "watch",
            "restaurant",
            "near me",
            "score",
            "match",
            "game",
            "stock",
            "share price",
            "bitcoin",
            "crypto",
            "news",
            "headline",
            "jacket",
            "coat",
            "umbrella",
            "get to",
            "headlines",
            "gas price",
            "oil price",
            "exchange rate",
            "forex",
        ];
        // Unambiguous topic words work without a question prefix
        // ("weather in paris", "bitcoin price", "navigate home").
        const BARE_TOPIC: &[&str] = &[
            "weather",
            "forecast",
            "traffic",
            "directions",
            "navigate",
            "bitcoin",
            "crypto",
            "temperature",
            "route to",
            "stock price",
            "gas price",
            "oil price",
        ];
        let has_prefix = Q_PREFIX
            .iter()
            .any(|p| t == *p || t.starts_with(&format!("{p} ")));
        let has_topic = WEB_TOPIC.iter().any(|w| t.contains(w));
        let has_bare = BARE_TOPIC.iter().any(|w| t.contains(w));
        if (has_prefix && has_topic) || has_bare {
            return vec![web_task(
                raw,
                format!("search for {t} on google"),
                OpData::new(),
            )];
        }
    }

    vec![]
}
