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

/// Play WAV bytes through the default output device via rodio (WASAPI).
fn play_wav_rodio(bytes: &[u8]) -> Result<(), String> {
    use std::io::Cursor;
    let (stream, handle) = rodio::OutputStream::try_default().map_err(|e| e.to_string())?;
    let sink = rodio::Sink::try_new(&handle).map_err(|e| e.to_string())?;
    let decoder = rodio::Decoder::new(Cursor::new(bytes.to_vec())).map_err(|e| e.to_string())?;
    sink.append(decoder);
    sink.sleep_until_end();
    drop(sink);
    drop(stream);
    Ok(())
}

pub(crate) fn play_wav(bytes: &[u8]) -> Result<(), String> {
    if play_wav_rodio(bytes).is_ok() {
        return Ok(());
    }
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

/// Speak text aloud. Backend order is controlled by JARVIS_TTS:
///   pocket | supertonic | edge | system | auto (default)
/// auto tries local sherpa-onnx models first, then Edge, then System.Speech.
/// Returns true if audio was produced.
pub fn speak(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    match env::var("JARVIS_TTS").unwrap_or_else(|_| "auto".into()).as_str() {
        "pocket" => {
            if crate::tts_sherpa::speak_pocket(text).is_ok() {
                return true;
            }
        }
        "supertonic" => {
            if crate::tts_sherpa::speak_supertonic(text).is_ok() {
                return true;
            }
        }
        "edge" => {
            if edge_speak(text).is_ok() {
                return true;
            }
        }
        "system" => {
            speak_powershell(text);
            return true;
        }
        _ => {
            for backend in crate::tts_sherpa::available() {
                let ok = match backend {
                    "pocket" => crate::tts_sherpa::speak_pocket(text).is_ok(),
                    "supertonic" => crate::tts_sherpa::speak_supertonic(text).is_ok(),
                    _ => false,
                };
                if ok {
                    return true;
                }
            }
            if edge_speak(text).is_ok() {
                return true;
            }
        }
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

pub(crate) fn play_wav_pub(bytes: &[u8]) -> Result<(), String> {
    play_wav(bytes)
}

/// Direct backend call for the `jarvis tts <backend>` subcommand.
pub fn speak_with_backend(text: &str, backend: &str) -> Result<(), String> {
    match backend {
        "edge" => edge_speak(text),
        "system" => {
            speak_powershell(text);
            Ok(())
        }
        _ => Err(format!("unknown backend '{backend}'")),
    }
}

static YES_CLIP: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

/// Pre-render the wake acknowledgement ("Yes?") so the reply is instant.
/// Call once at startup; falls back to normal TTS if synthesis fails.
pub fn prime_ack() {
    std::thread::spawn(|| {
        if let Ok(wav) = crate::tts_sherpa::synth_supertonic("Yes?") {
            let _ = YES_CLIP.set(wav);
        }
    });
}

/// Speak the cached "Yes?" clip instantly; falls back to async TTS.
pub fn speak_yes() {
    if let Some(wav) = YES_CLIP.get() {
        let bytes = wav.clone();
        std::thread::spawn(move || {
            let _ = play_wav(&bytes);
        });
    } else {
        speak_async("Yes?");
    }
}

/// Speak via a spawned thread so callers don't block (mirrors Python's
/// daemon-thread TTS).
pub fn speak_async(text: &str) {
    let t = text.to_string();
    std::thread::spawn(move || {
        speak(&t);
    });
}

pub fn speak_system(text: &str) {
    speak_powershell(text);
}

/// Status probe for doctor/status commands.
pub fn status() -> serde_json::Value {
    json!({
        "tts_voice": voice_name(),
        "tts_provider": env::var("TTS_PROVIDER").unwrap_or_else(|_| "auto".into()),
        "tts_backend_env": env::var("JARVIS_TTS").unwrap_or_else(|_| "auto".into()),
        "local_tts": crate::tts_sherpa::probe(),
    })
}
