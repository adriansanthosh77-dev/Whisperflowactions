//! Rust Chrome DevTools Protocol client for browser automation.
//! Replaces the old opencli Node wrapper; the strict build has no Node path.

use super::cdp::{Cdp, Target};
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

fn err(message: impl Into<String>) -> Value {
    json!({"ok": false, "error": {"message": message.into()}})
}

fn ok_text(text: impl Into<String>) -> Value {
    json!({"ok": true, "data": {"text": text.into()}})
}

fn url_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn resolve_hint(tabs: &[Target], hint: &str) -> Result<Target, String> {
    let pages: Vec<&Target> = tabs
        .iter()
        .filter(|t| t.kind == "page" || t.kind.is_empty())
        .collect();
    let lower = hint.to_lowercase();
    let ordinal = match lower.as_str() {
        "first" => Some(0usize),
        "second" => Some(1),
        "third" => Some(2),
        "fourth" => Some(3),
        "last" => pages.len().checked_sub(1),
        _ => None,
    };
    if let Some(idx) = ordinal {
        return pages
            .get(idx)
            .map(|t| (*t).clone())
            .ok_or_else(|| format!("no page tab {}", idx + 1));
    }
    if let Ok(n) = hint.parse::<usize>() {
        pages
            .get(n.saturating_sub(1))
            .map(|t| (*t).clone())
            .ok_or_else(|| format!("no page tab {n}"))
    } else {
        pages
            .iter()
            .find(|t| t.id == hint || t.url.contains(hint) || t.title.contains(hint))
            .map(|t| (*t).clone())
            .ok_or_else(|| format!("no tab matches {hint}"))
    }
}

fn new_cdp(port: u16, hint: Option<String>) -> Result<Web, String> {
    let hint_cell = Mutex::new(hint);
    let (cdp, target) = Cdp::connect(port, hint_cell.lock().unwrap().as_deref())
        .map_err(|e| format!("CDP on port {port}: {e}"))?;
    *hint_cell.lock().unwrap() = Some(target.id);
    Ok(Web {
        kind: Kind::Cdp,
        port,
        hint: hint_cell,
        cdp: Mutex::new(Some(cdp)),
        error: Mutex::new(None),
    })
}

#[derive(PartialEq)]
enum Kind {
    Cdp,
}

pub struct Web {
    kind: Kind,
    port: u16,
    hint: Mutex<Option<String>>,
    cdp: Mutex<Option<Cdp>>,
    error: Mutex<Option<String>>,
}

impl Web {
    pub fn new() -> Self {
        let mode = std::env::var("JARVIS_WEB_BACKEND").unwrap_or_else(|_| "auto".into());
        let port = env::var("JARVIS_CDP_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(9222);
        let hint = std::env::var("JARVIS_CDP_TARGET").ok();
        if mode == "opencli" {
            eprintln!("JARVIS_WEB_BACKEND=opencli was removed; using CDP");
        }
        // Cheap liveness probe only — the WS attach + collector install is
        // deferred to ensure_cdp() on first actual web op, so commands that
        // never touch the browser don't pay (or hang on) CDP at all.
        let cdp_up = Cdp::targets(port).is_ok();
        Web {
            kind: Kind::Cdp,
            port,
            hint: Mutex::new(hint),
            cdp: Mutex::new(None),
            error: Mutex::new(if cdp_up {
                None
            } else {
                Some(format!(
                    "no CDP browser on port {port}; start one with `jarvis browser open <url>`"
                ))
            }),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn backend_name(&self) -> String {
        match self.kind {
            Kind::Cdp => {
                if self.cdp.lock().unwrap().is_some() {
                    format!("cdp (port {})", self.port)
                } else if Cdp::targets(self.port).is_ok() {
                    format!("cdp (port {}, lazy)", self.port)
                } else {
                    format!("cdp (port {}, unavailable)", self.port)
                }
            }
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    fn ensure_cdp(&self) -> Result<MutexGuard<'_, Option<Cdp>>, String> {
        let mut guard = self.cdp.lock().unwrap();
        if guard.is_some() {
            return Ok(guard);
        }
        if std::env::var_os("JARVIS_WEB_LEGACY").is_some() {
            // --op single-op path: original install-once connect + same Cdp.
            let hint = self.hint.lock().unwrap().clone();
            return match Cdp::connect(self.port, hint.as_deref()) {
                Ok((cdp, target)) => {
                    *guard = Some(cdp);
                    *self.hint.lock().unwrap() = Some(target.id);
                    *self.error.lock().unwrap() = None;
                    Ok(guard)
                }
                Err(e) => {
                    let msg = format!("{e}; start a CDP browser with `jarvis browser open <url>`");
                    *self.error.lock().unwrap() = Some(msg.clone());
                    Err(msg)
                }
            };
        }
        let err = match Cdp::connect_no_install(self.port, self.hint.lock().unwrap().as_deref()) {
            Ok(cdp) => {
                let id = cdp.target_id.clone();
                *guard = Some(cdp);
                *self.hint.lock().unwrap() = Some(id);
                *self.error.lock().unwrap() = None;
                return Ok(guard);
            }
            Err(e) => {
                let msg = format!("{e}; start a CDP browser with `jarvis browser open <url>`");
                *self.error.lock().unwrap() = Some(msg.clone());
                msg
            }
        };
        Err(err)
    }

    pub fn status(&self) -> Result<Value, String> {
        match self.ensure_cdp() {
            Err(e) => Err(e),
            Ok(mut guard) => {
                let cdp = guard.as_mut().ok_or("browser disconnected")?;
                let tabs = Cdp::targets(self.port).unwrap_or_default();
                let pages: Vec<&Target> = tabs
                    .iter()
                    .filter(|t| t.kind == "page" || t.kind.is_empty())
                    .collect();
                let text = format!(
                    "Current tab: {} — {} ({} tabs)",
                    cdp.title,
                    cdp.url,
                    pages.len()
                );
                Ok(json!({
                    "ok": true,
                    "data": {
                        "text": text,
                        "url": cdp.url,
                        "title": cdp.title,
                        "tabs": pages.iter().map(|t| json!({"id": t.id, "title": t.title, "url": t.url})).collect::<Vec<_>>(),
                    }
                }))
            }
        }
    }

    pub fn open_url(&self, url: &str) -> Result<Value, String> {
        match self.ensure_cdp() {
            Err(e) => Err(e),
            Ok(mut guard) => {
                let cdp = guard.as_mut().ok_or("browser disconnected")?;
                cdp.navigate(url)?;
                Ok(json!({
                    "ok": true,
                    "data": {"text": format!("Opened {url}"), "url": cdp.url, "title": cdp.title}
                }))
            }
        }
    }

    /// Register a collector script to run in every new document on the
    /// attached page. The launcher uses this so the final page has the
    /// collector before its own scripts run.
    pub fn add_new_document_script(&self, source: &str) -> Result<Value, String> {
        let mut guard = self.ensure_cdp()?;
        let cdp = guard.as_mut().ok_or("browser disconnected")?;
        cdp.add_new_document_script(source)
    }

    pub fn state(&self) -> Result<Value, String> {
        match self.ensure_cdp() {
            Err(e) => Err(e),
            Ok(mut guard) => guard.as_mut().ok_or("browser disconnected")?.state(),
        }
    }

    pub fn extract(&self) -> Result<Value, String> {
        match self.ensure_cdp() {
            Err(e) => Err(e),
            Ok(mut guard) => guard.as_mut().ok_or("browser disconnected")?.extract(),
        }
    }

    pub fn element(&self, verb: &str, locator_args: &[String], fallback: bool) -> Value {
        match self.ensure_cdp() {
            Ok(mut guard) => match guard.as_mut() {
                Some(cdp) => cdp.element(verb, locator_args, fallback),
                None => err("browser disconnected"),
            },
            Err(e) => err(e),
        }
    }

    pub fn cmd(&self, args: &[&str]) -> Value {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        self.cmd_owned(&owned)
    }

    pub fn cmd_owned(&self, args: &[String]) -> Value {
        if args.first().map(String::as_str) == Some("tab") {
            return self.tab_command(args);
        }
        let mut guard = match self.ensure_cdp() {
            Ok(g) => g,
            Err(e) => return err(e),
        };
        let cdp = match guard.as_mut() {
            Some(c) => c,
            None => return err("browser disconnected"),
        };
        cdp.cmd(args)
    }

    fn tab_command(&self, args: &[String]) -> Value {
        let sub = args.get(1).map(|s| s.as_str()).unwrap_or("list");
        match sub {
            "list" => match Cdp::targets(self.port) {
                Ok(tabs) => {
                    let pages: Vec<&Target> = tabs
                        .iter()
                        .filter(|t| t.kind == "page" || t.kind.is_empty())
                        .collect();
                    let text = pages
                        .iter()
                        .enumerate()
                        .map(|(i, t)| format!("[{}] {} — {} ({})", i + 1, t.id, t.title, t.url))
                        .collect::<Vec<_>>()
                        .join("\n");
                    json!({"ok": true, "data": {"text": text, "tabs": pages.iter().map(|t| json!({"id": t.id, "title": t.title, "url": t.url})).collect::<Vec<_>>()}})
                }
                Err(e) => err(e),
            },
            "new" => {
                let url = args
                    .get(2)
                    .cloned()
                    .unwrap_or_else(|| "about:blank".to_string());
                match self.tab_new(&url) {
                    Ok(v) => v,
                    Err(e) => err(e),
                }
            }
            "switch" | "select" => {
                let h = args.get(2).cloned().unwrap_or_default();
                match self.switch_target(&h) {
                    Ok(v) => v,
                    Err(e) => err(e),
                }
            }
            "close" => {
                let h = args.get(2).cloned().unwrap_or_default();
                match self.close_target(&h) {
                    Ok(v) => v,
                    Err(e) => err(e),
                }
            }
            other => err(format!(
                "unknown tab command {other} (use list/new/switch/close)"
            )),
        }
    }

    fn tab_new(&self, url: &str) -> Result<Value, String> {
        let endpoint = format!(
            "http://127.0.0.1:{}/json/new?url={}",
            self.port,
            url_query(url)
        );
        let body = ureq::put(&endpoint)
            .timeout(Duration::from_secs(3))
            .call()
            .map_err(|e| format!("could not open a new tab: {e}"))?
            .into_string()
            .map_err(|e| format!("read new-tab response: {e}"))?;
        let target: Target =
            serde_json::from_str(&body).map_err(|e| format!("invalid new-target JSON: {e}"))?;
        let mut cdp = Cdp::attach(&target, self.port)?;
        cdp.navigate(url)?;
        *self.cdp.lock().unwrap() = Some(cdp);
        *self.hint.lock().unwrap() = Some(target.id.clone());
        let text = format!("Opened tab {} ({})", target.id, url);
        Ok(json!({"ok": true, "data": {"text": text, "id": target.id}}))
    }

    fn switch_target(&self, hint: &str) -> Result<Value, String> {
        let tabs = Cdp::targets(self.port)?;
        let target = resolve_hint(&tabs, hint)?;
        let cdp = Cdp::attach(&target, self.port)?;
        *self.cdp.lock().unwrap() = Some(cdp);
        *self.hint.lock().unwrap() = Some(target.id.clone());
        Ok(ok_text(format!(
            "Switched to tab {} ({})",
            target.id, target.url
        )))
    }

    fn close_target(&self, hint: &str) -> Result<Value, String> {
        let tabs = Cdp::targets(self.port)?;
        let target = resolve_hint(&tabs, hint)?;
        let endpoint = format!("http://127.0.0.1:{}/json/close/{}", self.port, target.id);
        let closed = ureq::get(&endpoint)
            .timeout(Duration::from_secs(3))
            .call()
            .is_ok()
            || ureq::put(&endpoint)
                .timeout(Duration::from_secs(3))
                .call()
                .is_ok();
        if !closed {
            return Err(format!(
                "could not close tab {} (browser did not accept /json/close)",
                target.id
            ));
        }
        let remaining = Cdp::targets(self.port).unwrap_or_default();
        let next = remaining
            .iter()
            .find(|t| t.id != target.id && (t.kind == "page" || t.kind.is_empty()));
        if let Some(next) = next {
            let cdp = Cdp::attach(next, self.port)?;
            *self.cdp.lock().unwrap() = Some(cdp);
            *self.hint.lock().unwrap() = Some(next.id.clone());
        } else {
            *self.cdp.lock().unwrap() = None;
            *self.hint.lock().unwrap() = None;
        }
        Ok(ok_text(format!(
            "Closed tab {} ({})",
            target.id, target.url
        )))
    }
}

pub fn browser_doctor() {
    let web = Web::new();
    println!("browser backend: {}", web.backend_name());
    println!("  cdp port: {}", web.port());
    match web.status() {
        Ok(v) => {
            let text = v
                .pointer("/data/text")
                .and_then(Value::as_str)
                .unwrap_or("ok");
            println!("  current: {text}");
            let tabs = v
                .pointer("/data/tabs")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            println!("  tabs: {tabs}");
        }
        Err(e) => println!("  status error: {e}"),
    }
    if let Some(e) = web.last_error() {
        println!("  last CDP error: {e}");
    }
    println!(
        "  force CDP: JARVIS_WEB_BACKEND=cdp JARVIS_CDP_PORT={}",
        web.port()
    );
    println!("  opencli removed (strict build): no Node browser backend");
}

fn find_browser() -> Option<(String, &'static str)> {
    if let Ok(bin) = std::env::var("JARVIS_BROWSER") {
        if PathBuf::from(&bin).is_file() {
            return Some((bin, "custom"));
        }
    }
    let program_files = std::env::var("ProgramFiles").unwrap_or_default();
    let program_files_x86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
    let candidates = [
        (
            format!("{program_files}/Google/Chrome/Application/chrome.exe"),
            "Chrome",
        ),
        (
            format!("{program_files_x86}/Google/Chrome/Application/chrome.exe"),
            "Chrome",
        ),
        (
            format!("{program_files}/BraveSoftware/Brave-Browser/Application/brave.exe"),
            "Brave",
        ),
        (
            format!("{program_files_x86}/BraveSoftware/Brave-Browser/Application/brave.exe"),
            "Brave",
        ),
        (
            format!("{program_files_x86}/Microsoft/Edge/Application/msedge.exe"),
            "Edge",
        ),
        (
            format!("{program_files}/Microsoft/Edge/Application/msedge.exe"),
            "Edge",
        ),
    ];
    for (path, name) in candidates {
        if PathBuf::from(&path).is_file() {
            return Some((path, name));
        }
    }
    None
}

pub fn browser_open(url: &str) -> i32 {
    let port = std::env::var("JARVIS_CDP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9222);

    if let Ok(tabs) = Cdp::targets(port) {
        if !tabs.is_empty() {
            match new_cdp(port, None) {
                Ok(w) => {
                    println!("backend: {}", w.backend_name());
                    if std::env::var_os("JARVIS_WEB_LEGACY").is_none() {
                        if let Err(e) = w.add_new_document_script(include_str!("collector.js")) {
                            eprintln!("warning: new-document collector registration failed: {e}");
                        }
                    }
                    return match w.open_url(url) {
                        Ok(v) => {
                            let installed = w.cmd(&["eval", include_str!("collector.js")]);
                            if installed.get("ok").and_then(Value::as_bool) != Some(true) {
                                eprintln!(
                                    "warning: collector install after navigation failed: {}",
                                    super::cli::message_of(&installed)
                                );
                            }
                            println!("{}", super::cli::message_of(&v));
                            0
                        }
                        Err(e) => {
                            eprintln!("open failed: {e}");
                            1
                        }
                    };
                }
                Err(e) => {
                    eprintln!("CDP port {port} is responding but attaching failed: {e}");
                    return 1;
                }
            }
        }
    }

    let Some((bin, name)) = find_browser() else {
        eprintln!("no Chrome, Brave, or Edge executable found; install one or set JARVIS_CDP_PORT");
        return 1;
    };
    let profile = std::env::var("LOCALAPPDATA")
        .map(|d| format!("{d}\\jarvis\\cdp-profile-{port}-{}", std::process::id()))
        .unwrap_or_else(|_| format!("jarvis-cdp-profile-{port}-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&profile) {
        eprintln!("cannot create browser profile {profile}: {e}");
        return 1;
    }
    if Cdp::targets(port).is_ok() {
        eprintln!("port {port} is already in use but not responding to CDP; set JARVIS_CDP_PORT");
        return 1;
    }

    let log_path = format!("{profile}/browser.log");
    let log_file = match std::fs::File::create(&log_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cannot open browser log {log_path}: {e}");
            return 1;
        }
    };
    let port_arg = format!("--remote-debugging-port={port}");

    eprintln!("launching {name} at {bin} with remote debugging on port {port} (dedicated profile {profile})");
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new(&bin);
    // No URL argument here: with headless=new, passing the URL at startup has
    // been reported by Edge as "Multiple targets are not supported in headless
    // mode". Open it over CDP once the port is ready instead. The port must
    // use the --flag=value form; a separate argument is not accepted.
    command
        .args([
            &port_arg,
            "--remote-allow-origins=*",
            "--headless=new",
            "--user-data-dir",
            &profile,
            "--no-first-run",
            "--no-default-browser-check",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::from(log_file))
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("could not launch {name}: {e}");
            return 1;
        }
    };

    let mut ready = false;
    for _ in 0..120 {
        if let Ok(Some(_)) = child.try_wait() {
            let tail = std::fs::read_to_string(&log_path)
                .unwrap_or_default()
                .lines()
                .last()
                .unwrap_or("(no log output)")
                .to_string();
            eprintln!("browser exited before CDP was ready on port {port}: {tail}");
            let _ = std::fs::remove_dir_all(&profile);
            return 1;
        }
        if Cdp::targets(port)
            .map(|tabs| !tabs.is_empty())
            .unwrap_or(false)
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !ready {
        let tail = std::fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .last()
            .unwrap_or("(no log output)")
            .to_string();
        eprintln!("browser launched but CDP is not responding on port {port} after 30s: {tail}");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&profile);
        return 1;
    }
    match new_cdp(port, None) {
        Ok(w) => {
            println!("backend: {} ({})", w.backend_name(), name);
            if std::env::var_os("JARVIS_WEB_LEGACY").is_none() {
                if let Err(e) = w.add_new_document_script(include_str!("collector.js")) {
                    eprintln!("warning: new-document collector registration failed: {e}");
                }
            }
            match w.open_url(url) {
                Ok(v) => {
                    let installed = w.cmd(&["eval", include_str!("collector.js")]);
                    if installed.get("ok").and_then(Value::as_bool) != Some(true) {
                        eprintln!(
                            "warning: collector install after navigation failed: {}",
                            super::cli::message_of(&installed)
                        );
                    }
                    println!("{}", super::cli::message_of(&v));
                    0
                }
                Err(e) => {
                    eprintln!("open failed: {e}");
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("could not attach to the launched browser: {e}");
            1
        }
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// "search for X on SITE" -> deterministic site search URL.
/// Returns Some(url) for known sites, None otherwise.
pub fn search_url(site: &str, query: &str) -> Option<String> {
    let q = url_encode(query);
    let url = match site.to_lowercase().as_str() {
        "youtube" => format!("https://www.youtube.com/results?search_query={q}"),
        "google" => format!("https://www.google.com/search?q={q}"),
        // Bot-friendly default for the headless CDP browser — Google
        // serves /sorry CAPTCHAs to datacenter-looking headless clients.
        "duckduckgo" | "ddg" => format!("https://duckduckgo.com/?q={q}"),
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
