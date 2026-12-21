//! PC executor — dispatches ops to native controls or CLI backends.
//! Mirrors executors/pc_executor.py's execute() contract.

pub mod cdp;
pub mod cli;
pub mod desktop;
pub mod files;
pub mod native;
pub mod reach;
pub mod web;

use crate::op::Op;
use serde_json::{json, Value};
use std::sync::Mutex;

const FORBIDDEN: &[&str] = &["shell", "install"];
const CONFIRM: &[&str] = &["delete", "kill", "rename_file"];

pub struct PcExecutor {
    native: Mutex<native::Native>,
    desktop: desktop::AgentDesktop,
    web: web::Web,
    reach: reach::Reach,
}

impl PcExecutor {
    /// Readback for a launch: does the app now have at least one window?
    pub fn verify_launch(&self, app: &str) -> bool {
        !self.desktop.list_windows(app).is_empty()
    }

    /// Readback for typing: does any accessible field value contain `text`?
    pub fn verify_typed(&self, app: &str, text: &str) -> bool {
        let env = self.desktop.snapshot(app);
        let mut vals = Vec::new();
        crate::exec::desktop::collect_values(&env, &mut vals);
        vals.iter().any(|v| v.contains(text))
    }

    pub fn new() -> Self {
        Self {
            native: Mutex::new(native::Native::new()),
            desktop: desktop::AgentDesktop::new(),
            web: web::Web::new(),
            reach: reach::Reach::new(),
        }
    }

    /// Execute one op. Returns (ok, message) like the Python executor.
    pub fn execute(&self, op: &Op) -> (bool, String) {
        let operation = op.operation();
        let safety = op.safety().to_string();
        if FORBIDDEN.contains(&operation.as_str()) || safety == "forbidden" {
            return (false, format!("Refused forbidden PC action: {operation}"));
        }
        if CONFIRM.contains(&operation.as_str()) && safety != "confirm" {
            return (
                false,
                format!("Refused guarded PC action without confirmation policy: {operation}"),
            );
        }

        match self.dispatch(op, &operation) {
            Ok(v) => {
                let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(true);
                let msg = cli::message_of(&v);
                (ok, msg)
            }
            Err(e) => (false, format!("PC action failed: {e}")),
        }
    }

    fn dispatch(&self, op: &Op, operation: &str) -> Result<Value, String> {
        // agent_task runs a nested execute() loop — it must NOT hold the
        // native mutex, or the inner dispatch deadlocks on it.
        if operation == "agent_task" {
            let goal = op
                .get_str("goal")
                .or_else(|| op.get_str("task"))
                .unwrap_or_else(|| op.target.clone());
            return Ok(self.run_agent(&goal));
        }
        let mut nat = self.native.lock().unwrap();
        Ok(match operation {
            // ── native input ──
            "type" => {
                let text = op.get_str("text").unwrap_or_else(|| op.target.clone());
                if text.is_empty() {
                    return Ok(json!({"ok": false, "error": {"message": "No text to type."}}));
                }
                let app = op.get_str("app").unwrap_or_default();
                if !app.is_empty() {
                    // Target-bound type: find the app's text field and set it
                    // semantically. If the app/field is gone, fail — never fall
                    // through to the foreground window (Hermes/other).
                    self.desktop.type_into_app(&app, &text)
                } else {
                    match nat.type_text(&text) {
                        Ok(()) => {
                            json!({"ok": true, "message": format!("Typed: {}", truncate(&text, 60))})
                        }
                        Err(e) => json!({"ok": false, "error": {"message": e}}),
                    }
                }
            }
            "press" => nat.press(&op.get_str("key").unwrap_or_else(|| op.target.clone())),
            "hotkey" => {
                let keys: Vec<String> = op
                    .data
                    .get("keys")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                nat.hotkey(&keys)
            }
            "wait" => {
                let secs = op.get_f64("seconds", 1.0).min(10.0);
                std::thread::sleep(std::time::Duration::from_secs_f64(secs));
                json!({"ok": true, "message": format!("Waited {secs} seconds.")})
            }

            // ── apps / files ──
            "launch_app" => {
                // url present → open in default browser (Python webbrowser.open).
                if let Some(url) = op.get_str("url") {
                    if !url.is_empty() {
                        let u = if url.starts_with("http") {
                            url
                        } else {
                            format!("https://{url}")
                        };
                        return Ok(nat.launch_app(&u));
                    }
                }
                let app = op.get_str("app").unwrap_or_else(|| op.target.clone());
                if app.is_empty() {
                    return Ok(json!({"ok": false, "error": {"message": "no app specified"}}));
                }
                // LLM/intent tiers emit bare site names ("youtube") — `start`
                // can't resolve those, so map known sites to their URL.
                if let Some(u) = site_url(&app) {
                    return Ok(nat.launch_app(&u));
                }
                nat.launch_app(&app)
            }
            "open_file" => nat.open_file(&op.get_str("path").unwrap_or_else(|| op.target.clone())),
            "copy" | "paste" => {
                let keys: Vec<String> = if operation == "copy" {
                    vec!["ctrl".into(), "c".into()]
                } else {
                    vec!["ctrl".into(), "v".into()]
                };
                nat.hotkey(&keys)
            }

            // ── window / browser hotkeys ──
            "close_tab" => nat.hotkey(&["ctrl".into(), "w".into()]),
            "close_window" => nat.hotkey(&["alt".into(), "f4".into()]),
            "switch_window" => nat.hotkey(&["alt".into(), "tab".into()]),
            "minimize_window" => ps_window("minimize"),
            "maximize_window" => ps_window("maximize"),
            "snap_left" => nat.hotkey(&["win".into(), "left".into()]),
            "snap_right" => nat.hotkey(&["win".into(), "right".into()]),
            "new_tab" => nat.hotkey(&["ctrl".into(), "t".into()]),
            "reopen_closed_tab" => nat.hotkey(&["ctrl".into(), "shift".into(), "t".into()]),
            "duplicate_tab" => {
                nat.hotkey(&["ctrl".into(), "l".into()]);
                std::thread::sleep(std::time::Duration::from_millis(50));
                nat.hotkey(&["alt".into(), "enter".into()])
            }
            "next_tab" => nat.hotkey(&["ctrl".into(), "tab".into()]),
            "prev_tab" => nat.hotkey(&["ctrl".into(), "shift".into(), "tab".into()]),
            "reload" => nat.hotkey(&["ctrl".into(), "r".into()]),
            "hard_reload" => nat.hotkey(&["ctrl".into(), "f5".into()]),
            "browser_back" => nat.hotkey(&["alt".into(), "left".into()]),
            "browser_forward" => nat.hotkey(&["alt".into(), "right".into()]),
            "focus_address_bar" => nat.hotkey(&["ctrl".into(), "l".into()]),
            "zoom_in" => nat.hotkey(&["ctrl".into(), "plus".into()]),
            "zoom_out" => nat.hotkey(&["ctrl".into(), "minus".into()]),
            "zoom_reset" => nat.hotkey(&["ctrl".into(), "0".into()]),
            "inspect_element" => nat.press("f12"),
            "open_console" => nat.hotkey(&["ctrl".into(), "shift".into(), "j".into()]),
            "show_history" => nat.hotkey(&["ctrl".into(), "h".into()]),
            "show_bookmarks" => nat.hotkey(&["ctrl".into(), "shift".into(), "o".into()]),
            "show_downloads" => nat.hotkey(&["ctrl".into(), "j".into()]),
            "open_incognito" => nat.hotkey(&["ctrl".into(), "shift".into(), "n".into()]),
            "undo" => nat.hotkey(&["ctrl".into(), "z".into()]),
            "redo" => nat.hotkey(&["ctrl".into(), "y".into()]),
            "select_all" => nat.hotkey(&["ctrl".into(), "a".into()]),
            "save_file" => nat.hotkey(&["ctrl".into(), "s".into()]),
            "text_bold" => nat.hotkey(&["ctrl".into(), "b".into()]),
            "text_italic" => nat.hotkey(&["ctrl".into(), "i".into()]),
            "text_underline" => nat.hotkey(&["ctrl".into(), "u".into()]),
            "cut" => nat.hotkey(&["ctrl".into(), "x".into()]),
            "indent" => nat.press("tab"),
            "outdent" => nat.hotkey(&["shift".into(), "tab".into()]),
            "open_task_manager" => nat.hotkey(&["ctrl".into(), "shift".into(), "escape".into()]),
            "lock_pc" => nat.hotkey(&["win".into(), "l".into()]),
            "scroll_down" | "page_down" => nat.press("pagedown"),
            "scroll_up" | "page_up" => nat.press("pageup"),
            "go_to_top" => nat.press("home"),
            "go_to_bottom" => nat.press("end"),
            "fullscreen" => nat.press("f11"),
            "find_on_page" => {
                let q = op
                    .get_str("query")
                    .or_else(|| op.get_str("text"))
                    .unwrap_or_else(|| op.target.clone());
                nat.hotkey(&["ctrl".into(), "f".into()]);
                std::thread::sleep(std::time::Duration::from_millis(200));
                match nat.type_text(&q) {
                    Ok(()) => nat.hotkey(&["enter".into()]),
                    Err(e) => json!({"ok": false, "error": {"message": e}}),
                }
            }
            "copy_current_url" => {
                nat.hotkey(&["ctrl".into(), "l".into()]);
                nat.hotkey(&["ctrl".into(), "c".into()])
            }

            // ── media / volume ──
            "volume_up" => nat.press("volume_up"),
            "volume_down" => nat.press("volume_down"),
            "mute" | "unmute" | "volume_mute" => nat.press("volume_mute"),
            "media_play_pause" => nat.press("media_play_pause"),
            "media_next" => nat.press("media_next"),
            "media_previous" => nat.press("media_previous"),
            "media_play" | "media_pause" => nat.press("media_play_pause"),

            // ── known folders / settings ──
            "open_desktop" | "open_downloads" | "open_documents" | "open_pictures"
            | "open_videos" | "open_music" | "open_recent" => {
                let folder = match operation {
                    "open_desktop" => "shell:Desktop",
                    "open_downloads" => "shell:Downloads",
                    "open_documents" => "shell:Personal",
                    "open_pictures" => "shell:My Pictures",
                    "open_videos" => "shell:My Video",
                    "open_music" => "shell:My Music",
                    _ => "shell:Recent",
                };
                nat.launch_app(folder)
            }
            "open_settings" => nat.launch_app("ms-settings:"),

            // ── system queries ──
            "get_battery_status" => nat.battery(),
            "get_current_time" => nat.time_now(),
            "get_current_date" => nat.date_now(),
            "get_current_user" => nat.user(),
            "get_ip_address" => nat.ip(),
            "get_screen_resolution" => nat.resolution(),
            "get_system_health" => nat.health(),
            "empty_recycle_bin" => files::empty_recycle_bin(),
            "toggle_night_light" => nat.launch_app("ms-settings:nightlight"),
            "toggle_focus_assist" => nat.launch_app("ms-settings:quietmomentshome"),
            "break_timer" => {
                // Same contract as Python: remind in 5 min. Uses built-in
                // System.Speech synthesis — no TTS dependency needed.
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(300));
                    let script = "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak('Break time! Take a moment to rest your eyes.')";
                    let _ = cli::run(
                        "powershell",
                        &["-NoProfile", "-Command", script],
                        std::time::Duration::from_secs(30),
                        None,
                    );
                });
                json!({"ok": true, "message": "I'll remind you to take a break in 5 minutes."})
            }

            // ── brightness (WMI) ──
            "brightness_up" | "brightness_down" => {
                let delta = if operation == "brightness_up" {
                    10
                } else {
                    -10
                };
                adjust_brightness(delta)
            }

            // ── file / process ops ──
            "delete" => files::delete_file(
                &op.get_str("path")
                    .or_else(|| op.get_str("file"))
                    .unwrap_or_else(|| op.target.clone()),
            ),
            "kill" => files::kill_process(
                &op.get_str("process")
                    .or_else(|| op.get_str("app"))
                    .unwrap_or_else(|| op.target.clone()),
            ),
            "rename_file" => {
                files::rename_file(&op.get_str("new_name").unwrap_or_else(|| op.target.clone()))
            }
            // "close <app/site>" — process close, or browser-tab close when
            // the name matches a window title (e.g. "close youtube").
            "close_app" => files::close_app(
                &op.get_str("app")
                    .or_else(|| op.get_str("process"))
                    .unwrap_or_else(|| op.target.clone()),
            ),
            // Page formatting has no standard hotkey — drive it through the
            // CDP DOM session (execCommand).
            "text_strikethrough"
            | "text_highlight"
            | "insert_bullet_list"
            | "insert_numbered_list" => {
                let js = match operation {
                    "text_strikethrough" => "document.execCommand('strikeThrough',false,null)",
                    "text_highlight" => "document.execCommand('hiliteColor',false,'yellow')",
                    "insert_bullet_list" => {
                        "document.execCommand('insertUnorderedList',false,null)"
                    }
                    _ => "document.execCommand('insertOrderedList',false,null)",
                };
                self.web.cmd(&["eval", js])
            }
            "screenshot" => files::screenshot(),
            "find_file" => {
                files::find_file(&op.get_str("query").unwrap_or_else(|| op.target.clone()))
            }
            "shell" => json!({"ok": false, "error": {"message": "shell is forbidden"}}),
            "search_memory" => {
                let q = op.get_str("query").unwrap_or_default();
                let scope = op.get_str("scope").unwrap_or_else(|| "all".into());
                let hits = crate::memory::search(&q, &scope);
                if hits.is_empty() {
                    json!({"ok": true, "message": "I don't have anything saved about that yet."})
                } else {
                    json!({"ok": true, "message": format!("Here's what I remember: {}.", hits.join("; "))})
                }
            }
            "chat_reflex" => {
                let mode = op.get_str("mode").unwrap_or_default();
                let text = op.get_str("text").unwrap_or_else(|| op.target.clone());
                // No canned text (e.g. intent-tier "chat" ops carry the raw
                // utterance as `topic`) — generate a real reply.
                let message = if !text.is_empty() {
                    text
                } else {
                    let topic = op.get_str("topic").unwrap_or_default();
                    crate::llm::chat_reply(&topic)
                        .unwrap_or_else(|| "I'm not sure how to answer that.".to_string())
                };
                json!({"ok": true, "message": message, "data": {"mode": mode}})
            }
            "dictation_mode" => {
                let action = op.get_str("operation").unwrap_or_default();
                json!({"ok": true, "message": format!("dictation {action} (Python pipeline owns audio)")})
            }

            // ── reminders / chat ──
            "reminder" => {
                let text = op.get_str("text").unwrap_or_else(|| op.target.clone());
                let delay = op.get_f64("delay_seconds", 60.0);
                json!({"ok": true, "message": crate::memory::add_reminder(&text, delay)})
            }
            "chat" => {
                let text = op.get_str("text").unwrap_or_default();
                if !text.is_empty() {
                    json!({"ok": true, "message": text})
                } else {
                    // Topic-only chat (greetings, stories, identity) —
                    // generate a real reply instead of a placeholder.
                    let topic = op.get_str("topic").unwrap_or_default();
                    let reply = crate::llm::chat_reply(&topic)
                        .unwrap_or_else(|| format!("Chat topic: {topic}."));
                    json!({"ok": true, "message": reply})
                }
            }

            // ── CLI backends: agent-desktop ──
            "desktop_status" => self.desktop.status(),
            "desktop_list_apps" => self.desktop.list_apps(),
            "desktop_task" => self.desktop.task(
                &op.get_str("app").unwrap_or_default(),
                &op.get_str("goal")
                    .or_else(|| op.get_str("task"))
                    .unwrap_or_else(|| op.target.clone()),
            ),
            "desktop_click" | "click_in_app" => self.desktop.click(
                &op.get_str("app").unwrap_or_else(|| op.target.clone()),
                &op.get_str("target")
                    .or_else(|| op.get_str("name"))
                    .unwrap_or_default(),
            ),
            "desktop_type" => {
                let app = op.get_str("app").unwrap_or_else(|| op.target.clone());
                let text = op.get_str("text").unwrap_or_default();
                if !app.is_empty() {
                    self.desktop.type_into_app(&app, &text)
                } else {
                    self.desktop.type_text(
                        &app,
                        &op.get_str("field")
                            .or_else(|| op.get_str("target"))
                            .unwrap_or_default(),
                        &text,
                    )
                }
            }
            "desktop_set" => self.desktop.set_value(
                &op.get_str("app").unwrap_or_else(|| op.target.clone()),
                &op.get_str("target").unwrap_or_default(),
                &op.get_str("value").unwrap_or_default(),
            ),
            "desktop_press" => self.desktop.press(
                &op.get_str("app").unwrap_or_else(|| op.target.clone()),
                &op.get_str("key").unwrap_or_default(),
            ),
            "desktop_launch" => self
                .desktop
                .launch(&op.get_str("app").unwrap_or_else(|| op.target.clone())),

            // ── external CLI backends: agent-reach/hex ──
            "web_status" => self.web.status()?,
            "web_state" => self.web.cmd(&["state"]),
            "web_extract" | "web_read" => self.web.cmd(&["extract"]),
            "web_eval" => {
                let js = op.get_str("js").unwrap_or_default();
                self.web.cmd(&["eval", js.as_str()])
            }
            "web_keys" => {
                let key = op.get_str("key").unwrap_or_default();
                self.web.cmd(&["keys", key.as_str()])
            }
            "web_scroll" => {
                let dir = op.get_str("direction").unwrap_or_else(|| "down".into());
                self.web.cmd(&["scroll", dir.as_str()])
            }
            "web_back" => self.web.cmd(&["back"]),
            "web_forward" => self.web.cmd(&["forward"]),
            "web_reload" => self.web.cmd(&["reload"]),
            "web_screenshot" => self.web.cmd(&["screenshot"]),
            "web_wait" => self.web.cmd(&["wait"]),
            "web_find" => {
                let q = op
                    .get_str("query")
                    .or_else(|| op.get_str("selector"))
                    .unwrap_or_default();
                self.web.cmd(&["find", q.as_str()])
            }
            "web_click" | "web_type" | "web_fill" | "web_select" | "web_check" | "web_uncheck"
            | "web_hover" | "web_upload" => {
                let verb = if operation == "web_uncheck" {
                    "uncheck".to_string()
                } else {
                    operation.replacen("web_", "", 1)
                };
                let mut locator: Vec<String> = Vec::new();
                for (flag, key) in [
                    ("--name", "target"),
                    ("--text", "text"),
                    ("--value", "value"),
                    ("--index", "index"),
                    ("--selector", "selector"),
                    ("--option", "option"),
                ] {
                    if let Some(v) = op.get_str(key) {
                        if !v.is_empty() {
                            locator.push(flag.into());
                            locator.push(v);
                        }
                    }
                }
                self.web.element(&verb, &locator, true)
            }
            "web_tab" => {
                let action = op.get_str("tab_action").unwrap_or_default();
                let extra = op
                    .get_str("url")
                    .or_else(|| op.get_str("tab_id"))
                    .unwrap_or_default();
                let mut args: Vec<String> = vec!["tab".into(), action.into()];
                if !extra.is_empty() {
                    args.push(extra);
                }
                self.web.cmd_owned(&args)
            }
            "web_task" => {
                let goal = op.get_str("goal").unwrap_or_else(|| op.target.clone());
                // Deterministic path: "search for X on SITE" / "search for X"
                // opens the site's search URL directly — no agent loop needed.
                let gl = goal.to_lowercase();
                let parsed = gl.strip_prefix("search for ").and_then(|rest| {
                    rest.rsplit_once(" on ")
                        .map(|(q, site)| (q.to_string(), site.to_string()))
                        .or_else(|| Some((rest.to_string(), "google".to_string())))
                });
                if let Some((q, site)) = parsed {
                    if let Some(url) = web::search_url(&site, &q) {
                        self.web.open_url(&url)?
                    } else {
                        json!({"ok": false, "error": {"message": format!("unknown search site: {site}")}})
                    }
                } else if goal.starts_with("http") || (goal.contains('.') && !goal.contains(' ')) {
                    self.web.open_url(&goal)?
                } else {
                    json!({"ok": false, "error": {"message": format!("web_task needs a search or URL goal, got: {goal}")}})
                }
            }
            "web_navigate" | "web_goto" => {
                let url = op.get_str("url").unwrap_or_else(|| op.target.clone());
                self.web.open_url(&url)?
            }

            // ── CLI backends: agent-reach / hex ──
            "reach_status" => self.reach.reach_status(),
            "reach_transcribe" => self
                .reach
                .transcribe(&op.get_str("source").unwrap_or_else(|| op.target.clone())),
            "reach_video_info" => self
                .reach
                .video_info(&op.get_str("url").unwrap_or_else(|| op.target.clone())),
            "reach_subtitles" => self
                .reach
                .subtitles(&op.get_str("url").unwrap_or_else(|| op.target.clone())),
            "reach_read_url" => self
                .reach
                .read_url(&op.get_str("url").unwrap_or_else(|| op.target.clone())),
            "reach_bili_search" => self
                .reach
                .bili_search(&op.get_str("query").unwrap_or_else(|| op.target.clone())),
            "hex_status" => self.reach.hex_status(),
            "hex_dictation" => self.reach.hex_dictation(
                &op.get_str("action").unwrap_or_else(|| "toggle".into()),
                op.get_str("raw")
                    .map(|r| r == "true" || r == "1")
                    .unwrap_or(false),
            ),
            "hex_meetings" => self.reach.hex_meetings(
                &op.get_str("query").unwrap_or_default(),
                op.get_f64("limit", 5.0) as usize,
            ),
            "remember" => {
                let text = op.get_str("text").unwrap_or_else(|| op.target.clone());
                json!({"ok": true, "message": crate::memory::remember(&text)})
            }

            _ => return Err(format!("Unknown PC action: {operation}")),
        })
    }

    /// Bounded agent loop: the LLM sees the goal plus a running log of
    /// executed steps and results, then emits the next ops (or `done`).
    /// Every op still goes through `execute`, so FORBIDDEN/CONFIRM gates
    /// apply — confirm-level ops are skipped unless
    /// JARVIS_AGENT_ALLOW_CONFIRM=1.
    fn run_agent(&self, goal: &str) -> Value {
        let goal = goal.trim();
        if goal.is_empty() {
            return json!({"ok": false, "error": {"message": "agent_task needs a goal"}});
        }
        let max_steps = std::env::var("JARVIS_AGENT_STEPS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(6)
            .clamp(1, 20);
        let allow_confirm = std::env::var("JARVIS_AGENT_ALLOW_CONFIRM").is_ok();
        let mut history = String::new();
        for step in 1..=max_steps {
            match crate::llm::agent_next(goal, &history) {
                crate::llm::AgentReply::Done(say) => {
                    eprintln!("[agent] done after {} step(s): {say}", step - 1);
                    return json!({"ok": true, "message": say, "steps": step - 1});
                }
                crate::llm::AgentReply::Failed => {
                    return json!({"ok": false, "error": {"message": "agent planner failed or returned nothing usable"}});
                }
                crate::llm::AgentReply::Ops(ops) => {
                    eprintln!(
                        "[agent] step {step}: {}",
                        ops.iter()
                            .map(|o| o.operation())
                            .collect::<Vec<_>>()
                            .join(" | ")
                    );
                    let mut log = String::new();
                    for o in &ops {
                        if o.operation() == "agent_task" {
                            continue;
                        }
                        if o.safety() == "confirm" && !allow_confirm {
                            log.push_str(&format!(
                                "- {} skipped (needs confirmation)\n",
                                o.operation()
                            ));
                            continue;
                        }
                        let (ok, msg) = self.execute(o);
                        log.push_str(&format!(
                            "- {} -> {}{}\n",
                            o.operation(),
                            if ok { "ok" } else { "FAIL" },
                            if msg.is_empty() {
                                String::new()
                            } else {
                                format!(": {}", truncate(&msg, 120))
                            }
                        ));
                    }
                    history.push_str(&format!("Step {step}:\n{log}"));
                }
            }
        }
        json!({"ok": false, "error": {"message": format!("agent hit step limit ({max_steps})")}})
    }
}

fn ps_window(what: &str) -> Value {
    // ShowWindow via PowerShell on the foreground window.
    let cmd = if what == "minimize" { 6 } else { 3 };
    let script = format!(
        "Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool ShowWindow(System.IntPtr hWnd, int nCmdShow); [DllImport(\"user32.dll\")] public static extern System.IntPtr GetForegroundWindow();' -Name W2 -Namespace W; [W.W2]::ShowWindow([W.W2]::GetForegroundWindow(), {cmd})"
    );
    let out = cli::run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        std::time::Duration::from_secs(10),
        None,
    );
    if out.timed_out {
        return json!({"ok": false, "error": {"message": "timeout"}});
    }
    json!({"ok": true, "message": format!("Window {what}d.")})
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// Bare site names → URL, for `launch_app` ops that arrive without a `url`
/// field (LLM/intent tiers emit `app: "youtube"`, which `start` can't resolve).
pub fn site_url(name: &str) -> Option<String> {
    let n = name.trim().to_lowercase();
    let n = n.strip_prefix("the ").unwrap_or(&n);
    let url = match n {
        "youtube" | "you tube" => "https://youtube.com",
        "google" => "https://google.com",
        "gmail" | "google mail" => "https://mail.google.com",
        "maps" | "google maps" => "https://maps.google.com",
        "netflix" => "https://netflix.com",
        "twitch" => "https://twitch.tv",
        "reddit" => "https://reddit.com",
        "twitter" | "x" => "https://x.com",
        "facebook" => "https://facebook.com",
        "instagram" => "https://instagram.com",
        "linkedin" => "https://linkedin.com",
        "wikipedia" => "https://wikipedia.org",
        "github" => "https://github.com",
        "amazon" => "https://amazon.com",
        "ebay" => "https://ebay.com",
        "walmart" => "https://walmart.com",
        "yahoo" => "https://yahoo.com",
        "bing" => "https://bing.com",
        "duckduckgo" => "https://duckduckgo.com",
        "medium" => "https://medium.com",
        "quora" => "https://quora.com",
        "pinterest" => "https://pinterest.com",
        "stackoverflow" => "https://stackoverflow.com",
        "chatgpt" | "chat gpt" => "https://chat.openai.com",
        "claude" => "https://claude.ai",
        "canva" => "https://canva.com",
        "tiktok" => "https://tiktok.com",
        "whatsapp web" => "https://web.whatsapp.com",
        "telegram web" | "web telegram" => "https://web.telegram.org",
        _ => return None,
    };
    Some(url.to_string())
}

fn adjust_brightness(delta: i64) -> Value {
    let script = format!(
        "$wmi = Get-WmiObject -Namespace root/wmi -Class WmiMonitorBrightnessMethods -ErrorAction SilentlyContinue; if ($wmi) {{ $cur = (Get-WmiObject -Namespace root/wmi -Class WmiMonitorBrightness -ErrorAction SilentlyContinue).CurrentBrightness; $new = [math]::Max(0, [math]::Min(100, $cur + {delta})); $wmi | ForEach-Object {{ $_.WmiSetBrightness(1, $new) }}; Write-Output \"$new\" }} else {{ Write-Output \"unsupported\" }}"
    );
    let out = cli::run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        std::time::Duration::from_secs(15),
        None,
    );
    let text = out.stdout.trim().to_string();
    if text == "unsupported" || text.is_empty() {
        return json!({"ok": false, "error": {"message": "brightness control not supported on this display"}});
    }
    json!({"ok": true, "message": format!("Brightness set to {text}%.")})
}
