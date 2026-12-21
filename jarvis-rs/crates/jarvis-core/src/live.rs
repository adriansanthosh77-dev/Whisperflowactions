//! Rust live-listener launcher.
//!
//! `jarvis live [log]` runs the same `jarvis wake` loop, but as a Rust
//! parent process that supplies the test defaults, prefixes timestamps, and
//! writes a log. No Python/Node wrapper is involved. The child is the actual
//! audio/plan/exec loop.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

fn emit(log: &Arc<Mutex<fs::File>>, start: Instant, line: &str) {
    let elapsed = start.elapsed().as_secs_f64();
    let clean = line.trim_end_matches(['\r', '\n']);
    let text = format!("[{elapsed:7.2}s] {clean}\n");
    if let Ok(mut f) = log.lock() {
        let _ = f.write_all(text.as_bytes());
        let _ = f.flush();
    }
    print!("{text}");
    let _ = std::io::stdout().flush();
}

fn reader<R: Read + Send + 'static>(r: R, log: Arc<Mutex<fs::File>>, start: Instant) {
    let mut reader = BufReader::new(r);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => emit(&log, start, &line),
            Err(_) => break,
        }
    }
}

pub fn run(log_path: &str) -> Result<i32, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let log_path = PathBuf::from(log_path);
    if let Some(parent) = log_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create log dir {}: {e}", parent.display()))?;
        }
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("open log {}: {e}", log_path.display()))?;
    let log = Arc::new(Mutex::new(log));
    let start = Instant::now();

    let segdir = env::var_os("JARVIS_WAKE_SEGDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("live_segments"));
    fs::create_dir_all(&segdir).map_err(|e| format!("create segdir {}: {e}", segdir.display()))?;

    // HUD feed: the parent owns the WebSocket server; the child attaches as
    // a client. Captions/states/verification events reach the HUD live.
    let hud_port = crate::hud::start_server(9223);
    if hud_port == 0 {
        eprintln!("[live] WARN: could not bind HUD websocket on 9223-9227");
    } else {
        eprintln!("[live] hud feed on ws://127.0.0.1:{hud_port}");
    }
    let mut cmd = Command::new(&exe);
    cmd.arg("wake")
        .arg("--hud-port")
        .arg(hud_port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if env::var_os("JARVIS_KWS_PACK").is_none() {
        cmd.env("JARVIS_KWS_PACK", "gigaspeech");
    }
    if env::var_os("KWS_THRESHOLD").is_none() {
        cmd.env("KWS_THRESHOLD", "0.15");
    }
    cmd.env("JARVIS_WAKE_SEGDIR", &segdir);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", exe.display()))?;
    let pid = child.id();
    emit(
        &log,
        start,
        &format!(
            "[live] jarvis live -> {} wake (pid {pid}), log={}",
            exe.display(),
            log_path.display()
        ),
    );

    let stdout = child.stdout.take().ok_or("missing child stdout")?;
    let stderr = child.stderr.take().ok_or("missing child stderr")?;
    let log_out = Arc::clone(&log);
    let start_out = start;
    let out_thread = std::thread::spawn(move || reader(stdout, log_out, start_out));
    let log_err = Arc::clone(&log);
    let start_err = start;
    let err_thread = std::thread::spawn(move || reader(stderr, log_err, start_err));

    let status = child.wait().map_err(|e| format!("wait child: {e}"))?;
    emit(
        &log,
        start,
        &format!(
            "[live] jarvis wake exited with {}",
            status.code().unwrap_or(-1)
        ),
    );
    let _ = out_thread.join();
    let _ = err_thread.join();
    Ok(status.code().unwrap_or(1))
}
