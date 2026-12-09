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

/// Persistent audio output: one rodio OutputStream+Sink owned by a dedicated
/// thread. Creating a WASAPI stream per utterance costs ~100-500 ms — that
/// was the "Yes?" lag. Playback requests are queued as WAV bytes and played
/// sequentially, which also prevents overlapping speech.
static AUDIO_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Vec<u8>>> =
    std::sync::OnceLock::new();
static PLAYER_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn audio_player() -> Option<std::sync::mpsc::Sender<Vec<u8>>> {
    if PLAYER_FAILED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let tx = AUDIO_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            use std::io::Cursor;
            let fail = |msg: &str| {
                eprintln!("[tts] {msg}");
                PLAYER_FAILED.store(true, std::sync::atomic::Ordering::Relaxed);
            };
            let (stream, handle) = match rodio::OutputStream::try_default() {
                Ok(v) => v,
                Err(e) => {
                    fail(&format!("no audio output device ({e}) — playback disabled"));
                    return;
                }
            };
            let sink = match rodio::Sink::try_new(&handle) {
                Ok(s) => s,
                Err(e) => {
                    fail(&format!("sink create failed: {e}"));
                    return;
                }
            };
            for bytes in rx.iter() {
                match rodio::Decoder::new(Cursor::new(bytes)) {
                    Ok(dec) => {
                        sink.append(dec);
                        sink.sleep_until_end();
                    }
                    Err(e) => eprintln!("[tts] decode failed: {e}"),
                }
            }
            drop(sink);
            drop(stream);
        });
        tx
    });
    Some(tx.clone())
}

/// Play WAV bytes — queued on the persistent player when available,
/// PowerShell SoundPlayer as fallback.
pub(crate) fn play_wav(bytes: &[u8]) -> Result<(), String> {
    if let Some(tx) = audio_player() {
        if tx.send(bytes.to_vec()).is_ok() {
            return Ok(());
        }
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
        // Warm the persistent audio stream and pre-render "Yes?" so the
        // wake ack is instant — no device init or synthesis on the hot path.
        let _ = audio_player();
        if let Ok(wav) = crate::tts_sherpa::synth_supertonic("Yes?") {
            let _ = YES_CLIP.set(wav);
        }
    });
}

/// Speak the cached "Yes?" clip instantly; falls back to a direct local
/// synth (NOT the full backend chain — Edge TTS is network-bound and was
/// the "Yes?" lag when the clip wasn't primed yet).
pub fn speak_yes() {
    if let Some(wav) = YES_CLIP.get() {
        let bytes = wav.clone();
        std::thread::spawn(move || {
            let _ = play_wav(&bytes);
        });
    } else {
        std::thread::spawn(|| {
            match crate::tts_sherpa::synth_supertonic("Yes?") {
                Ok(wav) => {
                    let _ = YES_CLIP.set(wav.clone());
                    let _ = play_wav(&wav);
                }
                Err(_) => {
                    speak("Yes?");
                }
            }
        });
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
