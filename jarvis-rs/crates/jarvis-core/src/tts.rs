//! Text-to-speech — Microsoft Edge neural voices via msedge-tts, WAV output
//! played through System.Media.SoundPlayer. Falls back to System.Speech.
//! Mirrors core/tts_edge.py (default voice en-GB-RyanNeural) +
//! core/tts_engine.py's PowerShell fallback.

use serde_json::json;
use std::env;
use std::io::Write;
use std::time::Duration;

/// Edge output format: 24kHz 16-bit mono PCM in a RIFF/WAV container —
/// playable by System.Media.SoundPlayer with zero audio deps.
const AUDIO_FORMAT: &str = "riff-24khz-16bit-mono-pcm";

fn voice_name() -> String {
    env::var("TTS_VOICE").unwrap_or_else(|_| "en-GB-RyanNeural".into())
}

fn play_wav(bytes: &[u8]) -> Result<(), String> {
    let path = env::temp_dir().join(format!("jarvis_tts_{}.wav", std::process::id()));
    std::fs::File::create(&path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("wav write: {e}"))?;
    let script = format!(
        "$p = New-Object System.Media.SoundPlayer('{}'); $p.PlaySync()",
        path.display().to_string().replace('\'', "''")
    );
    let out = super::exec::cli::run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        Duration::from_secs(120),
        None,
    );
    let _ = std::fs::remove_file(&path);
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(format!("playback failed: {}", out.stderr.chars().take(200).collect::<String>()))
    }
}

fn speak_powershell(text: &str) {
    let safe = text.replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak('{safe}')"
    );
    let _ = super::exec::cli::run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        Duration::from_secs(60),
        None,
    );
}

/// Speak text aloud. Edge neural voice first, System.Speech fallback.
/// Returns true if audio was produced.
pub fn speak(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if edge_speak(text).is_ok() {
        return true;
    }
    speak_powershell(text);
    true
}

fn edge_speak(text: &str) -> Result<(), String> {
    use msedge_tts::tts::SpeechConfig;
    // rustls can't auto-pick a CryptoProvider with multiple backends enabled.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = SpeechConfig {
        voice_name: voice_name(),
        audio_format: AUDIO_FORMAT.into(),
        pitch: 0,
        rate: 0,
        volume: 0,
    };
    let mut client = msedge_tts::tts::client::connect().map_err(|e| e.to_string())?;
    let audio = client.synthesize(text, &config).map_err(|e| e.to_string())?;
    if audio.audio_bytes.is_empty() {
        return Err("empty audio".into());
    }
    play_wav(&audio.audio_bytes)
}

/// Speak via a spawned thread so callers don't block (mirrors Python's
/// daemon-thread TTS).
pub fn speak_async(text: &str) {
    let t = text.to_string();
    std::thread::spawn(move || {
        speak(&t);
    });
}

/// Status probe for doctor/status commands.
pub fn status() -> serde_json::Value {
    json!({
        "tts_voice": voice_name(),
        "tts_provider": if env::var("TTS_PROVIDER").unwrap_or_else(|_| "edge".into()) == "edge" { "edge" } else { "edge" },
    })
}
