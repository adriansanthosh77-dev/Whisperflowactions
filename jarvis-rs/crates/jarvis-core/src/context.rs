//! Usage context — a lightweight, cached snapshot of what the user is doing:
//! foreground app/window, browser tabs (via the CDP HTTP endpoint), and a
//! rolling histogram of foreground apps. Plan-time reads are ~free because
//! the snapshot is cached for a few seconds; a background sampler in the
//! wake daemon keeps usage stats warm between commands.
//!
//! Mirrors the Python version's context awareness (`_apply_context`): the
//! planner sees "user is on YouTube" so "pause"/"search for X" resolve
//! against what is actually on screen.

use serde_json::Value;
use std::collections::HashMap;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(4);
const SAMPLE_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Context {
    pub foreground_proc: String,
    pub foreground_title: String,
    pub browser_tabs: Vec<String>,
    pub top_apps: Vec<String>,
    pub at: Instant,
}

static CACHE: OnceLock<Mutex<Option<(Instant, Context)>>> = OnceLock::new();
static TABS_CACHE: OnceLock<Mutex<Option<(Instant, Vec<String>)>>> = OnceLock::new();
static USAGE: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn cache() -> &'static Mutex<Option<(Instant, Context)>> {
    CACHE.get_or_init(|| Mutex::new(None))
}

fn tabs_cache() -> &'static Mutex<Option<(Instant, Vec<String>)>> {
    TABS_CACHE.get_or_init(|| Mutex::new(None))
}

fn usage() -> &'static Mutex<HashMap<String, u64>> {
    USAGE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// PowerShell one-shot: foreground process name + window title + top
/// processes by memory, as JSON. ~300-500 ms — only runs on cache miss.
fn probe_system() -> (String, String, Vec<String>) {
    let script = r#"
Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr hWnd, out uint pid); [DllImport("user32.dll")] public static extern int GetWindowText(System.IntPtr hWnd, System.Text.StringBuilder text, int count);' -Name U32 -Namespace W
$h = [W.U32]::GetForegroundWindow()
$pid_ = 0
[void][W.U32]::GetWindowThreadProcessId($h, [ref]$pid_)
$sb = New-Object System.Text.StringBuilder 512
[void][W.U32]::GetWindowText($h, $sb, 512)
$proc = (Get-Process -Id $pid_ -ErrorAction SilentlyContinue).ProcessName
$top = Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 12 -ExpandProperty ProcessName
@{ proc = "$proc"; title = "$($sb.ToString())"; top = @($top) } | ConvertTo-Json -Compress
"#;
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-Command", script]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output();
    let Ok(out) = out else {
        return (String::new(), String::new(), Vec::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return (String::new(), String::new(), Vec::new());
    };
    let proc = v
        .get("proc")
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .to_string();
    let title = v
        .get("title")
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .to_string();
    let top: Vec<String> = v
        .get("top")
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    (proc, title, top)
}

/// Browser page targets from the CDP HTTP endpoint — no websocket needed.
fn probe_tabs() -> Vec<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(800))
        .build();
    let Ok(resp) = agent.get("http://127.0.0.1:9222/json/list").call() else {
        return Vec::new();
    };
    let Ok(v) = resp.into_json::<Value>() else {
        return Vec::new();
    };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
                .filter_map(|t| {
                    let url = t.get("url").and_then(|u| u.as_str()).unwrap_or("");
                    let title = t.get("title").and_then(|u| u.as_str()).unwrap_or("");
                    if url.is_empty() {
                        None
                    } else {
                        Some(format!("{url} — {title}"))
                    }
                })
                .take(8)
                .collect()
        })
        .unwrap_or_default()
}

/// Current snapshot; serves the cache while fresh.
pub fn snapshot() -> Context {
    {
        let guard = cache().lock().unwrap();
        if let Some((at, ctx)) = guard.as_ref() {
            if at.elapsed() < TTL {
                return ctx.clone();
            }
        }
    }
    let (proc, title, top) = probe_system();
    let tabs = probe_tabs();
    let ctx = Context {
        foreground_proc: proc,
        foreground_title: title,
        browser_tabs: tabs,
        top_apps: top,
        at: Instant::now(),
    };
    // Record usage for the foreground app.
    if !ctx.foreground_proc.is_empty() {
        if let Ok(mut u) = usage().lock() {
            *u.entry(ctx.foreground_proc.to_lowercase()).or_insert(0) += 1;
        }
    }
    *cache().lock().unwrap() = Some((Instant::now(), ctx.clone()));
    ctx
}

/// One-line context description for planner prompts. Empty when nothing
/// useful is known (e.g. probe failed).
pub fn prompt_line() -> String {
    let ctx = snapshot();
    let mut parts: Vec<String> = Vec::new();
    if !ctx.foreground_proc.is_empty() {
        let title = ctx.foreground_title.trim();
        if title.is_empty() || title.eq_ignore_ascii_case(&ctx.foreground_proc) {
            parts.push(format!("foreground app: {}", ctx.foreground_proc));
        } else {
            parts.push(format!(
                "foreground app: {} — \"{}\"",
                ctx.foreground_proc, title
            ));
        }
    }
    if !ctx.browser_tabs.is_empty() {
        let sites: Vec<String> = ctx
            .browser_tabs
            .iter()
            .filter_map(|t| t.split(" — ").next())
            .filter_map(|u| domain_of(u))
            .collect();
        if !sites.is_empty() {
            parts.push(format!("open browser tabs: {}", sites.join(", ")));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        parts.join("; ")
    }
}

/// "https://www.youtube.com/watch?v=x" -> "youtube.com"
pub fn domain_of(url: &str) -> Option<String> {
    let u = url.trim();
    let host = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .unwrap_or(u);
    let host = host.split('/').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    // strip common www.
    Some(host.trim_start_matches("www.").to_string())
}

/// Browser tabs with their own short-lived cache — cheap enough (~10 ms
/// HTTP) to call on the plan path for bare "search for X" commands.
fn current_tabs() -> Vec<String> {
    {
        let guard = tabs_cache().lock().unwrap();
        if let Some((at, tabs)) = guard.as_ref() {
            if at.elapsed() < TTL {
                return tabs.clone();
            }
        }
    }
    let tabs = probe_tabs();
    *tabs_cache().lock().unwrap() = Some((Instant::now(), tabs.clone()));
    tabs
}

/// If the user is browsing a searchable site right now, return its site
/// name (matching `exec::web::OpenCli::search_url` keys). Uses only the
/// cheap tabs probe — never the PowerShell foreground probe.
pub fn current_search_site() -> Option<&'static str> {
    for tab in &current_tabs() {
        let Some(url) = tab.split(" — ").next() else {
            continue;
        };
        let Some(domain) = domain_of(url) else {
            continue;
        };
        let site = if domain.contains("youtube") {
            "youtube"
        } else if domain.contains("github") {
            "github"
        } else if domain.contains("reddit") {
            "reddit"
        } else if domain.contains("amazon") {
            "amazon"
        } else if domain.contains("twitter") || domain == "x.com" {
            "twitter"
        } else if domain.contains("spotify") {
            "spotify"
        } else if domain.contains("netflix") {
            "netflix"
        } else if domain.contains("mail.google") {
            "gmail"
        } else if domain.contains("drive.google") {
            "drive"
        } else if domain.contains("news.google") {
            "news"
        } else if domain.contains("translate.google") {
            "translate"
        } else if domain.contains("maps") {
            "maps"
        } else if domain.contains("google") {
            "google"
        } else {
            continue;
        };
        return Some(site);
    }
    None
}

/// Most-used foreground apps, for prompts/analytics. (sample count desc)
pub fn top_usage(n: usize) -> Vec<(String, u64)> {
    let guard = usage().lock().unwrap();
    let mut v: Vec<(String, u64)> = guard.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.truncate(n);
    v
}

/// Background sampler for the wake daemon: refreshes the context cache and
/// usage histogram even when the user isn't issuing commands.
pub fn spawn_sampler() {
    std::thread::spawn(|| loop {
        std::thread::sleep(SAMPLE_EVERY);
        snapshot();
    });
}
