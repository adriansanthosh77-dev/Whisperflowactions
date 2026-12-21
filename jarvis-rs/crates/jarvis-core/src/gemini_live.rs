//! Gemini Live API session — the Skydive-style loop.
//!
//! One WebSocket carries continuous mic audio (16 kHz PCM) and ~1 fps
//! screen frames (JPEG) to `gemini-*-live`; the model replies with native
//! audio (played through the shared rodio sink) and function calls, which
//! we map onto the existing op set and run through `PcExecutor` — so every
//! safety gate still applies.
//!
//! Single-threaded: the socket is polled with a short read timeout inside
//! the main loop, so mic/screen/tool handling all happen on one thread.
//!
//! Env:
//!   GEMINI_API_KEY / GOOGLE_API_KEY   — AI Studio key (free tier works)
//!   JARVIS_LIVE_MODEL / GEMINI_LIVE_MODEL — default `gemini-3.8-live`
//!   JARVIS_LIVE_VOICE                 — default `Aoede`
//!   JARVIS_LIVE_FRAME_MS              — screen frame interval, default 1000
//!   JARVIS_LIVE_NO_VIDEO=1            — audio+tools only
//!   JARVIS_LIVE_DEBUG=1               — log raw server events

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

use crate::exec::PcExecutor;
use crate::op::Op;

const MIC_RATE: u32 = 16000;
const MIC_CHUNK: usize = 1600; // 100 ms @ 16 kHz
const READ_POLL_MS: u64 = 15;
const WS_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn wav_wrap(pcm: &[u8], rate: u32) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    w.extend_from_slice(pcm);
    w
}

/// Parse one server text frame into zero or more events.
enum Ev {
    Audio(Vec<u8>),
    InText(String),
    OutText(String),
    Tools(Vec<(String, String, Value)>),
    Interrupted,
    SetupDone,
    GoAway,
}

fn parse_server(text: &str) -> Vec<Ev> {
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if std::env::var("JARVIS_LIVE_DEBUG").is_ok() {
        eprintln!("[gemini] << {}", &text[..text.len().min(300)]);
    }
    let mut out = Vec::new();
    if v.get("setupComplete").is_some() {
        out.push(Ev::SetupDone);
    }
    if let Some(sc) = v.get("serverContent") {
        if sc.get("interrupted").and_then(|x| x.as_bool()) == Some(true) {
            out.push(Ev::Interrupted);
        }
        if let Some(t) = sc
            .get("inputTranscription")
            .and_then(|x| x.get("text"))
            .and_then(|x| x.as_str())
        {
            if !t.is_empty() {
                out.push(Ev::InText(t.to_string()));
            }
        }
        if let Some(t) = sc
            .get("outputTranscription")
            .and_then(|x| x.get("text"))
            .and_then(|x| x.as_str())
        {
            if !t.is_empty() {
                out.push(Ev::OutText(t.to_string()));
            }
        }
        if let Some(parts) = sc
            .get("modelTurn")
            .and_then(|x| x.get("parts"))
            .and_then(|x| x.as_array())
        {
            for p in parts {
                let inline = match p.get("inlineData") {
                    Some(d) => d,
                    None => continue,
                };
                let mime = inline
                    .get("mimeType")
                    .and_then(|m| m.as_str())
                    .unwrap_or("");
                if mime.starts_with("audio/") {
                    if let Some(data) = inline.get("data").and_then(|d| d.as_str()) {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                            out.push(Ev::Audio(bytes));
                        }
                    }
                }
            }
        }
    }
    if let Some(calls) = v
        .get("toolCall")
        .and_then(|x| x.get("functionCalls"))
        .and_then(|x| x.as_array())
    {
        let mut tools = Vec::new();
        for c in calls {
            let id = c
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let name = c
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let args = c.get("args").cloned().unwrap_or(json!({}));
            if !name.is_empty() {
                tools.push((id, name, args));
            }
        }
        if !tools.is_empty() {
            out.push(Ev::Tools(tools));
        }
    }
    if v.get("goAway").is_some() {
        out.push(Ev::GoAway);
    }
    out
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

/// Map a Gemini function call onto a JARVIS op. Returns None for unknown tools.
fn tool_to_op(name: &str, args: &Value) -> Option<Op> {
    let mut data = serde_json::Map::new();
    macro_rules! put {
        ($k:expr, $v:expr) => {{
            data.insert($k.to_string(), $v);
        }};
    }
    match name {
        "get_current_time" => put!("operation", json!("get_current_time")),
        "get_current_date" => put!("operation", json!("get_current_date")),
        "launch_app" => {
            put!("operation", json!("launch_app"));
            if let Some(a) = arg_str(args, "app") {
                put!("app", json!(a));
            }
            if let Some(u) = arg_str(args, "url") {
                put!("url", json!(u));
            }
        }
        "open_url" => {
            if let Some(u) = arg_str(args, "url") {
                put!("operation", json!("launch_app"));
                put!("url", json!(u));
            } else {
                return None;
            }
        }
        "web_task" => {
            if let Some(t) = arg_str(args, "task") {
                put!("operation", json!("web_task"));
                put!("goal", json!(t));
            } else {
                return None;
            }
        }
        "type_text" => {
            if let Some(t) = arg_str(args, "text") {
                put!("operation", json!("type"));
                put!("text", json!(t));
            } else {
                return None;
            }
        }
        "press_key" => {
            if let Some(k) = arg_str(args, "key") {
                put!("operation", json!("press"));
                put!("key", json!(k));
            } else {
                return None;
            }
        }
        "hotkey" => {
            if let Some(keys) = args.get("keys").and_then(|v| v.as_array()) {
                let keys: Vec<Value> = keys
                    .iter()
                    .filter_map(|k| k.as_str().map(|s| json!(s)))
                    .collect();
                if keys.is_empty() {
                    return None;
                }
                put!("operation", json!("hotkey"));
                put!("keys", json!(keys));
            } else {
                return None;
            }
        }
        "volume_control" => {
            let op = match arg_str(args, "action").as_deref() {
                Some("up") => "volume_up",
                Some("down") => "volume_down",
                Some("mute") => "mute",
                Some("unmute") => "unmute",
                _ => return None,
            };
            put!("operation", json!(op));
        }
        "media_control" => {
            let op = match arg_str(args, "action").as_deref() {
                Some("play_pause") | Some("toggle") => "media_play_pause",
                Some("next") => "media_next",
                Some("previous") | Some("prev") => "media_previous",
                Some("play") => "media_play",
                Some("pause") => "media_pause",
                _ => return None,
            };
            put!("operation", json!(op));
        }
        "brightness" => {
            let op = match arg_str(args, "direction").as_deref() {
                Some("up") | Some("brighter") => "brightness_up",
                Some("down") | Some("dimmer") => "brightness_down",
                _ => return None,
            };
            put!("operation", json!(op));
        }
        "remember" => {
            if let Some(t) = arg_str(args, "text") {
                put!("operation", json!("remember"));
                put!("text", json!(t));
            } else {
                return None;
            }
        }
        "search_memory" => {
            if let Some(q) = arg_str(args, "query") {
                put!("operation", json!("search_memory"));
                put!("query", json!(q));
            } else {
                return None;
            }
        }
        "add_reminder" => {
            if let Some(t) = arg_str(args, "text") {
                put!("operation", json!("reminder"));
                put!("text", json!(t));
                let mins = args.get("minutes").and_then(|v| v.as_f64()).unwrap_or(5.0);
                put!("delay_seconds", json!(mins * 60.0));
            } else {
                return None;
            }
        }
        "agent_task" => {
            if let Some(g) = arg_str(args, "goal") {
                put!("operation", json!("agent_task"));
                put!("goal", json!(g));
            } else {
                return None;
            }
        }
        "take_screenshot" => put!("operation", json!("screenshot")),
        "wait_seconds" => {
            let secs = args.get("seconds").and_then(|v| v.as_f64()).unwrap_or(1.0);
            put!("operation", json!("wait"));
            put!("seconds", json!(secs));
        }
        _ => return None,
    }
    Some(Op::pc(data))
}

fn decl(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": desc,
        "parameters": {
            "type": "OBJECT",
            "properties": props,
            "required": required,
        }
    })
}

fn tool_decls() -> Vec<Value> {
    vec![
        decl("get_current_time", "Get the current local time.", json!({}), &[]),
        decl("get_current_date", "Get the current local date.", json!({}), &[]),
        decl(
            "launch_app",
            "Launch an application or open a URL in the default browser.",
            json!({
                "app": {"type": "STRING", "description": "App name, e.g. notepad, spotify, youtube"},
                "url": {"type": "STRING", "description": "Optional URL to open instead"}
            }),
            &[],
        ),
        decl("open_url", "Open a URL in the browser.", json!({"url": {"type": "STRING"}}), &["url"]),
        decl(
            "web_task",
            "Delegate a browser task to the web agent: searches, clicking, reading pages, multi-step browsing. Examples: 'search for lofi beats on youtube', 'find the top story on hacker news'.",
            json!({"task": {"type": "STRING", "description": "Natural-language web task"}}),
            &["task"],
        ),
        decl("type_text", "Type text into the focused window.", json!({"text": {"type": "STRING"}}), &["text"]),
        decl("press_key", "Press a single key, e.g. enter, escape, tab, f5.", json!({"key": {"type": "STRING"}}), &["key"]),
        decl(
            "hotkey",
            "Press a key combination.",
            json!({"keys": {"type": "ARRAY", "items": {"type": "STRING"}, "description": "e.g. [ctrl, c]"}}),
            &["keys"],
        ),
        decl(
            "volume_control",
            "Adjust system volume.",
            json!({"action": {"type": "STRING", "enum": ["up", "down", "mute", "unmute"]}}),
            &["action"],
        ),
        decl(
            "media_control",
            "Control media playback in the active media app.",
            json!({"action": {"type": "STRING", "enum": ["play_pause", "next", "previous", "play", "pause"]}}),
            &["action"],
        ),
        decl(
            "brightness",
            "Adjust screen brightness.",
            json!({"direction": {"type": "STRING", "enum": ["up", "down"]}}),
            &["direction"],
        ),
        decl(
            "remember",
            "Save a fact or preference to long-term memory.",
            json!({"text": {"type": "STRING", "description": "e.g. 'my favorite editor is helix'"}}),
            &["text"],
        ),
        decl("search_memory", "Search long-term memory for saved facts.", json!({"query": {"type": "STRING"}}), &["query"]),
        decl(
            "add_reminder",
            "Set a reminder spoken aloud after a delay.",
            json!({
                "text": {"type": "STRING"},
                "minutes": {"type": "NUMBER", "description": "Delay in minutes"}
            }),
            &["text"],
        ),
        decl(
            "agent_task",
            "Hand a complex multi-step goal to the autonomous agent loop. Use for anything needing several actions or decisions.",
            json!({"goal": {"type": "STRING"}}),
            &["goal"],
        ),
        decl("take_screenshot", "Take a screenshot of the screen.", json!({}), &[]),
        decl("wait_seconds", "Wait for a number of seconds (max 10).", json!({"seconds": {"type": "NUMBER"}}), &["seconds"]),
    ]
}

fn system_instruction() -> String {
    "You are JARVIS, a voice assistant running on the user's Windows PC. \
     You continuously hear the user through the microphone and see their screen \
     as roughly 1 fps JPEG frames. When the user asks you to do something, use \
     the provided tools to act on the computer — launch apps, browse the web, \
     type, press keys, control volume/media/brightness, remember facts, set \
     reminders, or delegate complex multi-step goals to agent_task. Keep spoken \
     replies short and natural. Check the screen when you need to know what is \
     in front of the user. For destructive or irreversible requests, confirm \
     with the user before acting."
        .to_string()
}

/// Capture the primary monitor, downscale to <=1024px wide, JPEG-encode.
fn screen_jpeg(monitor: &xcap::Monitor) -> Result<Vec<u8>, String> {
    let img = monitor
        .capture_image()
        .map_err(|e| format!("capture: {e}"))?;
    let (w, h) = (img.width(), img.height());
    let max_w = 1024u32;
    let rgba = if w > max_w {
        let nw = max_w;
        let nh = (h as u64 * max_w as u64 / w as u64) as u32;
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let dynimg = image::DynamicImage::ImageRgba8(rgba);
    let mut buf = Vec::new();
    dynimg
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut buf, 70,
        ))
        .map_err(|e| format!("jpeg: {e}"))?;
    Ok(buf)
}

/// Write a message, tolerating short socket back-pressure. Returns false on
/// fatal errors; WouldBlock messages are queued in `pending` for retry.
fn try_send(
    ws: &mut Ws,
    pending: &mut VecDeque<tungstenite::Message>,
    msg: tungstenite::Message,
) -> bool {
    // Finish any partially-written frame first.
    if !pending.is_empty() {
        loop {
            match ws.flush() {
                Ok(()) => break,
                Err(tungstenite::Error::Io(ref e))
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                {
                    return true; // try again next loop
                }
                Err(e) => {
                    eprintln!("[gemini] ws flush: {e}");
                    return false;
                }
            }
        }
    }
    match ws.write(msg.clone()) {
        Ok(()) => true,
        Err(tungstenite::Error::Io(ref e))
            if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
        {
            pending.push_back(msg);
            // Kick the pending frame so the queue drains.
            let _ = ws.flush();
            true
        }
        Err(e) => {
            eprintln!("[gemini] ws write: {e}");
            false
        }
    }
}

/// Handle a non-tool server event (transcripts, interrupts, goAway).
fn handle_event(ev: Ev) {
    match ev {
        Ev::SetupDone => eprintln!("[gemini] setup complete"),
        Ev::InText(t) => eprintln!("[gemini] you: {t}"),
        Ev::OutText(t) => eprintln!("[gemini] jarvis: {t}"),
        Ev::Interrupted => eprintln!("[gemini] (interrupted)"),
        Ev::GoAway => eprintln!("[gemini] server goAway — reconnect advised"),
        Ev::Audio(_) | Ev::Tools(_) => {}
    }
}

// ── Model audio staging ──────────────────────────────────────────────
// Chunks arrive as raw PCM16 @24kHz. We buffer per turn-ish and flush as
// WAV clips through the persistent rodio sink.

use std::cell::RefCell;
thread_local! {
    static AUDIO_BUF: RefCell<Vec<u8>> = RefCell::new(Vec::new());
    static AUDIO_TAIL: RefCell<Option<u8>> = RefCell::new(None);
}

fn audio_push(bytes: Vec<u8>) {
    AUDIO_TAIL.with(|tail| {
        AUDIO_BUF.with(|buf| {
            let mut buf = buf.borrow_mut();
            if let Some(t) = tail.borrow_mut().take() {
                buf.push(t);
            }
            buf.extend_from_slice(&bytes);
            if buf.len() % 2 == 1 {
                *tail.borrow_mut() = buf.pop();
            }
        });
    });
}

fn audio_flush() {
    AUDIO_BUF.with(|buf| {
        let pcm = buf.borrow_mut();
        if !pcm.is_empty() {
            let _ = crate::tts::play_wav_pub(&wav_wrap(&pcm, 24000));
        }
    });
}

/// Run the Gemini Live session. Blocks until the socket closes.
pub fn run() -> Result<(), String> {
    let key = std::env::var("GEMINI_API_KEY")
        .or_else(|_| std::env::var("GOOGLE_API_KEY"))
        .or_else(|_| std::env::var("GEMINI_LIVE_KEY"))
        .map_err(|_| {
            "no GEMINI_API_KEY — get a free key at https://aistudio.google.com/apikey".to_string()
        })?;
    let model = std::env::var("JARVIS_LIVE_MODEL")
        .or_else(|_| std::env::var("GEMINI_LIVE_MODEL"))
        .unwrap_or_else(|_| "gemini-3.8-live".to_string());
    let voice = std::env::var("JARVIS_LIVE_VOICE").unwrap_or_else(|_| "Aoede".to_string());
    let frame_ms: u64 = std::env::var("JARVIS_LIVE_FRAME_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let no_video = std::env::var("JARVIS_LIVE_NO_VIDEO").is_ok();

    let url = format!("{WS_URL}?key={key}");
    eprintln!("[gemini] connecting (model={model}, voice={voice}) ...");

    let (mut ws, _resp) =
        tungstenite::connect(&url).map_err(|e| format!("websocket connect: {e}"))?;
    // Tighten read timeout for the poll loop.
    match ws.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            s.set_read_timeout(Some(Duration::from_millis(READ_POLL_MS)))
                .ok();
        }
        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
            s.sock
                .set_read_timeout(Some(Duration::from_millis(READ_POLL_MS)))
                .ok();
        }
        _ => {}
    }

    let setup = json!({
        "setup": {
            "model": format!("models/{model}"),
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": voice}}
                }
            },
            "systemInstruction": {"parts": [{"text": system_instruction()}]},
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "tools": [{"functionDeclarations": tool_decls()}],
        }
    });
    if !try_send(
        &mut ws,
        &mut VecDeque::new(),
        tungstenite::Message::Text(setup.to_string().into()),
    ) {
        return Err("failed to send setup".into());
    }
    eprintln!("[gemini] session starting — speak naturally, Ctrl+C to quit");

    // Mic: reuse the wake-loop capture (cpal → mono f32 chunks).
    let (mic_rate, mic_rx) = crate::wake::start_mic()?;
    let mut resampler = if mic_rate != MIC_RATE as u32 {
        Some(
            sherpa_onnx::LinearResampler::create(mic_rate as i32, MIC_RATE as i32)
                .ok_or("resampler init failed")?,
        )
    } else {
        None
    };

    // Screen capture.
    let monitor = if no_video {
        None
    } else {
        match xcap::Monitor::all() {
            Ok(mut ms) => {
                let primary = ms.iter().position(|m| m.is_primary().unwrap_or(false));
                Some(match primary {
                    Some(i) => ms.swap_remove(i),
                    None => ms.swap_remove(0),
                })
            }
            Err(e) => {
                eprintln!("[gemini] screen capture unavailable ({e}) — audio only");
                None
            }
        }
    };

    let executor = PcExecutor::new();
    let mut pending: VecDeque<tungstenite::Message> = VecDeque::new();
    let mut pcm_pending: Vec<f32> = Vec::new();
    let mut last_frame = Instant::now() - Duration::from_secs(2);
    let mut last_status = Instant::now();
    let mut last_flush = Instant::now();

    loop {
        // ── 1. drain socket reads (each returns quickly on timeout) ──
        loop {
            match ws.read() {
                Ok(tungstenite::Message::Text(t)) => {
                    for ev in parse_server(&t) {
                        match ev {
                            Ev::Audio(b) => audio_push(b),
                            Ev::Tools(calls) => {
                                let mut responses = Vec::new();
                                for (id, name, args) in calls {
                                    eprintln!("[gemini] tool: {name} {args}");
                                    let result = match tool_to_op(&name, &args) {
                                        Some(op) => {
                                            let (ok, msg) = executor.execute(&op);
                                            if ok {
                                                format!("ok: {msg}")
                                            } else {
                                                format!("failed: {msg}")
                                            }
                                        }
                                        None => format!("failed: unknown tool '{name}'"),
                                    };
                                    responses.push(json!({
                                        "id": id,
                                        "name": name,
                                        "response": {"result": result}
                                    }));
                                }
                                let msg = tungstenite::Message::Text(
                                    json!({"toolResponse": {"functionResponses": responses}})
                                        .to_string()
                                        .into(),
                                );
                                if !try_send(&mut ws, &mut pending, msg) {
                                    return Err("ws write failed".into());
                                }
                            }
                            other => handle_event(other),
                        }
                    }
                }
                Ok(tungstenite::Message::Binary(b)) => {
                    if let Ok(t) = String::from_utf8(b.to_vec()) {
                        for ev in parse_server(&t) {
                            if let Ev::Audio(b) = ev {
                                audio_push(b);
                            }
                        }
                    }
                }
                Ok(tungstenite::Message::Ping(p)) => {
                    let _ = ws.write(tungstenite::Message::Pong(p));
                }
                Ok(tungstenite::Message::Close(_)) => {
                    eprintln!("[gemini] session closed");
                    audio_flush();
                    return Ok(());
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(ref e))
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                {
                    break;
                }
                Err(e) => return Err(format!("ws read: {e}")),
            }
        }

        // Flush model audio every ~120 ms so playback stays gapless-ish.
        if last_flush.elapsed() >= Duration::from_millis(120) {
            audio_flush();
            last_flush = Instant::now();
        }

        // ── 2. mic → 16 kHz PCM chunks ──
        while let Ok(chunk) = mic_rx.try_recv() {
            let samples: Vec<f32> = if let Some(rs) = &mut resampler {
                rs.resample(&chunk, true)
            } else {
                chunk
            };
            pcm_pending.extend_from_slice(&samples);
            while pcm_pending.len() >= MIC_CHUNK {
                let take: Vec<f32> = pcm_pending.drain(..MIC_CHUNK).collect();
                let mut pcm = Vec::with_capacity(MIC_CHUNK * 2);
                for s in take {
                    let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    pcm.extend_from_slice(&v.to_le_bytes());
                }
                let msg = tungstenite::Message::Text(
                    json!({
                        "realtimeInput": {
                            "audio": {"data": b64(&pcm), "mimeType": "audio/pcm;rate=16000"}
                        }
                    })
                    .to_string()
                    .into(),
                );
                if !try_send(&mut ws, &mut pending, msg) {
                    return Err("ws write failed".into());
                }
            }
        }

        // ── 3. screen frame ~1 fps ──
        if let Some(mon) = &monitor {
            if frame_ms > 0 && last_frame.elapsed() >= Duration::from_millis(frame_ms) {
                last_frame = Instant::now();
                match screen_jpeg(mon) {
                    Ok(jpeg) => {
                        let msg = tungstenite::Message::Text(
                            json!({
                                "realtimeInput": {
                                    "video": {"data": b64(&jpeg), "mimeType": "image/jpeg"}
                                }
                            })
                            .to_string()
                            .into(),
                        );
                        if !try_send(&mut ws, &mut pending, msg) {
                            return Err("ws write failed".into());
                        }
                    }
                    Err(e) => {
                        if last_status.elapsed() > Duration::from_secs(30) {
                            eprintln!("[gemini] frame capture: {e}");
                            last_status = Instant::now();
                        }
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(5));
    }
}
