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

/// WS endpoint: --ws-port=N arg (passed by overlay.py, which falls back to
/// 9224+ when 9223 is busy), else the default.
fn ws_url() -> String {
    std::env::args()
        .find_map(|a| a.strip_prefix("--ws-port=").map(|p| format!("ws://127.0.0.1:{p}")))
        .unwrap_or_else(|| WS_URL.to_string())
}

fn ws_loop(hud: Hud) {
    let url = ws_url();
    loop {
        match tungstenite::connect(url.as_str()) {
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

// Single-arc rings: dash + gap ≈ ring circumference (~1065 for RING2, ~876
// for RING), so border_dash yields exactly one arc per period. The pattern
// starts at the top and runs clockwise; dash_px is the arc length.
const ARC_DASH: f32 = 200.0; // ~68° on the RING2 ring
const ARC_GAP: f32 = 870.0;
const ARC_DASH2: f32 = 190.0; // ~78° on the RING ring
const ARC_GAP2: f32 = 690.0;

fn view(s: &State, _: &mut Cx<State>) -> El {
    let h = &s.hud;
    let glass = Color { r: 0.02, g: 0.025, b: 0.035, a: 0.78 };
    let faint = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.16 };
    let dark = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.55 };
    let track_col = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.1 };

    // Static thin track ring — Electron HUD's .track (no rotation, no dash).
    let track = el()
        .key("track")
        .size(RING2, RING2)
        .radius(RING2 / 2.0)
        .absolute(0.0, 0.0)
        .border(1.0, track_col);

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

    // Solid top arc on the RING2 ring, rotating with spin (Electron .t-1).
    let arc1 = el()
        .key("arc1")
        .size(RING2, RING2)
        .radius(RING2 / 2.0)
        .absolute(0.0, 0.0)
        .border(2.0, rgb(0xffffff))
        .border_dash(ARC_DASH, ARC_GAP)
        // Phase = half the dash length: the dash pattern starts at 12 o'clock
        // and phase marches it anticlockwise, so this centres the lone arc
        // on top (matching Electron's border-top .t-1).
        .border_dash_phase(ARC_DASH * 0.5)
        .live_border(&h.accent)
        .live_rotation(&h.spin);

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

    // Solid bottom arc on the RING ring, rotating with spin_rev (Electron .t-2).
    // The dash phase shifts the lone arc from the top to the bottom of the ring.
    let arc2 = el()
        .key("arc2")
        .size(RING, RING)
        .radius(RING / 2.0)
        .absolute((RING2 - RING) / 2.0, (RING2 - RING) / 2.0)
        .border(3.0, rgb(0xffffff))
        .border_dash(ARC_DASH2, ARC_GAP2)
        // Phase ≈ half the ring circumference + half the dash: shifts the
        // lone arc from the top to centred on the bottom (Electron .t-2).
        .border_dash_phase(RING * std::f32::consts::PI * 0.5 + ARC_DASH2 * 0.5)
        .live_border(&h.accent)
        .live_rotation(&h.spin_rev);

    // Glass orb: radial dark gradient like Electron's .glass-orb, an accent
    // glow shadow bound live as the first shadow plus the dark drop shadow,
    // and stacked accent discs for a soft luminous core.
    let orb = el()
        .key("orb")
        .size(ORB, ORB)
        .radius(ORB / 2.0)
        .absolute((RING2 - ORB) / 2.0, (RING2 - ORB) / 2.0)
        .fill(glass)
        .radial_gradient(
            [0.5, 0.5],
            ORB / 2.0,
            [
                (0.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.9 }),
                (0.7, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.6 }),
                (1.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.9 }),
            ],
        )
        .border(1.0, faint)
        .shadow(0.0, 44.0, rgb(0xffffff))
        .live_shadow(&h.accent_soft)
        .shadow(0.0, 24.0, dark)
        .child(
            el()
                .size(150.0, 150.0)
                .radius(75.0)
                .absolute((ORB - 150.0) / 2.0, (ORB - 150.0) / 2.0)
                .live_fill(&h.accent_soft),
        )
        .child(
            el()
                .size(112.0, 112.0)
                .radius(56.0)
                .absolute((ORB - 112.0) / 2.0, (ORB - 112.0) / 2.0)
                .live_fill(&h.accent_soft),
        )
        .child(
            el()
                .size(64.0, 64.0)
                .radius(32.0)
                .absolute((ORB - 64.0) / 2.0, (ORB - 64.0) / 2.0)
                .live_fill(&h.accent_sub),
        );

    let hud_core = el()
        .size(RING2, RING2 + 120.0)
        .child(track)
        .child(ring2)
        .child(arc1)
        .child(ring)
        .child(arc2)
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
                .live_shadow(&h.accent_soft)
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
