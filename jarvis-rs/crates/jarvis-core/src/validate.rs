//! Strict validation for planner output.
//!
//! The LLM is allowed to propose any JSON, but only operations the executor
//! actually implements may run. Unknown operations, missing parameters, and
//! forbidden/safety violations are rejected before execution; the planner can
//! then retry once with a correction prompt instead of emitting a partial plan.

use crate::op::{Op, OpData};
use serde_json::Value;

/// Operations the PC executor implements (see exec/mod.rs dispatch).
/// "shell" is listed but rejected below; it is never allowed.
const KNOWN: &[&str] = &[
    "type",
    "press",
    "hotkey",
    "wait",
    "launch_app",
    "open_file",
    "copy",
    "paste",
    "close_tab",
    "close_window",
    "switch_window",
    "minimize_window",
    "maximize_window",
    "snap_left",
    "snap_right",
    "new_tab",
    "reopen_closed_tab",
    "duplicate_tab",
    "next_tab",
    "prev_tab",
    "reload",
    "hard_reload",
    "browser_back",
    "browser_forward",
    "focus_address_bar",
    "zoom_in",
    "zoom_out",
    "zoom_reset",
    "inspect_element",
    "open_console",
    "show_history",
    "show_bookmarks",
    "show_downloads",
    "open_incognito",
    "undo",
    "redo",
    "select_all",
    "save_file",
    "text_bold",
    "text_italic",
    "text_underline",
    "cut",
    "indent",
    "outdent",
    "open_task_manager",
    "lock_pc",
    "scroll_down",
    "page_down",
    "scroll_up",
    "page_up",
    "go_to_top",
    "go_to_bottom",
    "fullscreen",
    "find_on_page",
    "copy_current_url",
    "volume_up",
    "volume_down",
    "mute",
    "unmute",
    "volume_mute",
    "media_play_pause",
    "media_next",
    "media_previous",
    "media_play",
    "media_pause",
    "open_desktop",
    "open_downloads",
    "open_documents",
    "open_pictures",
    "open_videos",
    "open_music",
    "open_recent",
    "open_settings",
    "get_battery_status",
    "get_current_time",
    "get_current_date",
    "get_current_user",
    "get_ip_address",
    "get_screen_resolution",
    "get_system_health",
    "empty_recycle_bin",
    "toggle_night_light",
    "toggle_focus_assist",
    "break_timer",
    "brightness_up",
    "brightness_down",
    "delete",
    "kill",
    "rename_file",
    "close_app",
    "text_strikethrough",
    "text_highlight",
    "insert_bullet_list",
    "insert_numbered_list",
    "screenshot",
    "find_file",
    "search_memory",
    "chat_reflex",
    "dictation_mode",
    "reminder",
    "chat",
    "desktop_status",
    "desktop_list_apps",
    "desktop_task",
    "desktop_click",
    "click_in_app",
    "desktop_type",
    "desktop_set",
    "desktop_press",
    "desktop_launch",
    "web_status",
    "web_state",
    "web_extract",
    "web_read",
    "web_eval",
    "web_keys",
    "web_scroll",
    "web_back",
    "web_forward",
    "web_reload",
    "web_screenshot",
    "web_wait",
    "web_find",
    "web_click",
    "web_type",
    "web_fill",
    "web_select",
    "web_check",
    "web_uncheck",
    "web_hover",
    "web_upload",
    "web_tab",
    "web_task",
    "web_navigate",
    "web_goto",
    "reach_status",
    "reach_transcribe",
    "reach_video_info",
    "reach_subtitles",
    "reach_read_url",
    "reach_bili_search",
    "hex_status",
    "hex_dictation",
    "hex_meetings",
    "agent_task",
    "remember",
];

/// Operation aliases. "open_app" is an LLM intent, not an executor operation;
/// the old bug was the model echoing it into `data.operation`.
const ALIASES: &[(&str, &str)] = &[
    ("open_app", "launch_app"),
    ("type_text", "type"),
    ("open_url", "web_navigate"),
    ("search", "web_task"),
];

/// Short list injected into the LLM correction prompt.
pub const VALID_OPS_SUMMARY: &str = "launch_app, open_file, type, press, hotkey, wait, close_tab, close_window, switch_window, minimize_window, maximize_window, snap_left, snap_right, new_tab, reopen_closed_tab, duplicate_tab, next_tab, prev_tab, reload, hard_reload, browser_back, browser_forward, focus_address_bar, zoom_in, zoom_out, zoom_reset, inspect_element, open_console, show_history, show_bookmarks, show_downloads, open_incognito, undo, redo, select_all, save_file, text_bold, text_italic, text_underline, cut, indent, outdent, open_task_manager, lock_pc, scroll_down, page_down, scroll_up, page_up, go_to_top, go_to_bottom, fullscreen, find_on_page, copy_current_url, volume_up, volume_down, mute, unmute, volume_mute, media_play_pause, media_next, media_previous, media_play, media_pause, open_desktop, open_downloads, open_documents, open_pictures, open_videos, open_music, open_recent, open_settings, get_battery_status, get_current_time, get_current_date, get_current_user, get_ip_address, get_screen_resolution, get_system_health, empty_recycle_bin, toggle_night_light, toggle_focus_assist, break_timer, brightness_up, brightness_down, delete, kill, rename_file, close_app, text_strikethrough, text_highlight, insert_bullet_list, insert_numbered_list, screenshot, find_file, search_memory, chat_reflex, dictation_mode, reminder, chat, desktop_status, desktop_list_apps, desktop_task, desktop_click, click_in_app, desktop_type, desktop_set, desktop_press, desktop_launch, web_status, web_state, web_extract, web_read, web_eval, web_keys, web_scroll, web_back, web_forward, web_reload, web_screenshot, web_wait, web_find, web_click, web_type, web_fill, web_select, web_check, web_hover, web_upload, web_tab, web_task, web_navigate, web_goto, reach_status, reach_transcribe, reach_video_info, reach_subtitles, reach_read_url, reach_bili_search, hex_status, hex_dictation, hex_meetings, agent_task, remember";

/// Validate (and normalize) a plan. Returns the cleaned ops or the first
/// rejection reason. Never returns an unknown operation.
pub fn validate_ops(ops: &[Op]) -> Result<Vec<Op>, String> {
    let mut out = Vec::with_capacity(ops.len());
    for (i, op) in ops.iter().enumerate() {
        let mut op = op.clone();
        let mut operation = op.operation();

        if let Some((_, canonical)) = ALIASES.iter().find(|(from, _)| *from == operation) {
            operation = canonical.to_string();
            op.data
                .insert("operation".into(), Value::String(operation.clone()));
        }

        // browser_action is an intent with an action field, not an executor op.
        if operation == "browser_action" {
            let action = op.get_str("action").unwrap_or_default();
            match action.as_str() {
                "search" => {
                    let q = op.get_str("query").unwrap_or_default();
                    let site = op.get_str("site").unwrap_or_default();
                    if q.trim().is_empty() {
                        return Err(format!("op {i}: web search requires a query"));
                    }
                    let goal = if site.trim().is_empty() {
                        format!("search for {q}")
                    } else {
                        format!("search for {q} on {site}")
                    };
                    op.data
                        .insert("operation".into(), Value::String("web_task".into()));
                    op.data.insert("goal".into(), Value::String(goal));
                    operation = "web_task".into();
                }
                "navigate" => {
                    let url = op
                        .get_str("url")
                        .or_else(|| op.get_str("target"))
                        .unwrap_or_default();
                    if url.trim().is_empty() {
                        return Err(format!("op {i}: navigate requires a url"));
                    }
                    op.data
                        .insert("operation".into(), Value::String("web_navigate".into()));
                    op.data.insert("url".into(), Value::String(url.clone()));
                    operation = "web_navigate".into();
                }
                _ => {
                    return Err(format!(
                        "op {i}: browser_action requires action \"search\" or \"navigate\""
                    ))
                }
            }
        }

        // Intent-only open_app (no data.operation): normalize to launch_app.
        if op.intent_type == "open_app" && !op.data.contains_key("operation") {
            op.data
                .insert("operation".into(), Value::String("launch_app".into()));
            operation = "launch_app".into();
            if op.get_str("app").map_or(true, |s| s.trim().is_empty()) {
                if let Some(t) = op.get_str("target") {
                    if !t.trim().is_empty() {
                        op.data.insert("app".into(), Value::String(t));
                    }
                }
            }
        }

        if operation == "shell" {
            return Err(format!("op {i}: shell is forbidden"));
        }
        if !KNOWN.contains(&operation.as_str()) {
            return Err(format!("op {i}: unknown operation '{operation}'"));
        }

        // Destructive ops need the confirm policy; the spoken command is the
        // confirmation, so fill it in when the model omitted it.
        if matches!(operation.as_str(), "delete" | "kill" | "rename_file") {
            if op.safety() == "forbidden" {
                return Err(format!("op {i}: destructive operation cannot be forbidden"));
            }
            if op.safety() != "confirm" {
                op.data
                    .insert("safety_level".into(), Value::String("confirm".into()));
            }
        }

        check_required(&operation, &op, i)?;
        out.push(op);
    }
    Ok(out)
}

fn has_str(op: &Op, keys: &[&str]) -> bool {
    keys.iter()
        .any(|k| op.get_str(k).map_or(false, |s| !s.trim().is_empty()))
}

fn has_array(op: &Op, key: &str) -> bool {
    op.data
        .get(key)
        .and_then(|v| v.as_array())
        .map_or(false, |a| !a.is_empty())
}

fn check_required(operation: &str, op: &Op, i: usize) -> Result<(), String> {
    let ok = match operation {
        "type" => has_str(op, &["text", "target"]),
        "press" => has_str(op, &["key", "target"]),
        "hotkey" => has_array(op, "keys"),
        "launch_app" => has_str(op, &["app", "url"]) || !op.target.trim().is_empty(),
        "open_file" | "find_file" => has_str(op, &["path", "query", "target"]),
        "delete" | "kill" => has_str(op, &["path", "file", "process", "app", "target"]),
        "rename_file" => has_str(op, &["new_name", "target"]),
        "web_navigate" | "web_goto" => has_str(op, &["url", "target"]),
        "web_task" => has_str(op, &["goal", "target", "query"]) || !op.target.trim().is_empty(),
        "web_click" | "web_type" | "web_fill" | "web_select" | "web_check" | "web_uncheck"
        | "web_hover" | "web_upload" => has_str(
            op,
            &[
                "target", "text", "value", "selector", "name", "option", "index",
            ],
        ),
        "web_find" => has_str(op, &["query", "selector"]),
        "web_keys" => has_str(op, &["key"]),
        "reach_transcribe" => has_str(op, &["source", "target"]),
        "reach_video_info" | "reach_subtitles" | "reach_read_url" | "reach_bili_search" => {
            has_str(op, &["query", "url", "source", "target"])
        }
        "desktop_task" => has_str(op, &["app", "goal", "task", "target"]),
        "agent_task" => has_str(op, &["goal", "task", "target"]),
        "remember" => has_str(op, &["text", "target"]),
        "desktop_type" => has_str(op, &["app", "text", "target"]),
        "desktop_click" | "click_in_app" => has_str(op, &["app", "target", "name"]),
        "desktop_set" | "desktop_press" => has_str(op, &["app", "target", "value", "key"]),
        "desktop_launch" => has_str(op, &["app", "target"]),
        "reminder" => has_str(op, &["text", "target"]),
        _ => true,
    };

    if ok {
        Ok(())
    } else {
        Err(format!(
            "op {i} ({operation}): {}",
            match operation {
                "type" => "type requires non-empty text",
                "press" => "press requires a key",
                "hotkey" => "hotkey requires a keys array",
                "launch_app" => "launch_app requires app or url",
                "delete" | "kill" => "requires a path/process/target",
                "rename_file" => "rename_file requires new_name or target",
                "web_navigate" | "web_goto" => "requires url or target",
                "web_task" => "requires goal/target/query",
                "web_click" | "web_type" | "web_fill" | "web_select" | "web_check"
                | "web_uncheck" | "web_hover" | "web_upload" => "requires a locator/value",
                "web_find" => "requires query or selector",
                "web_keys" => "requires key",
                "reach_transcribe" => "requires source",
                "reach_video_info" | "reach_subtitles" | "reach_read_url" | "reach_bili_search" => {
                    "requires query/url/source"
                }
                "desktop_task" => "requires app/goal/target",
                "desktop_type" => "requires app/text/target",
                "desktop_click" | "click_in_app" => "requires app/target/name",
                "desktop_set" | "desktop_press" => "requires app/target/key/value",
                "desktop_launch" => "requires app",
                "reminder" => "requires text",
                _ => "missing required parameters",
            }
        ))
    }
}

/// Build a normalized wait op (used by the composer).
pub fn wait_op(seconds: f64, raw: &str) -> Op {
    let secs = seconds.clamp(0.0, 10.0);
    let mut d = OpData::new();
    d.insert("operation".into(), Value::String("wait".into()));
    d.insert("seconds".into(), Value::from(secs));
    d.insert("safety_level".into(), Value::String("safe".into()));
    let mut op = Op::pc(d);
    op.raw = format!("wait {secs}s before: {raw}");
    op
}
