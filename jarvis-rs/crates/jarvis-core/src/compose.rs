//! Deterministic composition for multi-step commands.
//!
//! The LLM is bad at reliably emitting multi-step plans (it often returns only
//! the first op). Common "open <app> and <do something>" and "<do X> and
//! <do Y>" sequences are decomposed here, then each half goes through the
//! normal fast/intent/LLM pipeline. A wait is inserted after focus-changing
//! steps before focus-dependent actions so typing doesn't land in the
//! previously focused window.

use crate::op::Op;
use crate::plan_plain;

/// Try to plan a compound command. Returns `None` when the text is not a
/// clear multi-action sequence (or any part fails to plan to a non-chat op).
pub fn plan_composed(text: &str) -> Option<Vec<Op>> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }

    for parts in compound_splits(t) {
        let mut plans = Vec::with_capacity(parts.len());
        let mut ok = true;
        for p in &parts {
            let ops = plan_plain(p);
            if ops.is_empty() || has_chat(&ops) {
                ok = false;
                break;
            }
            plans.push(ops);
        }
        if !ok {
            continue;
        }
        if skip_compose(&plans[0][0], parts.last().map(String::as_str).unwrap_or("")) {
            continue;
        }

        let mut ops: Vec<Op> = Vec::new();
        for (i, step) in plans.iter().enumerate() {
            let mut step_ops = step.clone();
            if i > 0 {
                let prev_last = plans[i - 1].last();
                let prev_app = prev_last
                    .filter(|o| o.operation() == "launch_app")
                    .and_then(|o| o.get_str("app"));
                // Bind a type to the app launched in the previous step so it
                // cannot fall through to whatever window is focused later.
                if step_ops.first().map(|o| o.operation()).as_deref() == Some("type") {
                    if let Some(app) = prev_app {
                        if let Some(t) = step_ops.first_mut() {
                            t.data.insert("app".into(), app.into());
                        }
                    }
                }
                if let Some(prev) = ops.last() {
                    if let Some(secs) = wait_seconds(prev, &step_ops[0]) {
                        ops.push(crate::validate::wait_op(secs, t));
                    }
                }
                // "open youtube and search for X" should search YouTube, not
                // Google — bind the site launched in the previous step.
                if let Some(site) = prev_last.and_then(search_site_for_launch) {
                    if let Some(t) = step_ops.first_mut() {
                        if t.operation() == "web_task" {
                            let goal = t
                                .data
                                .get("goal")
                                .and_then(|g| g.as_str())
                                .unwrap_or("")
                                .to_string();
                            let gl = goal.to_lowercase();
                            if gl.starts_with("search for ") && !gl.contains(" on ") {
                                t.data
                                    .insert("goal".into(), format!("{goal} on {site}").into());
                            }
                        }
                    }
                }
            }
            ops.extend(step_ops);
        }

        // "open youtube and search for X" collapses to a single web_task:
        // launch_app would open the site's homepage in the default browser
        // while the search runs in the controlled tab — drop the redundant
        // launch when both target the same site.
        let mut i = 0;
        while i + 1 < ops.len() {
            let launch_site = search_site_for_launch(&ops[i]);
            let search_site = web_task_search_site(&ops[i + 1]);
            if launch_site.is_some() && launch_site == search_site.as_deref() {
                ops.remove(i);
            } else {
                i += 1;
            }
        }

        if std::env::var_os("JARVIS_PLAN_DEBUG").is_some() {
            eprintln!(
                "[compose] {:?} -> {}",
                parts,
                ops.iter()
                    .map(|o| o.operation())
                    .collect::<Vec<_>>()
                    .join("|")
            );
        }
        return Some(ops);
    }
    None
}

/// All plausible splits: the full split first, then single splits at each
/// separator. Trying the full split first handles 3-step commands; falling
/// back to 2-part splits keeps "type hi and bye" as one text string.
fn compound_splits(text: &str) -> Vec<Vec<String>> {
    let re = regex::Regex::new(r"(?i)\s+(?:and|then)\s+").unwrap();
    let matches: Vec<(usize, usize)> = re.find_iter(text).map(|m| (m.start(), m.end())).collect();
    if matches.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let full = split_by(text, &matches);
    if full.len() >= 2 && full.iter().all(|p| looks_like_action(p)) {
        out.push(full);
    }

    for (s, e) in &matches {
        let head = text[..*s].trim();
        let tail = text[*e..].trim();
        if head.is_empty() || tail.is_empty() {
            continue;
        }
        let two = vec![head.to_string(), tail.to_string()];
        if !out
            .iter()
            .any(|p| p.len() == 2 && p[0] == two[0] && p[1] == two[1])
        {
            if looks_like_action(head) && looks_like_action(tail) {
                out.push(two);
            }
        }
    }
    out
}

fn split_by(text: &str, matches: &[(usize, usize)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    for (s, e) in matches {
        out.push(text[last..*s].trim().to_string());
        last = *e;
    }
    out.push(text[last..].trim().to_string());
    out
}

fn looks_like_action(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    if t.len() < 3 {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "open ",
        "launch ",
        "start ",
        "go to ",
        "visit ",
        "navigate to ",
        "type ",
        "dictate ",
        "write ",
        "enter ",
        "spell ",
        "close ",
        "minimize ",
        "maximize ",
        "switch ",
        "snap ",
        "fullscreen",
        "search ",
        "google ",
        "look up ",
        "find ",
        "click ",
        "press ",
        "tap ",
        "select ",
        "save ",
        "pause ",
        "play ",
        "next ",
        "previous ",
        "volume ",
        "mute ",
        "unmute ",
        "turn ",
        "switch ",
        "set ",
        "make ",
        "adjust ",
        "increase ",
        "decrease ",
        "lower ",
        "raise ",
        "dim ",
        "brighten ",
        "bring ",
        "pump ",
        "crank ",
        "copy ",
        "paste ",
        "cut ",
        "screenshot ",
        "multiply ",
        "divide ",
        "add ",
        "subtract ",
        "calculate ",
        "compute ",
    ];
    PREFIXES.iter().any(|p| t.starts_with(p))
}

fn has_chat(ops: &[Op]) -> bool {
    ops.iter()
        .any(|o| matches!(o.operation().as_str(), "chat" | "chat_reflex"))
}

/// A few phrases are one intent, not a sequence: a site search plus "play
/// the first video" should stay one web_task, and "screenshot ... and save
/// it to desktop" would save to the wrong location with the generic save op.
fn skip_compose(head: &Op, tail: &str) -> bool {
    let tail = tail.to_lowercase();
    match head.operation().as_str() {
        "web_task" if tail.contains("play the first") || tail.contains("watch ") => true,
        "screenshot" if tail.contains("save it to desktop") => true,
        _ => false,
    }
}

/// Site named by a web_task "search for Q on SITE" goal, lowercased.
fn web_task_search_site(op: &Op) -> Option<String> {
    if op.operation() != "web_task" {
        return None;
    }
    let goal = op.get_str("goal").unwrap_or_default().to_lowercase();
    goal.strip_prefix("search for ")
        .and_then(|rest| rest.rsplit_once(" on ").map(|(_, site)| site.to_string()))
}

/// Map a launch_app op to the search site it opens, when it is one of the
/// sites `web::search_url` knows how to search.
fn search_site_for_launch(op: &Op) -> Option<&'static str> {
    if op.operation() != "launch_app" {
        return None;
    }
    let app = op.get_str("app").unwrap_or_default().to_lowercase();
    let url = op.get_str("url").unwrap_or_default().to_lowercase();
    let s = format!("{app} {url}");
    let site = if s.contains("youtube") {
        "youtube"
    } else if s.contains("github") {
        "github"
    } else if s.contains("reddit") {
        "reddit"
    } else if s.contains("amazon") {
        "amazon"
    } else if s.contains("twitter") || s.contains("x.com") {
        "twitter"
    } else if s.contains("spotify") {
        "spotify"
    } else if s.contains("netflix") {
        "netflix"
    } else if s.contains("mail.google") {
        "gmail"
    } else if s.contains("drive.google") {
        "drive"
    } else if s.contains("news.google") {
        "news"
    } else if s.contains("translate.google") {
        "translate"
    } else if url.contains("maps") {
        "maps"
    } else if s.contains("google") {
        "google"
    } else {
        return None;
    };
    Some(site)
}

/// Insert a focus wait when the previous step changes focus and the next
/// step operates on the focused window.
fn wait_seconds(prev: &Op, next: &Op) -> Option<f64> {
    let focus_change = matches!(
        prev.operation().as_str(),
        "launch_app" | "close_window" | "switch_window" | "minimize_window" | "maximize_window"
    );
    let focus_dependent = matches!(
        next.operation().as_str(),
        "type"
            | "click"
            | "press"
            | "hotkey"
            | "find_on_page"
            | "copy"
            | "paste"
            | "desktop_type"
            | "desktop_click"
            | "desktop_press"
            | "desktop_task"
            | "web_click"
            | "web_type"
            | "web_fill"
            | "close_window"
            | "switch_window"
    );
    if focus_change && focus_dependent {
        Some(if prev.operation() == "launch_app" {
            1.5
        } else {
            0.8
        })
    } else {
        None
    }
}
