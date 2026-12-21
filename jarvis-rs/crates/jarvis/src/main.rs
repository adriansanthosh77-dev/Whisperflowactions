//! jarvis — Rust JARVIS CLI. Text command → fast-plan → PC executor → result.
//!
//! Usage:
//!   jarvis "open notepad"
//!   jarvis --op '{"operation":"type","text":"hello"}'   # raw op JSON
//!   jarvis --plan "click the search button"              # show planned ops only
//!   jarvis status                                       # backend availability

use jarvis_core::exec::PcExecutor;
use jarvis_core::Op;
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        eprintln!("jarvis — Rust JARVIS CLI");
        eprintln!("  jarvis \"<command>\"        plan + execute a natural-language command");
        eprintln!("  jarvis --op '<json>'       execute a raw op object");
        eprintln!("  jarvis --plan \"<command>\" show planned ops (no execution)");
        eprintln!("  jarvis status             check CLI backend availability");
        eprintln!("  jarvis say \"<text>\"       speak text (Edge neural voice)");
        eprintln!(
            "  jarvis listen             push-to-talk via Hex dictation → plan → execute → speak"
        );
        std::process::exit(0);
    }

    if args[0] == "say" {
        let text = args.get(1..).map(|s| s.join(" ")).unwrap_or_default();
        if text.is_empty() {
            eprintln!("usage: jarvis say \"<text>\"");
            std::process::exit(2);
        }
        let ok = jarvis_core::tts::speak(&text);
        jarvis_core::tts::wait_playback(std::time::Duration::from_secs(60));
        std::process::exit(if ok { 0 } else { 1 });
    }

    if args[0] == "tts" {
        // jarvis tts [status|pocket|supertonic|edge|system] [text...]
        let backend = args.get(1).map(|s| s.as_str()).unwrap_or("status");
        match backend {
            "status" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&jarvis_core::tts::status()).unwrap()
                );
            }
            "pocket" | "supertonic" | "edge" | "system" => {
                let text = args.get(2..).map(|s| s.join(" ")).unwrap_or_else(|| {
                    "Systems nominal. All local speech models are online.".into()
                });
                let ok = match backend {
                    "pocket" => jarvis_core::tts_sherpa::speak_pocket(&text),
                    "supertonic" => jarvis_core::tts_sherpa::speak_supertonic(&text),
                    "edge" => jarvis_core::tts::speak_with_backend(&text, "edge"),
                    _ => Ok(()),
                };
                match backend {
                    "system" => {
                        jarvis_core::tts::speak_system(&text);
                    }
                    _ => {
                        if let Err(e) = ok {
                            eprintln!("tts {backend} failed: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                jarvis_core::tts::wait_playback(std::time::Duration::from_secs(60));
            }
            other => {
                eprintln!("unknown tts backend '{other}'");
                std::process::exit(2);
            }
        }
        return;
    }

    if args[0] == "wake-test" {
        let path = args.get(1).cloned().unwrap_or_default();
        if path.is_empty() {
            eprintln!("usage: jarvis wake-test <file.wav>");
            std::process::exit(2);
        }
        if let Err(e) = jarvis_core::wake::test_file(&path) {
            eprintln!("wake-test error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if args[0] == "stream-test" {
        let path = args.get(1).cloned().unwrap_or_default();
        if path.is_empty() {
            eprintln!("usage: jarvis stream-test <file.wav>");
            std::process::exit(2);
        }
        if let Err(e) = jarvis_core::wake::stream_file(&path) {
            eprintln!("stream-test error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if args[0] == "transcribe" {
        let path = args.get(1).cloned().unwrap_or_default();
        if path.is_empty() {
            eprintln!("usage: jarvis transcribe <file.wav>");
            std::process::exit(2);
        }
        match jarvis_core::wake::transcribe_file(&path) {
            Ok(t) => println!("{t}"),
            Err(e) => {
                eprintln!("transcribe error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if args[0] == "bench-asr" {
        let path = args.get(1).cloned().unwrap_or_default();
        if path.is_empty() {
            eprintln!("usage: jarvis bench-asr <file.wav> [iters]");
            std::process::exit(2);
        }
        let iters = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
        match jarvis_core::wake::bench_file(&path, iters) {
            Ok(t) => println!("{t}"),
            Err(e) => {
                eprintln!("bench error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if args[0] == "wake" {
        // `jarvis wake` (standalone) and `jarvis live` (HUD feed). The port
        // is optional: without it there is no HUD client, logs still work.
        let mut hud_port: Option<u16> = None;
        let mut i = 1;
        while i < args.len() {
            if args[i] == "--hud-port" && i + 1 < args.len() {
                hud_port = args[i + 1].parse().ok();
                i += 2;
            } else {
                i += 1;
            }
        }
        if let Err(e) = jarvis_core::wake::run(hud_port) {
            eprintln!("wake error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if args[0] == "gemini" {
        if let Err(e) = jarvis_core::gemini_live::run() {
            eprintln!("gemini error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if args[0] == "listen" {
        listen_loop();
        return;
    }

    if args[0] == "--plan" {
        let text = args.get(1).map(|s| s.as_str()).unwrap_or("");
        let ops = jarvis_core::plan(text);
        if ops.is_empty() {
            println!("(no plan produced)");
        } else {
            for op in &ops {
                println!("{}", serde_json::to_string_pretty(op).unwrap());
            }
        }
        return;
    }

    // Batch regression mode: one phrase per line ("#" comments and blank
    // lines skipped). Prints `phrase<TAB>tier<TAB>op1|op2|...` so coverage
    // can be diffed against an expected-op column.
    if args[0] == "--plan-file" {
        let path = args.get(1).cloned().unwrap_or_default();
        if path.is_empty() {
            eprintln!("usage: jarvis --plan-file <phrases.txt>");
            std::process::exit(2);
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("cannot read {path}: {e}");
                std::process::exit(2);
            }
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // Optional second TSV column = expected op (ignored here,
            // used by external diff tooling).
            let phrase = line.split('\t').next().unwrap_or(line).trim();
            let (tier, ops) = plan_tiered(phrase);
            let ops_str = if ops.is_empty() {
                "(none)".to_string()
            } else {
                ops.iter()
                    .map(|o| o.operation())
                    .collect::<Vec<_>>()
                    .join("|")
            };
            println!("{phrase}\t{tier}\t{ops_str}");
        }
        return;
    }

    if args[0] == "doctor" {
        jarvis_core::doctor::report();
        return;
    }

    if args[0] == "browser" {
        let sub = args.get(1).map(String::as_str).unwrap_or("doctor");
        match sub {
            "doctor" => jarvis_core::exec::web::browser_doctor(),
            "open" => {
                let url = args
                    .get(2)
                    .cloned()
                    .unwrap_or_else(|| "https://www.google.com".to_string());
                std::process::exit(jarvis_core::exec::web::browser_open(&url));
            }
            _ => {
                eprintln!("usage: jarvis browser doctor | jarvis browser open <url>");
                std::process::exit(2);
            }
        }
        return;
    }

    if args[0] == "live" {
        let log = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "live_wake.log".into());
        match jarvis_core::live::run(&log) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                eprintln!("live error: {e}");
                std::process::exit(1);
            }
        }
    }

    // Executor construction (enigo + backend resolution) only when needed.
    let executor = PcExecutor::new();

    if args[0] == "status" {
        let mut map = serde_json::Map::new();
        map.insert("operation".into(), Value::String("desktop_status".into()));
        let op = Op::pc(map);
        let (ok, msg) = executor.execute(&op);
        println!("{}", if ok { msg } else { format!("ERROR: {msg}") });
        return;
    }

    if args[0] == "--op" {
        let raw = args.get(1).cloned().unwrap_or_default();
        let v: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("bad op JSON: {e}");
                std::process::exit(2);
            }
        };
        let mut map = v.as_object().cloned().unwrap_or_default();
        map.insert("safety_level".into(), Value::String("confirm".into()));
        let op = Op::pc(map);
        std::env::set_var("JARVIS_WEB_LEGACY", "1");
        let (ok, msg) = executor.execute(&op);
        println!("{}", if ok { msg } else { format!("ERROR: {msg}") });
        std::process::exit(if ok { 0 } else { 1 });
    }

    // Default: natural-language command.
    let text = args.join(" ");
    let plan_t0 = std::time::Instant::now();
    let (tier, ops) = jarvis_core::plan_with_tier(&text);
    let plan_ms = plan_t0.elapsed().as_secs_f32() * 1000.0;
    eprintln!("[cli] tier={tier} plan={plan_ms:.0}ms");
    if ops.is_empty() {
        println!("No plan could be produced for that command.");
        std::process::exit(3);
    }
    let mut failed = false;
    let exec_t0 = std::time::Instant::now();
    for op in &ops {
        let op_t0 = std::time::Instant::now();
        let (ok, msg) = executor.execute(op);
        let op_ms = op_t0.elapsed().as_secs_f32() * 1000.0;
        println!(
            "{}",
            if ok {
                format!("OK: {msg}")
            } else {
                format!("FAIL: {msg}")
            }
        );
        eprintln!("[cli] {} {:.0}ms", op.operation(), op_ms);
        failed |= !ok;
    }
    eprintln!(
        "[cli] exec={:.0}ms",
        exec_t0.elapsed().as_secs_f32() * 1000.0
    );
    if !failed && jarvis_core::reflex::is_learnable(tier) {
        jarvis_core::reflex::record(&text, &ops, tier);
    }
    std::process::exit(if failed { 1 } else { 0 });
}

/// Push-to-talk voice loop: Hex dictation (Parakeet ASR) → transcript →
/// plan → execute → spoken reply. Press Enter to end each dictation;
/// empty transcript or "exit"/"quit" ends the loop.
fn listen_loop() {
    use jarvis_core::exec::reach::Reach;
    let reach = Reach::new();
    let executor = PcExecutor::new();

    // Ensure Hex is up front so the first dictation isn't slow.
    let st = reach.hex_status();
    let hex_ok = st.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if !hex_ok {
        eprintln!("hex not available — install Hex or check `hex status`");
        std::process::exit(1);
    }

    loop {
        println!("\n🎙  Hex dictation starting — speak, then press Enter here to finish.");
        let start = reach.hex_dictation("start", false);
        if !start.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            eprintln!(
                "dictation start failed: {}",
                jarvis_core::exec::cli::message_of(&start)
            );
            std::thread::sleep(std::time::Duration::from_secs(2));
            continue;
        }

        // Wait for Enter (EOF on stdin ends the loop).
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) => break,
            Err(_) => break,
            _ => {}
        }

        let stop = reach.hex_dictation("stop", false);
        let transcript = extract_transcript(&stop);
        let transcript = transcript.trim().to_string();
        if transcript.is_empty() {
            println!("(no speech heard)");
            continue;
        }
        println!("🗣  \"{transcript}\"");
        if matches!(
            transcript.to_lowercase().as_str(),
            "exit" | "quit" | "stop listening"
        ) {
            println!("bye.");
            break;
        }

        let ops = jarvis_core::plan(&transcript);
        if ops.is_empty() {
            println!("(no plan)");
            jarvis_core::tts::speak_async("I couldn't plan that.");
            continue;
        }
        let mut reply_parts = Vec::new();
        let mut failed = false;
        for op in &ops {
            let (ok, msg) = executor.execute(op);
            failed |= !ok;
            reply_parts.push(msg);
        }
        let reply = reply_parts.join(". ");
        println!("{} {}", if failed { "FAIL" } else { "OK" }, reply);
        jarvis_core::tts::speak_async(&reply);
    }
}

/// Same cascade as jarvis_core::plan, but reports which tier produced the ops.
fn plan_tiered(text: &str) -> (&'static str, Vec<Op>) {
    jarvis_core::plan_with_tier(text)
}

/// Pull the transcript text out of a `hex dictation stop --print` result.
/// Returns "" when the call failed (no speech / not recording).
fn extract_transcript(v: &serde_json::Value) -> String {
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return String::new();
    }
    for ptr in ["/data/text", "/message", "/result/text", "/data"] {
        if let Some(s) = v.pointer(ptr).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                return s.to_string();
            }
        }
    }
    String::new()
}
