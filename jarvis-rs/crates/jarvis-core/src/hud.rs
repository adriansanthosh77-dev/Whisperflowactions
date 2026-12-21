//! Localhost WebSocket feed for the HUD (rune-hud / Electron overlay).
//!
//! The Rust listener is the publisher; the HUD only subscribes. Messages:
//!   {"type":"state","state":"listening|executing|success|error","message":"..."}
//!   {"type":"caption","text":"...","final":false}
//!   {"type":"command","transcript":"...","tier":"fast","ops":"launch_app|type","exec_ok":true,"verification":"pending"}
//!   {"type":"verification","transcript":"...","op":"launch_app","verified":true,"detail":"..."}
//!
//! Loopback only; this is a local dev/trust surface, not an API.

use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{accept, Message, WebSocket};

type WS = WebSocket<TcpStream>;
type ClientWS = WebSocket<MaybeTlsStream<TcpStream>>;

enum Hub {
    Server(Arc<Mutex<Vec<WS>>>),
    Client(Mutex<Option<ClientWS>>),
}

static HUB: OnceLock<Hub> = OnceLock::new();

/// Start a WebSocket server on 127.0.0.1:port (falling through a few ports if
/// busy, e.g. because overlay.py still holds 9223). Returns the port bound,
/// or 0 on failure. Call before any publish.
pub fn start_server(preferred: u16) -> u16 {
    for p in [preferred, preferred + 1, preferred + 2, preferred + 3, preferred + 4] {
        let listener = match TcpListener::bind(("127.0.0.1", p)) {
            Ok(l) => l,
            Err(_) => continue,
        };
        let actual = listener.local_addr().map(|a| a.port()).unwrap_or(p);
        let clients = Arc::new(Mutex::new(Vec::<WS>::new()));
        let _ = HUB.set(Hub::Server(Arc::clone(&clients)));
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else { continue };
                if let Ok(ws) = accept(stream) {
                    if let Ok(mut g) = clients.lock() {
                        g.push(ws);
                    }
                }
            }
        });
        return actual;
    }
    0
}

/// Attach this process as a HUD client (the wake loop publishing to the
/// server started by `jarvis live`).
pub fn attach(url: &str) -> bool {
    if let Ok((ws, _)) = tungstenite::connect(url) {
        let _ = HUB.set(Hub::Client(Mutex::new(Some(ws))));
        true
    } else {
        false
    }
}

pub fn publish(v: serde_json::Value) {
    let Ok(text) = serde_json::to_string(&v) else { return };
    match HUB.get() {
        Some(Hub::Server(clients)) => {
            if let Ok(mut g) = clients.lock() {
                g.retain_mut(|ws| ws.send(Message::text(text.clone())).is_ok());
            }
        }
        Some(Hub::Client(client)) => {
            if let Ok(mut g) = client.lock() {
                if let Some(ws) = g.as_mut() {
                    if ws.send(Message::text(text)).is_err() {
                        *g = None;
                    }
                }
            }
        }
        None => {}
    }
}

pub fn state(state: &str, message: &str) {
    publish(serde_json::json!({
        "type": "state",
        "state": state,
        "message": message,
        "fullscreen": false,
    }));
}

pub fn caption(text: &str, final_caption: bool) {
    publish(serde_json::json!({
        "type": "caption",
        "text": text,
        "final": final_caption,
    }));
}

pub fn command(
    transcript: &str,
    tier: &str,
    ops: &[String],
    exec_ok: bool,
    verification: &str,
) {
    publish(serde_json::json!({
        "type": "command",
        "transcript": transcript,
        "tier": tier,
        "ops": ops,
        "exec_ok": exec_ok,
        "verification": verification,
    }));
}

pub fn verification_event(
    transcript: &str,
    op: &str,
    verified: bool,
    detail: &str,
) {
    publish(serde_json::json!({
        "type": "verification",
        "transcript": transcript,
        "op": op,
        "verified": verified,
        "detail": detail,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn server_publishes_to_connected_client() {
        let port = start_server(0);
        assert!(port > 0, "server did not bind");
        let (mut ws, _) = tungstenite::connect(&format!("ws://127.0.0.1:{port}")).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        publish(serde_json::json!({"type": "state", "state": "success", "message": "hi"}));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let out = match ws.read() {
                Ok(Message::Text(t)) => t.to_string(),
                Ok(_) => String::new(),
                Err(e) => format!("ERR {e}"),
            };
            let _ = tx.send(out);
        });
        let text = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("no hud message")
            .clone();
        assert!(text.contains("success"), "got {text}");
    }
}