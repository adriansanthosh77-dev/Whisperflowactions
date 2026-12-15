//! Shared subprocess runner + CLI binary resolution for the JARVIS backends
//! (agent-desktop, opencli, agent-reach, hex). Mirrors the Python executors'
//! `_run` helpers: capture stdout/stderr, UTF-8 lossy, last-line JSON envelope.

use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Find an executable on PATH (or via an env override path).
pub fn resolve(env_var: &str, names: &[&str]) -> Option<String> {
    if let Ok(p) = std::env::var(env_var) {
        if std::path::Path::new(&p).is_file() {
            return Some(p);
        }
    }
    let path_var = std::env::var("PATH").unwrap_or_default();
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .map(|s| s.to_string())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in path_var.split(if cfg!(windows) { ';' } else { ':' }) {
        for name in names {
            for ext in &exts {
                let cand = PathBuf::from(dir).join(format!("{name}{ext}"));
                if cand.is_file() {
                    return Some(cand.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

pub struct RunOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Run a command to completion, capturing output. `stdin_text` is piped when set.
pub fn run(cmd: &str, args: &[&str], timeout: Duration, stdin_text: Option<&str>) -> RunOutput {
    let mut c = Command::new(cmd);
    c.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin_text.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    // Don't flash console windows for GUI-subsystem callers.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            return RunOutput {
                code: None,
                stdout: String::new(),
                stderr: e.to_string(),
                timed_out: false,
            };
        }
    };
    if let (Some(mut w), Some(txt)) = (child.stdin.take(), stdin_text) {
        let _ = w.write_all(txt.as_bytes());
    }
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return RunOutput {
                        code: None,
                        stdout: String::new(),
                        stderr: String::new(),
                        timed_out: true,
                    };
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                return RunOutput {
                    code: None,
                    stdout: String::new(),
                    stderr: e.to_string(),
                    timed_out: false,
                };
            }
        }
    }
    let out = child
        .wait_with_output()
        .unwrap_or_else(|_| std::process::Output {
            status: std::process::ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        });
    RunOutput {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        timed_out: false,
    }
}

/// Run a fire-and-forget process with null stdio. Launching an app must not
/// inherit the caller's stdout/stderr pipes: if the GUI app keeps them open,
/// `wait_with_output` would block until the app exits. This waits for the
/// launcher only and discards its output.
pub fn run_quiet(cmd: &str, args: &[&str], timeout: Duration) -> RunOutput {
    let mut c = Command::new(cmd);
    c.args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            return RunOutput {
                code: None,
                stdout: String::new(),
                stderr: e.to_string(),
                timed_out: false,
            };
        }
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return RunOutput {
                        code: None,
                        stdout: String::new(),
                        stderr: String::new(),
                        timed_out: true,
                    };
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                return RunOutput {
                    code: None,
                    stdout: String::new(),
                    stderr: e.to_string(),
                    timed_out: false,
                };
            }
        }
    };
    RunOutput {
        code: status.code(),
        stdout: String::new(),
        stderr: String::new(),
        timed_out: false,
    }
}

/// Parse the last non-empty stdout line as JSON (agent-desktop/opencli envelope style).
pub fn last_json(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .and_then(|l| serde_json::from_str(l).ok())
}

/// Extract a human-readable message from an envelope or raw output.
pub fn message_of(v: &Value) -> String {
    if let Some(m) = v.pointer("/error/message").and_then(|m| m.as_str()) {
        return m.to_string();
    }
    v.pointer("/message")
        .or_else(|| v.pointer("/result/message"))
        .or_else(|| v.pointer("/data/message"))
        .and_then(|m| m.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| v.to_string())
}
