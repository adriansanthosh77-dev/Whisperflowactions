//! Build/runtime audit for the full-Rust migration.
//!
//! This does not replace anything; it reports which pieces the active
//! `jarvis.exe wake` path touches and which are still external/non-Rust.
//! Keep it honest: the goal is to track the migration, not to claim completion.

use crate::exec::desktop::AgentDesktop;
use crate::exec::web::Web;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn exists(path: &Path) -> bool {
    path.is_file() || path.is_dir()
}

fn model_state(models: &Path, name: &str) -> String {
    if exists(&models.join(name)) {
        "present".to_string()
    } else {
        "missing".to_string()
    }
}

pub fn report() {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("jarvis.exe"));
    let jarvis_rs = exe
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent());
    let root = jarvis_rs.as_ref().and_then(|p| p.parent());
    let models = jarvis_rs.as_ref().map(|p| p.join("models"));

    println!("JARVIS full-Rust doctor");
    println!("  executable: {}", exe.display());
    println!("  app core: Rust (jarvis.exe)");

    let desktop = AgentDesktop::new();
    match desktop.binary() {
        Some(bin) => {
            let kind = if bin.ends_with(".exe") {
                "native engine (Node/npm shim bypassed)"
            } else if bin.ends_with(".cmd") || bin.ends_with(".js") {
                "Node/npm shim"
            } else {
                "external CLI"
            };
            println!("  desktop engine: {bin}");
            println!("  desktop kind:  {kind}");
        }
        None => println!("  desktop engine: NOT FOUND"),
    }

    if let Some(models) = &models {
        println!("  models dir: {}", models.display());
        for name in [
            "sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8",
            "sherpa-onnx-streaming-zipformer-en-20M-2023-02-17",
            "sherpa-onnx-supertonic-3-tts-int8-2026-05-11",
            "sherpa-onnx-pocket-tts-int8-2026-01-26",
            "fastembed",
        ] {
            println!("    model {name}: {}", model_state(models, name));
        }
    } else {
        println!("  models dir: not found next to the executable");
    }

    let ollama = ureq::get("http://127.0.0.1:11434/api/tags")
        .timeout(Duration::from_secs(2))
        .call();
    println!(
        "  ollama: {}",
        if ollama.is_ok() {
            "reachable (external Go server, not Rust)"
        } else {
            "not running/unreachable"
        }
    );

    let web = Web::new();
    if let Some(root) = root {
        println!("  browser backend: {}", web.backend_name());
        println!("  cdp port: {}", web.port());
        match web.status() {
            Ok(v) => {
                let text = v
                    .pointer("/data/text")
                    .and_then(Value::as_str)
                    .unwrap_or("ok");
                println!("  browser: {text}");
            }
            Err(e) => println!("  browser error: {e}"),
        }
        if let Some(e) = web.last_error() {
            println!("  last CDP error: {e}");
        }
        let py = root.join("core/orchestrator.py");
        let bat = root.join("run_jarvis.bat");
        println!(
            "  legacy Python launcher: {}",
            if exists(&py) || exists(&bat) {
                "present (not used by `jarvis.exe wake`)"
            } else {
                "absent"
            }
        );
        let electron_hud = root.join("ui/hud/main.js");
        println!(
            "  legacy Electron HUD: {}",
            if exists(&electron_hud) {
                "present"
            } else {
                "absent"
            }
        );
        let rust_hud = root.join("rune-hud/Cargo.toml");
        println!(
            "  Rust HUD: {}",
            if exists(&rust_hud) {
                "present"
            } else {
                "missing"
            }
        );
    }

    println!("  external still in path: agent-reach (CLI), Ollama (Go), sherpa-onnx (C++ runtime binding)");
    println!(
        "  browser backend: {} (CDP default; opencli explicit override only)",
        web.backend_name()
    );
    println!("  full-Rust status: phase 2 browser CDP default + browser open verified; opencli override pending deletion; LLM/runtime/features still to port");
    println!("  note: this is an audit, not a claim that the app is fully Rust yet.");
}
