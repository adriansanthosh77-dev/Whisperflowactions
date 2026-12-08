//! rune-hud — JARVIS NEURAL HUD rendered by Rune (native wgpu/winit).
//!
//! Replaces the Electron HUD (ui/hud/) with a pure-Rust always-on-top,
//! click-through, per-pixel-transparent overlay. State arrives over the same
//! WebSocket protocol overlay.py already serves on 127.0.0.1:9223:
//!   {"type":"state","state":"<name>","message":"<detail>","fullscreen":bool}
//!
//! `cargo build --release` then run `target/release/rune-hud.exe`.

// unsafe is confined to watch_parent()'s Win32 OpenProcess call.
#![deny(unsafe_op_in_unsafe_fn)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::tok::type_;
use rune::{
    Align, AppSpec, Color, Cx, El, Live, LiveText, Spring, TextStyle, Waker,
    WindowOptions, WindowSpec, col, el, run_windows, text,
};

static WINDOWED: AtomicBool = AtomicBool::new(false);
const WS_URL: &str = "ws://127.0.0.1:9223";

// ── palette (matches ui/hud/index.html) ────────────────────────────────────

fn rgb(hex: u32) -> Color {
    Color {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

fn state_color(name: &str) -> (Color, Color, &'static str, &'static str) {
    // (accent, soft accent, title, subtitle-fallback)
    match name.to_ascii_lowercase().as_str() {
        "listening" => (rgb(0x00f2ff), rgb(0x00f2ff), "LISTENING", "AWAITING AUDIO"),
        "thinking" => (rgb(0x7d00ff), rgb(0x7d00ff), "PROCESSING", "NEURAL LINK"),
        "executing" => (rgb(0xffaa00), rgb(0xffaa00), "EXECUTING", "OVERRIDE"),
        "teaching" => (rgb(0x9c27b0), rgb(0x9c27b0), "TEACHING", "RECORDING ACTIONS"),
        "speaking" => (rgb(0xff0055), rgb(0xff0055), "VOCALIZING", "OUTPUT ACTIVE"),
        "success" => (rgb(0x00ff88), rgb(0x00ff88), "SUCCESS", "TASK COMPLETE"),
        "error" => (rgb(0xff3333), rgb(0xff3333), "ERROR", "SYSTEM FAULT"),
        "loading" => (rgb(0x888888), rgb(0x888888), "JARVIS", "LOADING"),
        _ => (rgb(0x00ff88), rgb(0x00ff88), "JARVIS", "SYSTEM IDLE"),
    }
}

fn soft(c: Color) -> Color {
    Color { a: 0.16, ..c }
}

// ── state shared with the WS thread ────────────────────────────────────────

#[derive(Clone)]
struct Hud {
    accent: Live<Color>,
    accent_soft: Live<Color>,
    accent_sub: Live<Color>,
    title: LiveText,
    subtitle: LiveText,
    spin: Live<f32>,
    spin_rev: Live<f32>,
    scale: Live<f32>,
}

fn init() -> State {
    let (accent, _, _, _) = state_color("idle");
    let hud = Hud {
        accent: Live::new(accent),
        accent_soft: Live::new(soft(accent)),
        accent_sub: Live::new(Color { a: 0.8, ..accent }),
        title: LiveText::new("JARVIS"),
        subtitle: LiveText::new("SYSTEM IDLE"),
        spin: Live::new(0.0),
        spin_rev: Live::new(0.0),
        scale: Live::new(1.0),
    };
    // Optional preview state for --snap / screenshots: JARVIS_HUD_STATE=thinking
    if let Ok(spec) = std::env::var("JARVIS_HUD_STATE") {
        let (state, msg) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
        apply_state(&hud, state, msg, true);
    }
    State { hud }
}

struct State {
    hud: Hud,
}

// ── background threads ─────────────────────────────────────────────────────

fn apply_state(hud: &Hud, state: &str, message: &str, fullscreen: bool) {
    let (accent, _, title, fallback) = state_color(state);
    hud.accent.set(accent);
    hud.accent_soft.set(soft(accent));
    hud.accent_sub.set(Color { a: 0.8, ..accent });
    hud.title.set(title);
    hud.subtitle.set(if message.is_empty() { fallback } else { message });
    hud.scale.set(if fullscreen { 1.0 } else { 0.38 });
}

fn ws_loop(hud: Hud) {
    loop {
        match tungstenite::connect(WS_URL) {
            Ok((mut socket, _)) => {
                loop {
                    match socket.read() {
                        Ok(tungstenite::Message::Text(txt)) => {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(txt.as_str()) {
                                if v.get("type").and_then(|t| t.as_str()) == Some("state") {
                                    let state = v.get("state").and_then(|s| s.as_str()).unwrap_or("idle");
                                    let msg = v.get("message").and_then(|s| s.as_str()).unwrap_or("");
                                    let fs = v.get("fullscreen").and_then(|b| b.as_bool()).unwrap_or(false);
                                    apply_state(&hud, state, msg, fs);
                                }
                            }
                        }
                        Ok(tungstenite::Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

fn spinner(hud: Hud) {
    std::thread::spawn(move || {
        let mut a = 0.0f32;
        loop {
            a += 0.022;
            if a >= std::f32::consts::TAU {
                a -= std::f32::consts::TAU;
            }
            hud.spin.set(a);
            hud.spin_rev.set(std::f32::consts::TAU - a);
            std::thread::sleep(Duration::from_millis(16));
        }
    });
}

fn setup(s: &mut State, _: Waker) {
    if !WINDOWED.load(Ordering::Relaxed) {
        return;
    }
    watch_parent();
    let hud = s.hud.clone();
    std::thread::spawn(move || ws_loop(hud));
    spinner(s.hud.clone());
}

/// Exit when the launching JARVIS process dies (same contract as the
/// Electron HUD's --parent-pid monitor).
#[cfg(windows)]
fn watch_parent() {
    let pid: u32 = std::env::args()
        .find_map(|a| a.strip_prefix("--parent-pid=").and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    if pid == 0 {
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        unsafe {
            use windows_sys::Win32::Foundation::{
                CloseHandle, GetLastError, ERROR_INVALID_PARAMETER,
            };
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                // Only exit when the pid is truly gone; access-denied or a
                // stale/reused pid must not kill the HUD.
                if GetLastError() == ERROR_INVALID_PARAMETER {
                    std::process::exit(0);
                }
            } else {
                CloseHandle(h);
            }
        }
    });
}

#[cfg(not(windows))]
fn watch_parent() {}

// ── view ───────────────────────────────────────────────────────────────────

const ORB: f32 = 190.0;
const RING: f32 = 280.0;
const RING2: f32 = 340.0;

fn view(s: &State, _: &mut Cx<State>) -> El {
    let h = &s.hud;
    let glass = Color { r: 0.02, g: 0.025, b: 0.035, a: 0.78 };
    let faint = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.16 };
    let dark = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.55 };

    // Outer counter-rotating dashed ring (Electron HUD's third ring).
    let ring2 = el()
        .key("ring2")
        .size(RING2, RING2)
        .radius(RING2 / 2.0)
        .absolute(0.0, 0.0)
        .border(1.0, rgb(0xffffff))
        .border_dash(14.0, 22.0)
        .live_border(&h.accent)
        .live_rotation(&h.spin_rev);

    // Dashed ring, rotating via the spin Live.
    let ring = el()
        .key("ring")
        .size(RING, RING)
        .radius(RING / 2.0)
        .absolute((RING2 - RING) / 2.0, (RING2 - RING) / 2.0)
        .border(2.0, rgb(0xffffff))
        .border_dash(30.0, 18.0)
        .live_border(&h.accent)
        .live_rotation(&h.spin);

    // Glass orb with a soft accent core.
    let orb = el()
        .key("orb")
        .size(ORB, ORB)
        .radius(ORB / 2.0)
        .absolute((RING2 - ORB) / 2.0, (RING2 - ORB) / 2.0)
        .fill(glass)
        .border(1.0, faint)
        .shadow(0.0, 26.0, dark)
        .clip_rounded(ORB / 2.0)
        .child(
            el()
                .size(112.0, 112.0)
                .radius(56.0)
                .absolute((ORB - 112.0) / 2.0, (ORB - 112.0) / 2.0)
                .live_fill(&h.accent_soft),
        );

    let hud_core = el()
        .size(RING2, RING2 + 120.0)
        .child(ring2)
        .child(ring)
        .child(orb)
        .child(
            text("JARVIS")
                .key("title")
                .size(RING, 44.0)
                .font(TextStyle::new(30.0, 800.0))
                .color(Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 })
                .align(Align::Center)
                .live_text(&h.title)
                .shadow(0.0, 9.0, rgb(0xffffff))
                .live_shadow(&h.accent)
                .absolute((RING2 - RING) / 2.0, RING2 + 14.0),
        )
        .child(
            text("SYSTEM IDLE")
                .key("subtitle")
                .size(RING, 24.0)
                .font(type_::SECTION)
                .color(faint)
                .align(Align::Center)
                .live_text(&h.subtitle)
                .live_text_color(&h.accent_sub)
                .absolute((RING2 - RING) / 2.0, RING2 + 62.0),
        );

    // Center the whole assembly; mini mode shrinks via the scale Live.
    col()
        .w_full()
        .h_full()
        .center()
        .child(hud_core)
        .live_scale(h.scale.smooth(Spring::SMOOTH))
}

fn spec() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        ..AppSpec::new("JARVIS HUD", (RING2, RING2 + 120.0), init, view)
    }
}

fn main() {
    WINDOWED.store(
        !std::env::args()
            .any(|a| matches!(a.as_str(), "--snap" | "--trace" | "--tree" | "--frames" | "--strip" | "--first-pixels" | "--list-scenes" | "--list-windows")),
        Ordering::Relaxed,
    );
    run_windows(|displays| {
        let mut windows = Vec::new();
        for (i, display) in displays.iter().enumerate() {
            windows.push(
                WindowSpec::new(format!("hud-{i}"), spec())
                    .options(WindowOptions::overlay(display))
                    .state(init()),
            );
        }
        windows
    });
}
