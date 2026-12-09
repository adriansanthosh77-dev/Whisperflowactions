//! File/process ops — ports of pc_executor's `_find_file`, `_delete_file`,
//! `_kill_process`, `_rename_item`, and `_screenshot`.
//!
//! File searches are confined to SAFE_DIRS (Desktop/Downloads/Documents),
//! matching the Python safety model. Deletion additionally requires the
//! resolved path to live under a safe dir.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::cli;

/// Mirrors pc_executor.SAFE_DIRS.
fn safe_dirs() -> Vec<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    if home.is_empty() {
        return Vec::new();
    }
    let home = PathBuf::from(home);
    ["Desktop", "Downloads", "Documents"]
        .iter()
        .map(|d| home.join(d))
        .collect()
}

fn under_safe_dir(path: &Path) -> bool {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    safe_dirs().iter().any(|root| {
        root.canonicalize()
            .map(|r| canon.starts_with(r))
            .unwrap_or(false)
    })
}

/// Expand a leading `~` and `%VAR%` segments, then return the path if it
/// exists, else the first `_find_matches` hit — same as `_resolve_path`.
fn resolve_path(target: &str) -> Option<PathBuf> {
    let t = target.trim().trim_matches('"');
    if t.is_empty() {
        return None;
    }
    let mut expanded = t.replace('~', &home_dir());
    // %VAR% expansion (best-effort; unknown vars stay literal).
    while let Some(start) = expanded.find('%') {
        let rest = &expanded[start + 1..];
        let Some(end) = rest.find('%') else { break };
        let var = &rest[..end];
        if let Ok(val) = std::env::var(var) {
            expanded = format!("{}{}{}", &expanded[..start], val, &rest[end + 1..]);
        } else {
            break;
        }
    }
    let p = PathBuf::from(&expanded);
    if p.exists() {
        return Some(p);
    }
    find_matches(t).into_iter().next()
}

fn home_dir() -> String {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default()
}

/// Port of `_find_matches`: top-level scan of SAFE_DIRS, then one level
/// deep, then a bounded deep fallback.
fn find_matches(query: &str) -> Vec<PathBuf> {
    let query = query.trim().trim_matches('"').to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut results: Vec<PathBuf> = Vec::new();

    // Priority 1: direct children of safe dirs.
    for root in safe_dirs() {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.contains(&query) {
                results.push(e.path());
                if results.len() >= 10 {
                    return results;
                }
            }
        }
    }

    // Priority 2: one level deeper.
    if results.is_empty() {
        for root in safe_dirs() {
            let Ok(rd) = std::fs::read_dir(&root) else { continue };
            for e in rd.flatten() {
                if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let Ok(sub) = std::fs::read_dir(e.path()) else { continue };
                for s in sub.flatten() {
                    let name = s.file_name().to_string_lossy().to_lowercase();
                    if name.contains(&query) {
                        results.push(s.path());
                        if results.len() >= 15 {
                            return results;
                        }
                    }
                }
            }
        }
    }

    // Priority 3: bounded deep scan (cap total hits at 5).
    if results.is_empty() {
        for root in safe_dirs() {
            deep_scan(&root, &query, 6, &mut results);
            if results.len() >= 5 {
                break;
            }
        }
        results.truncate(5);
    }
    results
}

fn deep_scan(dir: &Path, query: &str, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 || out.len() >= 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= 5 {
            return;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        if name.contains(query) {
            out.push(e.path());
            continue;
        }
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            deep_scan(&e.path(), query, depth - 1, out);
        }
    }
}

// ── ops ─────────────────────────────────────────────────────────────

/// `find_file` — search SAFE_DIRS for `query`, open the best match.
pub fn find_file(query: &str) -> Value {
    let query = query.trim();
    if query.is_empty() {
        return json!({"ok": false, "error": {"message": "No file search query."}});
    }
    let matches = find_matches(query);
    let Some(best) = matches.first() else {
        return json!({"ok": false, "error": {"message": format!("No file found for: {query}")}});
    };
    let name = best.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let out = cli::run("cmd", &["/c", "start", "", &best.to_string_lossy()], Duration::from_secs(10), None);
    if out.code == Some(0) || out.code.is_none() {
        let list: Vec<String> = matches.iter().take(10).map(|p| p.to_string_lossy().to_string()).collect();
        json!({
            "ok": true,
            "message": format!("Found and opened: {name}"),
            "data": {"matches": list}
        })
    } else {
        json!({"ok": false, "error": {"message": format!("Found {name} but failed to open it.")}})
    }
}

/// `delete` — remove a file/dir resolved under SAFE_DIRS.
pub fn delete_file(target: &str) -> Value {
    let Some(path) = resolve_path(target) else {
        return json!({"ok": false, "error": {"message": format!("Could not find file to delete: {target}")}});
    };
    if !path.exists() {
        return json!({"ok": false, "error": {"message": format!("Could not find file to delete: {target}")}});
    }
    if !under_safe_dir(&path) {
        return json!({"ok": false, "error": {"message": format!("Deletion restricted: {} is outside of safe user directories.", path.display())}});
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let res = if path.is_dir() {
        std::fs::remove_dir_all(&path)
    } else {
        std::fs::remove_file(&path)
    };
    match res {
        Ok(()) => json!({"ok": true, "message": format!("Deleted {name}.")}),
        Err(e) => json!({"ok": false, "error": {"message": format!("Delete failed: {e}")}}),
    }
}

/// `kill` — taskkill /F /IM <name>.exe, mirroring `_kill_process`.
pub fn kill_process(target: &str) -> Value {
    let mut t = target.trim().trim_matches('"').to_lowercase();
    if t.is_empty() {
        return json!({"ok": false, "error": {"message": "No process specified to kill."}});
    }
    // Same allowlist as Python: [a-zA-Z0-9_.-]+
    if !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-') {
        return json!({"ok": false, "error": {"message": format!("Invalid process name: {t}")}});
    }
    if cfg!(windows) && !t.ends_with(".exe") {
        t.push_str(".exe");
    }
    let out = cli::run("taskkill", &["/F", "/IM", &t], Duration::from_secs(10), None);
    let combined = format!("{}{}", out.stdout, out.stderr);
    if out.code == Some(0) {
        json!({"ok": true, "message": format!("Killed process {t}.")})
    } else {
        json!({"ok": false, "error": {"message": format!("Failed to kill {t}: {}", combined.trim().chars().take(200).collect::<String>())}})
    }
}

/// Paths of the current Explorer selection, via Shell.Application COM —
/// port of `_get_explorer_selection`. Returns empty when the foreground
/// window isn't an Explorer folder view.
fn explorer_selection() -> Vec<PathBuf> {
    let script = r#"
$ErrorActionPreference = 'SilentlyContinue'
Add-Type -MemberDefinition @'
using System;
using System.Runtime.InteropServices;
public class FGWin {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
'@ -Name FGWin -Namespace W
$hwnd = [W.FGWin]::GetForegroundWindow().ToInt64()
$shell = New-Object -ComObject Shell.Application
foreach ($w in $shell.Windows()) {
    if ([int64]$w.HWND -eq $hwnd) {
        foreach ($item in $w.Document.SelectedItems()) {
            Write-Output $item.Path
        }
    }
}
"#;
    let out = cli::run("powershell", &["-NoProfile", "-Command", script], Duration::from_secs(15), None);
    out.stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// `rename_file` — rename the file selected in the foreground Explorer
/// window. `new_name` comes from op data or falls back to the target.
pub fn rename_file(new_name: &str) -> Value {
    let new_name = new_name.trim().trim_matches('"');
    if new_name.is_empty() {
        return json!({"ok": false, "error": {"message": "No new name provided."}});
    }
    let selection = explorer_selection();
    let Some(old_path) = selection.first() else {
        return json!({"ok": false, "error": {"message": "No file selected in Explorer. Please click a file first."}});
    };
    let mut name = new_name.to_string();
    // Preserve extension if the new name doesn't carry one.
    if !name.contains('.') {
        if let Some(ext) = old_path.extension().and_then(|e| e.to_str()) {
            name = format!("{name}.{ext}");
        }
    }
    let new_path = old_path.with_file_name(&name);
    match std::fs::rename(old_path, &new_path) {
        Ok(()) => json!({"ok": true, "message": format!("Renamed to {name}")}),
        Err(e) => json!({"ok": false, "error": {"message": format!("Rename failed: {e}")}}),
    }
}

/// `screenshot` — capture the virtual screen to data/screenshots/.
pub fn screenshot() -> Value {
    let dir = PathBuf::from("data").join("screenshots");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return json!({"ok": false, "error": {"message": format!("Screenshot failed: {e}")}});
    }
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let out_path = dir.join(format!("screenshot_{ts}.png"));
    // Embed the path as a single-quoted PS literal (' escaped as '').
    let ps_path = out_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$path = '{ps_path}'
$b = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
$bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
"#
    );
    let out = cli::run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        Duration::from_secs(20),
        None,
    );
    if out.code == Some(0) && out_path.exists() {
        json!({
            "ok": true,
            "message": format!("Saved screenshot to {}.", out_path.display()),
            "data": {"path": out_path.to_string_lossy().to_string()}
        })
    } else {
        let err = out.stderr.trim().chars().take(200).collect::<String>();
        json!({"ok": false, "error": {"message": format!("Screenshot failed: {err}")}})
    }
}
