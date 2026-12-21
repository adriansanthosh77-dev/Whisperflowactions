//! Native PC ops — keyboard/mouse via enigo, app launching, system queries.
//! Mirrors the pc_executor native paths (platform_utils + _type/_press/_hotkey).

use enigo::{
    Direction::{Press, Release},
    Enigo, Key, Keyboard, Settings,
};
use serde_json::{json, Value};
use std::process::Command;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub struct Native {
    enigo: Enigo,
}

impl Native {
    pub fn new() -> Self {
        Self {
            enigo: Enigo::new(&Settings::default()).expect("enigo init"),
        }
    }

    // ── input ─────────────────────────────────────────────────────────

    fn keycode(k: &str) -> Option<Key> {
        Some(match k.to_lowercase().as_str() {
            "enter" | "return" => Key::Return,
            "escape" | "esc" => Key::Escape,
            "tab" => Key::Tab,
            "space" => Key::Space,
            "backspace" => Key::Backspace,
            "delete" => Key::Delete,
            "up" => Key::UpArrow,
            "down" => Key::DownArrow,
            "left" => Key::LeftArrow,
            "right" => Key::RightArrow,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "insert" => Key::Insert,
            "f1" => Key::F1,
            "f2" => Key::F2,
            "f3" => Key::F3,
            "f4" => Key::F4,
            "f5" => Key::F5,
            "f6" => Key::F6,
            "f7" => Key::F7,
            "f8" => Key::F8,
            "f9" => Key::F9,
            "f10" => Key::F10,
            "f11" => Key::F11,
            "f12" => Key::F12,
            "ctrl" | "control" => Key::Control,
            "shift" => Key::Shift,
            "alt" => Key::Alt,
            "win" | "windows" | "meta" | "super" => Key::Meta,
            "capslock" => Key::CapsLock,
            "minus" | "-" => Key::Unicode('-'),
            "plus" | "=" => Key::Unicode('+'),
            "0" => Key::Unicode('0'),
            _ => return None,
        })
    }

    /// Named media/system keys that aren't enigo Key variants — handled via
    /// PowerShell SendKeys / nircmd-style commands where needed.
    fn special_key(k: &str) -> Option<&'static str> {
        Some(match k.to_lowercase().as_str() {
            "volume_mute" => "VOLUME_MUTE",
            "volume_down" => "VOLUME_DOWN",
            "volume_up" => "VOLUME_UP",
            "media_play_pause" => "MEDIA_PLAY_PAUSE",
            "media_next" => "MEDIA_NEXT",
            "media_previous" => "MEDIA_PREVIOUS",
            _ => return None,
        })
    }

    fn press_special(&self, name: &str) -> bool {
        // VK codes for media keys via PowerShell SendKeys isn't reliable for
        // these; use enigo's Key::Media if available, else WScript fallback.
        let vk = match name {
            "VOLUME_MUTE" => 0xAD,
            "VOLUME_DOWN" => 0xAE,
            "VOLUME_UP" => 0xAF,
            "MEDIA_PLAY_PAUSE" => 0xB3,
            "MEDIA_NEXT" => 0xB0,
            "MEDIA_PREVIOUS" => 0xB1,
            _ => return false,
        };
        // keybd_event via PowerShell — simplest dependency-free path.
        let script = format!(
            "Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, int dwExtraInfo);' -Name K -Namespace W; [W.K]::keybd_event({vk},0,0,0); [W.K]::keybd_event({vk},0,2,0)"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(0x0800_0000)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn tap(&mut self, keys: &[String]) -> Result<(), String> {
        // Momentary media/system keys fire independently via keybd_event.
        let mut normal: Vec<String> = Vec::new();
        for k in keys {
            if let Some(sp) = Self::special_key(k) {
                self.press_special(sp);
            } else {
                normal.push(k.clone());
            }
        }
        // Resolve all keys.
        let mut resolved: Vec<Key> = Vec::new();
        for k in &normal {
            if k.chars().count() == 1 {
                resolved.push(Key::Unicode(k.chars().next().unwrap()));
                continue;
            }
            match Self::keycode(k) {
                Some(key) => resolved.push(key),
                None => return Err(format!("unknown key: {k}")),
            }
        }
        // Press modifiers first, then the rest; release in reverse.
        let (mods, rest): (Vec<Key>, Vec<Key>) = resolved
            .iter()
            .cloned()
            .partition(|k| matches!(k, Key::Control | Key::Shift | Key::Alt | Key::Meta));
        for k in &mods {
            self.enigo.key(*k, Press).map_err(|e| e.to_string())?;
        }
        for k in &rest {
            self.enigo.key(*k, Press).map_err(|e| e.to_string())?;
        }
        std::thread::sleep(Duration::from_millis(30));
        for k in rest.iter().rev() {
            self.enigo.key(*k, Release).map_err(|e| e.to_string())?;
        }
        for k in mods.iter().rev() {
            self.enigo.key(*k, Release).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        // enigo text() injects unicode via SendInput on Windows.
        self.enigo.text(text).map_err(|e| e.to_string())
    }

    // ── ops ───────────────────────────────────────────────────────────

    pub fn press(&mut self, key: &str) -> Value {
        match Self::special_key(key) {
            Some(sp) => {
                if self.press_special(sp) {
                    return json!({"ok": true, "message": format!("Pressed {key}.")});
                }
                return json!({"ok": false, "error": {"message": format!("unsupported key {key}")}});
            }
            None => {}
        }
        match self.tap(&[key.to_string()]) {
            Ok(()) => json!({"ok": true, "message": format!("Pressed {key}.")}),
            Err(e) => json!({"ok": false, "error": {"message": e}}),
        }
    }

    pub fn hotkey(&mut self, keys: &[String]) -> Value {
        match self.tap(keys) {
            Ok(()) => json!({"ok": true, "message": "Pressed hotkey."}),
            Err(e) => json!({"ok": false, "error": {"message": e}}),
        }
    }

    pub fn launch_app(&self, name: &str) -> Value {
        // `start` handles exe names, app paths, URLs, and files.
        let target = name.trim();
        if target.is_empty() {
            return json!({"ok": false, "error": {"message": "no app specified"}});
        }
        let out = super::cli::run_quiet(
            "cmd",
            &["/c", "start", "", "/b", target],
            Duration::from_secs(10),
        );
        if out.code == Some(0) || out.code.is_none() {
            json!({"ok": true, "message": format!("Launched {target}.")})
        } else {
            json!({"ok": false, "error": {"message": out.stderr.chars().take(200).collect::<String>()}})
        }
    }

    pub fn open_file(&self, path: &str) -> Value {
        if path.is_empty() {
            return json!({"ok": false, "error": {"message": "no path"}});
        }
        let out = super::cli::run("explorer.exe", &[path], Duration::from_secs(10), None);
        if out.code == Some(1) || out.code == Some(0) {
            json!({"ok": true, "message": format!("Opened {path}.")})
        } else {
            json!({"ok": false, "error": {"message": out.stderr.chars().take(200).collect::<String>()}})
        }
    }

    // ── system queries ────────────────────────────────────────────────

    fn ps(&self, script: &str) -> String {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .creation_flags(0x0800_0000)
            .output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }

    pub fn battery(&self) -> Value {
        let pct = self.ps("(Get-CimInstance Win32_Battery | Select-Object -First 1 -ExpandProperty EstimatedChargeRemaining)");
        let n: i64 = pct.trim().parse().unwrap_or(-1);
        if n >= 0 {
            json!({"ok": true, "message": format!("Battery is at {n}%."), "data": {"battery": n}})
        } else {
            json!({"ok": true, "message": "No battery detected (desktop PC)."})
        }
    }

    pub fn time_now(&self) -> Value {
        let t = chrono_lite();
        json!({"ok": true, "message": format!("It's {t}.")})
    }

    pub fn date_now(&self) -> Value {
        let d = chrono_lite_date();
        json!({"ok": true, "message": format!("Today is {d}.")})
    }

    pub fn user(&self) -> Value {
        let u = std::env::var("USERNAME").unwrap_or_else(|_| "unknown".into());
        json!({"ok": true, "message": format!("Current user is {u}.")})
    }

    pub fn ip(&self) -> Value {
        let out = Command::new("ipconfig").output().ok();
        let text = out
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        // First IPv4 after an adapter line.
        let mut last_adapter = String::new();
        for line in text.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            if !l.starts_with("IPv4") && !l.contains(':') == false && l.ends_with(':') {
                last_adapter = l.trim_end_matches(':').to_string();
            }
            if l.starts_with("IPv4") {
                if let Some(ip) = l.split(':').nth(1).map(|s| s.trim().to_string()) {
                    return json!({"ok": true, "message": format!("IP address is {ip} ({last_adapter}).")});
                }
            }
        }
        json!({"ok": false, "error": {"message": "could not determine IP"}})
    }

    pub fn resolution(&self) -> Value {
        let r = self.ps("Add-Type -AssemblyName System.Windows.Forms; $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds.Size; \"$($b.Width)x$($b.Height)\"");
        if r.is_empty() {
            return json!({"ok": false, "error": {"message": "could not determine resolution"}});
        }
        json!({"ok": true, "message": format!("Screen resolution is {r}.")})
    }

    pub fn health(&self) -> Value {
        let cpu = self.ps("(Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average");
        let mem = self.ps("[math]::Round((Get-CimInstance Win32_OperatingSystem | ForEach-Object { ($_.TotalVisibleMemorySize - $_.FreePhysicalMemory) / $_.TotalVisibleMemorySize * 100 }), 0)");
        json!({"ok": true, "message": format!("CPU ~{cpu}%, memory ~{mem}% used.")})
    }
}

fn chrono_lite() -> String {
    // No chrono dep — shell out once (cheap enough for a voice command).
    Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Date -Format 'h:mm tt'"])
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

fn chrono_lite_date() -> String {
    Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Get-Date -Format 'dddd, MMMM d, yyyy'",
        ])
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}
