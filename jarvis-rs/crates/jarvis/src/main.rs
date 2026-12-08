//! jarvis — Rust JARVIS CLI. Text command → fast-plan → PC executor → result.
//!
//! Usage:
//!   jarvis "open notepad"
//!   jarvis --op '{"operation":"type","text":"hello"}'   # raw op JSON
//!   jarvis --plan "click the search button"              # show planned ops only
//!   jarvis status                                       # backend availability

use jarvis_core::exec::PcExecutor;
use jarvis_core::plan::fast_plan;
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
        std::process::exit(0);
    }

    if args[0] == "--plan" {
        let text = args.get(1).map(|s| s.as_str()).unwrap_or("");
        let ops = fast_plan(text);
        if ops.is_empty() {
            println!("(no fast-plan match — needs LLM planner)");
        } else {
            for op in &ops {
                println!("{}", serde_json::to_string_pretty(op).unwrap());
            }
        }
        return;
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
            Err(e) => { eprintln!("bad op JSON: {e}"); std::process::exit(2); }
        };
        let mut map = v.as_object().cloned().unwrap_or_default();
        map.insert("safety_level".into(), Value::String("confirm".into()));
        let op = Op::pc(map);
        let (ok, msg) = executor.execute(&op);
        println!("{}", if ok { msg } else { format!("ERROR: {msg}") });
        std::process::exit(if ok { 0 } else { 1 });
    }

    // Default: natural-language command.
    let text = args.join(" ");
    let ops = fast_plan(&text);
    if ops.is_empty() {
        println!("I don't have a deterministic plan for that yet — it would need the LLM planner (not ported).");
        std::process::exit(3);
    }
    let mut failed = false;
    for op in &ops {
        let (ok, msg) = executor.execute(op);
        println!("{}", if ok { format!("OK: {msg}") } else { format!("FAIL: {msg}") });
        failed |= !ok;
    }
    std::process::exit(if failed { 1 } else { 0 });
}
