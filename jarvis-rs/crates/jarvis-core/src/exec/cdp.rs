//! Minimal Chrome DevTools Protocol client for in-page browser automation.
//!
//! Attaches to a browser page target enabled with --remote-debugging-port.
//! Replaces the opencli Node CLI for page-level operations. Only the CDP
//! commands needed by JARVIS are implemented; unsupported actions fail closed
//! with a clear message instead of falling back to the foreground window.

use base64::Engine;
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};
use tungstenite::client::{client, IntoClientRequest};
use tungstenite::{Message, WebSocket};

const CMD_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Target {
    pub id: String,
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: String,
}

#[derive(Default)]
struct Locator {
    index: Option<usize>,
    selector: Option<String>,
    name: Option<String>,
    text: Option<String>,
    value: Option<String>,
    option: Option<String>,
    type_payload: Option<String>,
    fill_payload: Option<String>,
}

fn take(args: &[String], i: &mut usize) -> String {
    *i += 1;
    args.get(*i).cloned().unwrap_or_default()
}

fn parse_locator(args: &[String], verb: &str) -> Locator {
    let mut l = Locator::default();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--index" => l.index = take(args, &mut i).parse().ok(),
            "--selector" => l.selector = Some(take(args, &mut i)),
            "--name" => l.name = Some(take(args, &mut i)),
            "--text" => {
                let v = take(args, &mut i);
                if matches!(verb, "type" | "fill") {
                    l.type_payload = Some(v.clone());
                    if verb == "fill" {
                        l.fill_payload = Some(v);
                    }
                } else {
                    l.text = Some(v);
                }
            }
            "--value" => {
                let v = take(args, &mut i);
                if verb == "fill" {
                    l.fill_payload = Some(v.clone());
                    l.value = Some(v);
                } else {
                    l.value = Some(v);
                }
            }
            "--option" => l.option = Some(take(args, &mut i)),
            other if other.starts_with('-') => {
                let _ = take(args, &mut i);
            }
            other => {
                if l.selector.is_none() {
                    l.selector = Some(other.to_string());
                }
                i += 1;
            }
        }
        i += 1;
    }
    l
}

fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn err(message: impl Into<String>) -> Value {
    json!({"ok": false, "error": {"message": message.into()}})
}

fn ok_text(text: impl Into<String>) -> Value {
    json!({"ok": true, "data": {"text": text.into()}})
}

fn entry_text(e: &Value) -> String {
    let idx = e.get("index").and_then(Value::as_u64).unwrap_or(0);
    let tag = e.get("tag").and_then(Value::as_str).unwrap_or("");
    let role = e.get("role").and_then(Value::as_str).unwrap_or("");
    let name = e.get("name").and_then(Value::as_str).unwrap_or("");
    let value = e.get("value").and_then(Value::as_str).unwrap_or("");
    let mut s = format!("[{idx}] {tag} {role}");
    if !name.is_empty() {
        s.push_str(&format!(" \"{name}\""));
    }
    if !value.is_empty() && tag != "a" && tag != "button" {
        s.push_str(&format!(" value=\"{value}\""));
    }
    s
}

pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next_id: u64,
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub port: u16,
    installed: bool,
}

impl Cdp {
    pub fn targets(port: u16) -> Result<Vec<Target>, String> {
        let url = format!("http://127.0.0.1:{port}/json/list");
        let body = ureq::get(&url)
            .timeout(Duration::from_secs(2))
            .call()
            .map_err(|e| format!("CDP port {port} unreachable: {e}"))?
            .into_string()
            .map_err(|e| format!("read CDP /json/list: {e}"))?;
        let v: Value =
            serde_json::from_str(&body).map_err(|e| format!("invalid CDP /json/list JSON: {e}"))?;
        let arr = v
            .as_array()
            .ok_or_else(|| "CDP /json/list did not return an array".to_string())?;
        let mut targets: Vec<Target> = arr
            .iter()
            .map(|t| -> Target {
                Target {
                    id: t
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    url: t
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    title: t
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    kind: t
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    web_socket_debugger_url: t
                        .get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }
            })
            .collect();
        // /json/list returns newest tabs first; reverse so ordinals and the
        // displayed list match the visual tab strip (leftmost = 1).
        targets.reverse();
        Ok(targets)
    }

    pub fn connect(port: u16, hint: Option<&str>) -> Result<(Cdp, Target), String> {
        Self::connect_inner(port, hint, true)
    }

    pub fn connect_no_install(port: u16, hint: Option<&str>) -> Result<Cdp, String> {
        let (cdp, _) = Self::connect_inner(port, hint, false)?;
        Ok(cdp)
    }

    fn connect_inner(
        port: u16,
        hint: Option<&str>,
        install: bool,
    ) -> Result<(Cdp, Target), String> {
        let targets = Self::targets(port)?;
        let pages: Vec<Target> = targets
            .into_iter()
            .filter(|t| t.kind == "page" || t.kind.is_empty())
            .collect();
        let target = match hint {
            Some(h) if !h.is_empty() => {
                if let Ok(n) = h.parse::<usize>() {
                    pages
                        .get(n.saturating_sub(1))
                        .cloned()
                        .ok_or_else(|| format!("no page tab number {n}"))?
                } else {
                    pages
                        .iter()
                        .find(|t| t.id == h || t.url.contains(h) || t.title.contains(h))
                        .cloned()
                        .ok_or_else(|| format!("no target matches {h}"))?
                }
            }
            _ => match pages.first().cloned() {
                Some(t) => t,
                // Headless instances start with zero targets — open a page
                // rather than failing every web op until `browser open`.
                None => Self::new_page(port)?,
            },
        };
        let cdp = if install {
            Self::attach(&target, port)?
        } else {
            Self::attach_no_install(&target, port)?
        };
        Ok((cdp, target))
    }

    /// Create a page target on a running browser. Modern Chrome requires
    /// PUT for /json/new; GET was removed.
    fn new_page(port: u16) -> Result<Target, String> {
        let url = format!("http://127.0.0.1:{port}/json/new?about:blank");
        let body = ureq::put(&url)
            .timeout(Duration::from_secs(5))
            .call()
            .map_err(|e| format!("CDP /json/new failed: {e}"))?
            .into_string()
            .map_err(|e| format!("read CDP /json/new: {e}"))?;
        let v: Value =
            serde_json::from_str(&body).map_err(|e| format!("invalid CDP /json/new JSON: {e}"))?;
        Ok(Target {
            id: v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            url: v
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            title: v
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            kind: v
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("page")
                .to_string(),
            web_socket_debugger_url: v
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    pub fn attach(target: &Target, port: u16) -> Result<Self, String> {
        Self::attach_inner(target, port, true)
    }

    fn attach_no_install(target: &Target, port: u16) -> Result<Self, String> {
        Self::attach_inner(target, port, false)
    }

    fn attach_inner(target: &Target, port: u16, install: bool) -> Result<Self, String> {
        if target.web_socket_debugger_url.is_empty() {
            return Err(format!("target {} has no websocket URL", target.id));
        }
        let url = target.web_socket_debugger_url.clone();
        // Manual TCP + handshake: tungstenite::connect() has no timeout and
        // leaves the socket blocking forever, so a wedged renderer could
        // freeze the whole executor (Web::new attaches eagerly per command).
        let rest = url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("unsupported CDP ws scheme in {url}"))?;
        let (authority, _) = rest.split_once('/').unwrap_or((rest, ""));
        let addr_str = if authority.contains(':') {
            authority.to_string()
        } else {
            format!("{authority}:80")
        };
        let addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("bad CDP ws address {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("no address for {addr_str}"))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("CDP websocket connect {}: {e}", target.id))?;
        // Read timeout is the poll granularity for request()'s deadline
        // loop — keep it well under CMD_TIMEOUT so a wedged page fails in
        // ~seconds, not tens of seconds.
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
        let request = url
            .as_str()
            .into_client_request()
            .map_err(|e| format!("bad CDP ws request: {e}"))?;
        let (ws, _) =
            client(request, stream).map_err(|e| format!("CDP websocket for {}: {e}", target.id))?;
        let mut cdp = Cdp {
            ws,
            next_id: 0,
            target_id: target.id.clone(),
            url: target.url.clone(),
            title: target.title.clone(),
            port,
            installed: false,
        };
        if install {
            cdp.install()?;
        }
        Ok(cdp)
    }

    fn install(&mut self) -> Result<(), String> {
        self.eval(include_str!("collector.js")).map(|_| ())
    }

    /// Register a script to run in every new document on this target.
    /// The launcher uses this so the page opened by `browser open` already
    /// has the collector before its own scripts run.
    pub fn add_new_document_script(&mut self, source: &str) -> Result<Value, String> {
        self.request(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": source}),
        )
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({"id": id, "method": method, "params": params});
        self.ws
            .send(Message::text(msg.to_string()))
            .map_err(|e| format!("CDP send {method}: {e}"))?;
        let deadline = Instant::now() + CMD_TIMEOUT;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("CDP timeout waiting for {method}"));
            }
            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    let v: Value = serde_json::from_str(&text)
                        .map_err(|e| format!("CDP invalid JSON from {method}: {e}"))?;
                    if v.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(e) = v.get("error") {
                            return Err(format!("{method}: {e}"));
                        }
                        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Ok(Message::Binary(_)) => {}
                Ok(Message::Close(_)) => {
                    return Err(format!("CDP websocket closed during {method}"))
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
                Err(e) => return Err(format!("CDP read {method}: {e}")),
            }
        }
    }

    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        if std::env::var_os("JARVIS_WEB_LEGACY").is_some() {
            // --op single-op path: original install-once + same-socket eval.
            let r = self.eval_raw(expression)?;
            self.installed = true;
            return Ok(r);
        }
        if self.installed {
            // A second Runtime.evaluate on the same WebSocket wedges the
            // connection (the first eval succeeds, the next hangs). Re-attach
            // without reinstalling — the collector is already on the page — so
            // this eval is the first one on a fresh socket.
            let fresh = Cdp::connect_no_install(self.port, Some(self.target_id.as_str()))?;
            *self = fresh;
            self.installed = false;
        }
        let r = self.eval_raw(expression)?;
        self.installed = true;
        Ok(r)
    }

    fn eval_raw(&mut self, expression: &str) -> Result<Value, String> {
        let r = self.request(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
                "userGesture": true,
            }),
        )?;
        if let Some(ex) = r.get("exceptionDetails") {
            let text = ex
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Runtime error");
            let desc = ex
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("");
            return Err(if desc.is_empty() {
                text.to_string()
            } else {
                format!("{text}: {desc}")
            });
        }
        Ok(r.get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn entries(&mut self) -> Result<Vec<Value>, String> {
        let v = self.eval("window.__jarvisCollect()")?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    pub fn navigate(&mut self, url: &str) -> Result<(), String> {
        let r = self.request("Page.navigate", json!({"url": url}))?;
        if let Some(e) = r.get("errorText").and_then(Value::as_str) {
            return Err(e.to_string());
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let ready = self
                .eval("document.readyState")
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            if ready == "complete" {
                self.url = self
                    .eval("location.href")
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| url.to_string());
                self.title = self
                    .eval("document.title")
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("browser navigation timed out".to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn state(&mut self) -> Result<Value, String> {
        let entries = self.entries()?;
        let text = entries
            .iter()
            .map(entry_text)
            .collect::<Vec<_>>()
            .join("\n");
        Ok(json!({"ok": true, "data": {"text": text, "entries": entries}}))
    }

    pub fn extract(&mut self) -> Result<Value, String> {
        let v = self.eval(
            r#"(function(){return {title:document.title,url:location.href,text:(document.body?document.body.innerText:'').slice(0,12000)}})()"#,
        )?;
        let text = v
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(json!({
            "ok": true,
            "data": {
                "url": v.get("url").and_then(Value::as_str).unwrap_or_default(),
                "title": v.get("title").and_then(Value::as_str).unwrap_or_default(),
                "content": text,
                "text": text
            }
        }))
    }

    pub fn screenshot(&mut self, path: Option<&str>) -> Result<Value, String> {
        let r = self.request("Page.captureScreenshot", json!({"format": "png"}))?;
        let data = r
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "screenshot response missing data".to_string())?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("screenshot base64: {e}"))?;
        let p = match path {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => {
                let dir = std::env::var("JARVIS_SCREENSHOT_DIR")
                    .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().to_string());
                let _ = std::fs::create_dir_all(&dir);
                format!("{dir}/jarvis-{}.png", std::process::id())
            }
        };
        std::fs::write(&p, bytes).map_err(|e| format!("write screenshot: {e}"))?;
        Ok(json!({"ok": true, "data": {"text": format!("Saved screenshot to {p}"), "path": p}}))
    }

    pub fn wait(&mut self, selector: Option<&str>, timeout_ms: u64) -> Result<Value, String> {
        let sel = match selector {
            Some(s) if !s.is_empty() => s,
            _ => {
                std::thread::sleep(Duration::from_secs(1));
                return Ok(ok_text("Waited 1 second."));
            }
        };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1000));
        let expr = format!(
            "(function(){{const el=document.querySelector({}); if(!el) return false; const r=el.getBoundingClientRect(); return !!(r.width||r.height);}})()",
            js_string(sel)
        );
        loop {
            if self.eval(&expr)?.as_bool().unwrap_or(false) {
                return Ok(ok_text(format!("Element appeared: {sel}")));
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out waiting for {sel}"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn keys(&mut self, key: &str) -> Result<Value, String> {
        let (key_name, code, vk, text, modifiers) = key_event(key)?;
        let mut down = json!({
            "type": "keyDown",
            "key": key_name,
            "code": code,
            "windowsVirtualKeyCode": vk,
            "nativeVirtualKeyCode": vk,
            "modifiers": modifiers,
        });
        if let Some(t) = &text {
            down["text"] = json!(t);
            down["unmodifiedText"] = json!(t);
        }
        self.request("Input.dispatchKeyEvent", down)?;
        let mut up = json!({
            "type": "keyUp",
            "key": key_name,
            "code": code,
            "windowsVirtualKeyCode": vk,
            "nativeVirtualKeyCode": vk,
            "modifiers": modifiers,
        });
        if let Some(t) = &text {
            up["text"] = json!(t);
            up["unmodifiedText"] = json!(t);
        }
        self.request("Input.dispatchKeyEvent", up)?;
        Ok(ok_text(format!("Pressed {key}")))
    }

    pub fn scroll(&mut self, direction: &str) -> Result<Value, String> {
        let expr = match direction.to_lowercase().as_str() {
            "up" => "window.scrollBy(0, -window.innerHeight)",
            "down" => "window.scrollBy(0, window.innerHeight)",
            "top" | "home" => "window.scrollTo(0, 0)",
            "bottom" | "end" => {
                "window.scrollTo(0, document.body ? document.body.scrollHeight : 0)"
            }
            other => {
                return Err(format!(
                    "unknown scroll direction {other} (use up/down/top/bottom)"
                ))
            }
        };
        self.eval(&expr)?;
        Ok(ok_text(format!("Scrolled {direction}.")))
    }

    pub fn back(&mut self) -> Result<Value, String> {
        let h = self.request("Page.getNavigationHistory", json!({}))?;
        let idx = h.get("currentIndex").and_then(Value::as_u64).unwrap_or(0);
        let entries = h
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "navigation history missing".to_string())?;
        if idx == 0 {
            return Err("no history to go back to".to_string());
        }
        let entry = entries
            .get((idx - 1) as usize)
            .ok_or_else(|| "history entry missing".to_string())?;
        let id = entry
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "history entry id missing".to_string())?;
        self.request("Page.navigateToHistoryEntry", json!({"entryId": id}))?;
        self.wait_ready(2.0)?;
        Ok(ok_text("Went back."))
    }

    pub fn forward(&mut self) -> Result<Value, String> {
        let h = self.request("Page.getNavigationHistory", json!({}))?;
        let idx = h.get("currentIndex").and_then(Value::as_u64).unwrap_or(0);
        let entries = h
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "navigation history missing".to_string())?;
        if idx + 1 >= entries.len() as u64 {
            return Err("no history to go forward to".to_string());
        }
        let entry = entries
            .get((idx + 1) as usize)
            .ok_or_else(|| "history entry missing".to_string())?;
        let id = entry
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "history entry id missing".to_string())?;
        self.request("Page.navigateToHistoryEntry", json!({"entryId": id}))?;
        self.wait_ready(2.0)?;
        Ok(ok_text("Went forward."))
    }

    pub fn reload(&mut self) -> Result<Value, String> {
        self.request("Page.reload", json!({}))?;
        self.wait_ready(2.0)?;
        Ok(ok_text("Reloaded."))
    }

    fn wait_ready(&mut self, timeout: f64) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout);
        loop {
            if self
                .eval("document.readyState")
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                == Some("complete".to_string())
            {
                self.url = self
                    .eval("location.href")
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                self.title = self
                    .eval("document.title")
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("page load timed out".to_string());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn mouse(
        &mut self,
        x: f64,
        y: f64,
        typ: &str,
        button: &str,
        click_count: u32,
        buttons: u32,
    ) -> Result<(), String> {
        self.request(
            "Input.dispatchMouseEvent",
            json!({
                "type": typ,
                "x": x,
                "y": y,
                "button": button,
                "clickCount": click_count,
                "buttons": buttons,
                "pointerType": "mouse",
            }),
        )?;
        Ok(())
    }

    fn click_expr(&mut self, expr: &str) -> Result<Value, String> {
        let coords_js = CLICK_COORDS_JS.replace("__EXPR__", expr);
        let v = self.eval(&coords_js)?;
        if v.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let x = v.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = v.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let name = v.get("name").and_then(Value::as_str).unwrap_or("");
            self.mouse(x, y, "mouseMoved", "none", 0, 0)?;
            self.mouse(x, y, "mousePressed", "left", 1, 1)?;
            self.mouse(x, y, "mouseReleased", "left", 1, 1)?;
            return Ok(ok_text(format!("Clicked {name}")));
        }
        let dom_js = CLICK_DOM_JS.replace("__EXPR__", expr);
        let r = self.eval(&dom_js)?;
        if r.as_str() == Some("dom-clicked") {
            return Ok(ok_text("Clicked via DOM"));
        }
        Err(format!("cannot click element: {r}"))
    }

    pub fn click_index(&mut self, index: usize) -> Result<Value, String> {
        let expr = format!("window.__jarvisNodes()[{}].el", index);
        self.click_expr(&expr)
    }

    fn hover_expr(&mut self, expr: &str) -> Result<Value, String> {
        let coords_js = CLICK_COORDS_JS.replace("__EXPR__", expr);
        let v = self.eval(&coords_js)?;
        if v.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let x = v.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = v.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            self.mouse(x, y, "mouseMoved", "none", 0, 0)?;
            return Ok(ok_text("Moved mouse over element"));
        }
        let js = MOUSEOVER_JS.replace("__EXPR__", expr);
        let r = self.eval(&js)?;
        if r.as_str() == Some("hovered") {
            return Ok(ok_text("Hovered element"));
        }
        Err(format!("cannot hover element: {r}"))
    }

    pub fn hover_index(&mut self, index: usize) -> Result<Value, String> {
        let expr = format!("window.__jarvisNodes()[{}].el", index);
        self.hover_expr(&expr)
    }

    fn type_expr(&mut self, expr: &str, text: &str) -> Result<Value, String> {
        if text.is_empty() {
            return Err("no text to type".to_string());
        }
        let js = TYPE_JS.replace("__EXPR__", expr);
        let r = self.eval(&js)?;
        if r.as_str() != Some("focused") {
            return Err(format!("cannot type into element: {r}"));
        }
        self.request("Input.insertText", json!({"text": text}))?;
        Ok(ok_text(format!(
            "Typed {} character(s)",
            text.chars().count()
        )))
    }

    pub fn type_index(&mut self, index: usize, text: &str) -> Result<Value, String> {
        let expr = format!("window.__jarvisNodes()[{}].el", index);
        self.type_expr(&expr, text)
    }

    fn type_focused(&mut self, text: &str) -> Result<Value, String> {
        if text.is_empty() {
            return Err("no text to type".to_string());
        }
        self.request("Input.insertText", json!({"text": text}))?;
        Ok(ok_text(format!(
            "Typed {} character(s) into focused element",
            text.chars().count()
        )))
    }

    fn fill_expr(&mut self, expr: &str, payload: &str) -> Result<Value, String> {
        if payload.is_empty() {
            return Err("no value to fill".to_string());
        }
        let js = FILL_JS
            .replace("__EXPR__", expr)
            .replace("__PAYLOAD__", &js_string(payload));
        let r = self.eval(&js)?;
        let s = r.as_str().unwrap_or("");
        if matches!(s, "missing" | "not editable" | "option not found") {
            Err(format!("cannot fill element: {s}"))
        } else {
            Ok(ok_text(format!("Filled element with {s}")))
        }
    }

    pub fn fill_index(&mut self, index: usize, payload: &str) -> Result<Value, String> {
        let expr = format!("window.__jarvisNodes()[{}].el", index);
        self.fill_expr(&expr, payload)
    }

    fn check_expr(&mut self, expr: &str, want: bool) -> Result<Value, String> {
        let js = CHECK_JS
            .replace("__EXPR__", expr)
            .replace("__WANT__", if want { "true" } else { "false" });
        let r = self.eval(&js)?;
        let s = r.as_str().unwrap_or("");
        if s == "missing" || s == "not a toggle" {
            Err(format!("cannot check element: {s}"))
        } else {
            Ok(ok_text(if want {
                "Checked element"
            } else {
                "Unchecked element"
            }))
        }
    }

    pub fn check_index(&mut self, index: usize, want: bool) -> Result<Value, String> {
        let expr = format!("window.__jarvisNodes()[{}].el", index);
        self.check_expr(&expr, want)
    }

    pub fn find_index(&mut self, description: &str, want_value: bool, verb: &str) -> Option<usize> {
        let entries = self.entries().ok()?;
        let tokens: Vec<String> = description
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() > 1)
            .map(String::from)
            .collect();
        if tokens.is_empty() {
            return None;
        }
        let desc = description.to_lowercase();
        let mut best: Option<(f64, usize)> = None;
        for e in &entries {
            let name = e
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let text = e
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let value = e
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let hay = format!("{name} {text} {value}");
            let mut hits = 0usize;
            for t in &tokens {
                if hay.contains(t.as_str()) {
                    hits += 1;
                }
            }
            if hits == 0 {
                continue;
            }
            let role = e.get("role").and_then(Value::as_str).unwrap_or("");
            let tag = e.get("tag").and_then(Value::as_str).unwrap_or("");
            let mut score = hits as f64;
            if matches!(verb, "type" | "fill" | "select")
                && !matches!(role, "textbox" | "combobox" | "slider")
                && tag != "input"
                && tag != "textarea"
            {
                score -= 1.0;
            }
            if want_value && value.contains(&desc) {
                score += 2.0;
            }
            if name == desc {
                score += 3.0;
            }
            let idx = e.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, idx));
            }
        }
        best.map(|(_, i)| i)
    }

    fn preview(&mut self) -> String {
        self.entries()
            .ok()
            .map(|es| {
                es.iter()
                    .take(20)
                    .map(entry_text)
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .unwrap_or_default()
    }

    pub fn element(&mut self, verb: &str, args: &[String], _fallback: bool) -> Value {
        let loc = parse_locator(args, verb);
        let selector_expr = loc
            .selector
            .as_ref()
            .map(|s| format!("document.querySelector({})", js_string(s)));
        let index = if let Some(i) = loc.index {
            Some(i)
        } else if let Some(expr) = &selector_expr {
            let resolve = RESOLVE_INDEX_JS.replace("__EXPR__", expr);
            match self
                .eval(&resolve)
                .ok()
                .and_then(|v| v.as_i64())
                .filter(|i| *i >= 0)
            {
                Some(i) => Some(i as usize),
                None => return self.act_selector(verb, &loc),
            }
        } else {
            None
        };
        let index = match index {
            Some(i) => Some(i),
            None => {
                if loc.selector.is_some() {
                    return self.act_selector(verb, &loc);
                }
                let desc = loc
                    .name
                    .clone()
                    .or_else(|| loc.text.clone())
                    .unwrap_or_default();
                if !desc.is_empty() {
                    match self.find_index(&desc, loc.value.is_some(), verb) {
                        Some(i) => Some(i),
                        None => {
                            return json!({"ok": false, "error": {"message": format!(
                                "no element matching \"{desc}\"; visible elements: {}",
                                self.preview()
                            )}})
                        }
                    }
                } else if verb == "type" {
                    let text = loc.type_payload.clone().unwrap_or_default();
                    return match self.type_focused(&text) {
                        Ok(v) => v,
                        Err(e) => err(e),
                    };
                } else {
                    return err("no element locator or index");
                }
            }
        };
        let i = index.unwrap();
        let result = match verb {
            "click" => self.click_index(i),
            "type" => {
                let text = loc
                    .type_payload
                    .clone()
                    .or(loc.text.clone())
                    .unwrap_or_default();
                self.type_index(i, &text)
            }
            "fill" => {
                let payload = loc
                    .fill_payload
                    .clone()
                    .or(loc.value.clone())
                    .unwrap_or_default();
                self.fill_index(i, &payload)
            }
            "select" => {
                let option = loc.option.clone().or(loc.value).unwrap_or_default();
                self.fill_index(i, &option)
            }
            "check" | "uncheck" => self.check_index(i, verb == "check"),
            "hover" => self.hover_index(i),
            "upload" => Err("upload is not implemented by the CDP backend".to_string()),
            other => Err(format!("unknown browser action {other}")),
        };
        match result {
            Ok(v) => v,
            Err(e) => err(e),
        }
    }

    fn act_selector(&mut self, verb: &str, loc: &Locator) -> Value {
        let Some(sel) = &loc.selector else {
            return err("no element locator or index");
        };
        let expr = format!("document.querySelector({})", js_string(sel));
        let result = match verb {
            "click" => self.click_expr(&expr),
            "hover" => self.hover_expr(&expr),
            "type" => {
                let text = loc
                    .type_payload
                    .clone()
                    .or(loc.text.clone())
                    .unwrap_or_default();
                self.type_expr(&expr, &text)
            }
            "fill" | "select" => {
                let payload = if verb == "select" {
                    loc.option
                        .clone()
                        .or(loc.fill_payload.clone())
                        .or(loc.value.clone())
                } else {
                    loc.fill_payload.clone().or(loc.value.clone())
                }
                .unwrap_or_default();
                self.fill_expr(&expr, &payload)
            }
            "check" | "uncheck" => self.check_expr(&expr, verb == "check"),
            "upload" => Err("upload is not implemented by the CDP backend".to_string()),
            other => Err(format!("unknown browser action {other}")),
        };
        match result {
            Ok(v) => v,
            Err(e) => err(e),
        }
    }

    pub fn cmd(&mut self, args: &[String]) -> Value {
        if args.is_empty() {
            return err("empty browser command");
        }
        match args[0].as_str() {
            "state" => match self.state() {
                Ok(v) => v,
                Err(e) => err(e),
            },
            "extract" => match self.extract() {
                Ok(v) => v,
                Err(e) => err(e),
            },
            "eval" => match args.get(1) {
                Some(js) => match self.eval(js) {
                    Ok(v) => {
                        let text = if v.is_string() {
                            v.as_str().unwrap_or_default().to_string()
                        } else {
                            v.to_string()
                        };
                        json!({"ok": true, "data": {"text": text, "value": v}})
                    }
                    Err(e) => err(e),
                },
                None => err("eval needs JS"),
            },
            "find" => self.find_command(&args[1..]),
            "keys" => match args.get(1) {
                Some(k) => match self.keys(k) {
                    Ok(v) => v,
                    Err(e) => err(e),
                },
                None => err("keys needs a key name"),
            },
            "scroll" => match args.get(1) {
                Some(d) => match self.scroll(d) {
                    Ok(v) => v,
                    Err(e) => err(e),
                },
                None => err("scroll needs up/down/top/bottom"),
            },
            "back" => match self.back() {
                Ok(v) => v,
                Err(e) => err(e),
            },
            "forward" => match self.forward() {
                Ok(v) => v,
                Err(e) => err(e),
            },
            "reload" => match self.reload() {
                Ok(v) => v,
                Err(e) => err(e),
            },
            "screenshot" => {
                let path = args.get(1).map(|s| s.as_str());
                match self.screenshot(path) {
                    Ok(v) => v,
                    Err(e) => err(e),
                }
            }
            "wait" => {
                let selector = args.get(1).filter(|s| !s.starts_with("--"));
                let timeout = args
                    .windows(2)
                    .find(|w| w[0] == "--timeout")
                    .and_then(|w| w[1].parse::<u64>().ok())
                    .unwrap_or(10_000);
                match self.wait(selector.map(|s| s.as_str()), timeout) {
                    Ok(v) => v,
                    Err(e) => err(e),
                }
            }
            "type" | "click" | "fill" | "select" | "check" | "uncheck" | "hover" | "upload" => {
                let mut a = vec![args[0].clone()];
                a.extend(args[1..].iter().cloned());
                self.element(&a[0], &a[1..], true)
            }
            other => err(format!("unknown browser command {other}")),
        }
    }

    fn find_command(&mut self, args: &[String]) -> Value {
        let mut selector: Option<String> = None;
        let mut role: Option<String> = None;
        let mut name: Option<String> = None;
        let mut text: Option<String> = None;
        let mut value: Option<String> = None;
        let mut positional: Option<String> = None;
        let mut i = 0usize;
        while i < args.len() {
            match args[i].as_str() {
                "--selector" => {
                    i += 1;
                    selector = args.get(i).cloned();
                }
                "--role" => {
                    i += 1;
                    role = args.get(i).cloned();
                }
                "--name" => {
                    i += 1;
                    name = args.get(i).cloned();
                }
                "--text" => {
                    i += 1;
                    text = args.get(i).cloned();
                }
                "--value" => {
                    i += 1;
                    value = args.get(i).cloned();
                }
                other if other.starts_with('-') => {
                    i += 1;
                }
                other => {
                    if positional.is_none() {
                        positional = Some(other.to_string());
                    }
                    i += 1;
                }
            }
            i += 1;
        }
        let entries = match self.entries() {
            Ok(e) => e,
            Err(e) => return err(e),
        };
        let filtered: Vec<Value> = if let Some(sel) = &selector {
            let expr = format!(
                "(function(){{return Array.from(document.querySelector({}) ? [document.querySelector({})] : []).map(el => window.__jarvisDescribe(el));}})()",
                js_string(sel),
                js_string(sel)
            );
            match self.eval(&expr) {
                Ok(Value::Array(a)) => a,
                _ => Vec::new(),
            }
        } else {
            let desc = name
                .clone()
                .or(text.clone())
                .or_else(|| positional.clone())
                .unwrap_or_default();
            entries
                .iter()
                .filter(|e| {
                    if let Some(r) = &role {
                        let er = e.get("role").and_then(Value::as_str).unwrap_or("");
                        if !er.to_lowercase().contains(&r.to_lowercase()) {
                            return false;
                        }
                    }
                    if let Some(v) = &value {
                        let ev = e
                            .get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase();
                        if !ev.contains(&v.to_lowercase()) {
                            return false;
                        }
                    }
                    if desc.is_empty() {
                        return true;
                    }
                    let d = desc.to_lowercase();
                    let hay = format!(
                        "{} {} {}",
                        e.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase(),
                        e.get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase(),
                        e.get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase()
                    );
                    d.split(|c: char| !c.is_alphanumeric())
                        .filter(|t| t.len() > 1)
                        .all(|t| hay.contains(t))
                })
                .cloned()
                .collect()
        };
        let text = filtered
            .iter()
            .take(50)
            .map(entry_text)
            .collect::<Vec<_>>()
            .join("\n");
        json!({"ok": true, "data": {"text": text, "entries": filtered}})
    }
}

const CLICK_COORDS_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return null;
  el.scrollIntoView({block:'center'});
  const r = el.getBoundingClientRect();
  if (!r.width && !r.height) return {ok:false, reason:'no size'};
  return {ok:true, x:r.left+r.width/2, y:r.top+r.height/2, tag:el.tagName.toLowerCase(), name:(el.innerText||el.value||'').trim().slice(0,80)};
})()"#;

const CLICK_DOM_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return 'missing';
  el.click();
  return 'dom-clicked';
})()"#;

const MOUSEOVER_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return 'missing';
  el.dispatchEvent(new MouseEvent('mouseover', {bubbles:true}));
  return 'hovered';
})()"#;

const TYPE_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return 'missing';
  if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el.isContentEditable)) return 'not editable';
  el.focus();
  return 'focused';
})()"#;

const FILL_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return 'missing';
  const v = __PAYLOAD__;
  if (el.tagName === 'SELECT') {
    const opts = Array.from(el.options);
    const opt = opts.find(o => o.value === v || o.text.trim() === v);
    if (!opt) return 'option not found';
    el.selectedIndex = opt.index;
    el.dispatchEvent(new Event('input', {bubbles:true}));
    el.dispatchEvent(new Event('change', {bubbles:true}));
    return 'selected';
  }
  if (el.type === 'checkbox' || el.type === 'radio') {
    const want = (v === true || v === 'true' || v === 'on' || v === '1');
    if (el.checked !== want) el.click();
    return 'toggled';
  }
  if (el.isContentEditable) {
    el.focus();
    document.execCommand('selectAll');
    document.execCommand('insertText', false, v);
    return 'filled';
  }
  if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)) return 'not editable';
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
  setter.call(el, v);
  el.dispatchEvent(new Event('input', {bubbles:true}));
  el.dispatchEvent(new Event('change', {bubbles:true}));
  return 'filled';
})()"#;

const CHECK_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return 'missing';
  if (!(el.type === 'checkbox' || el.type === 'radio')) return 'not a toggle';
  const want = __WANT__;
  if (el.checked !== want) el.click();
  return 'ok';
})()"#;

const RESOLVE_INDEX_JS: &str = r#"(function(){
  const el = __EXPR__;
  if (!el) return -1;
  return window.__jarvisIndex(el);
})()"#;

fn key_event(key: &str) -> Result<(String, String, u32, Option<String>, u32), String> {
    let mut modifiers = 0u32;
    let mut rest = key.trim().to_lowercase();
    let parts: Vec<&str> = rest.split('+').collect();
    if parts.len() > 1 {
        for p in &parts[..parts.len() - 1] {
            match *p {
                "ctrl" | "control" => modifiers |= 2,
                "alt" => modifiers |= 1,
                "shift" => modifiers |= 8,
                "meta" | "win" | "cmd" => modifiers |= 4,
                _ => {}
            }
        }
        rest = parts[parts.len() - 1].to_string();
    }
    let (name, code, vk, text) = match rest.as_str() {
        "enter" | "return" => ("Enter", "Enter", 13u32, Some("\r".to_string())),
        "escape" | "esc" => ("Escape", "Escape", 27, None),
        "tab" => ("Tab", "Tab", 9, None),
        "backspace" => ("Backspace", "Backspace", 8, None),
        "delete" | "del" => ("Delete", "Delete", 46, None),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, None),
        "pageup" => ("PageUp", "PageUp", 33, None),
        "pagedown" => ("PageDown", "PageDown", 34, None),
        "home" => ("Home", "Home", 36, None),
        "end" => ("End", "End", 35, None),
        " " | "space" => ("Space", "Space", 32, Some(" ".to_string())),
        "shift" => ("Shift", "ShiftLeft", 16, None),
        "ctrl" | "control" => ("ControlLeft", "ControlLeft", 17, None),
        "alt" => ("AltLeft", "AltLeft", 18, None),
        "meta" | "win" | "cmd" => ("MetaLeft", "MetaLeft", 91, None),
        _ if rest.chars().count() == 1 => {
            let c = rest.chars().next().unwrap();
            ("x", "x", 0, Some(c.to_string()))
        }
        other => return Err(format!("unsupported key {other}")),
    };
    if text.is_some() && modifiers & 8 != 0 && name.chars().count() == 1 {
        // Keep the character's case; shift is already in the modifier mask.
    }
    let single = rest.chars().count() == 1;
    let (name, code) = if single {
        let c = rest.chars().next().unwrap();
        (c.to_string(), c.to_string())
    } else {
        (name.to_string(), code.to_string())
    };
    let shift = if text
        .as_deref()
        .map(|t| t.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
        .unwrap_or(false)
        && !matches!(
            rest.as_str(),
            "shift" | "ctrl" | "control" | "alt" | "meta" | "win" | "cmd"
        ) {
        8
    } else {
        0
    };
    Ok((name, code, vk, text, modifiers | shift))
}
