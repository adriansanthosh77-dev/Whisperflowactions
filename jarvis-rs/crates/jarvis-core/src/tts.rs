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
static AUDIO_TX: std::sync::OnceLock<std::sync::mpsc::Sender<Vec<u8>>> = std::sync::OnceLock::new();
static PLAYER_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When the most recent queued clip finished playing. The wake loop uses
/// this to avoid hearing JARVIS's own TTS reply as a follow-up command.
static LAST_PLAY_END: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Timestamp of the end of the last played clip, if any.
pub fn last_playback_end() -> Option<std::time::Instant> {
    *LAST_PLAY_END.lock().unwrap()
}

/// Clips queued on the player thread but not yet finished. Lets CLI
/// callers wait for actual drain instead of guessing at durations.
static PLAY_QUEUED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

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
                        *LAST_PLAY_END.lock().unwrap() = Some(std::time::Instant::now());
                    }
                    Err(e) => eprintln!("[tts] decode failed: {e}"),
                }
                PLAY_QUEUED.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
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
    // JARVIS_TTS_MUTE=1: synthesize but skip playback — used by sims/tests.
    if env::var_os("JARVIS_TTS_MUTE").is_some() {
        return Ok(());
    }
    if let Some(tx) = audio_player() {
        if tx.send(bytes.to_vec()).is_ok() {
            PLAY_QUEUED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        Err(format!(
            "playback failed: {}",
            out.stderr.chars().take(200).collect::<String>()
        ))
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

// ── Number normalization ─────────────────────────────────────────────
// Neural TTS mangles bare digits ("5:16 PM" came out garbled). Replies are
// short and formulaic, so expanding numbers to words is cheap and safe.

const ONES: &[&str] = &[
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen",
    "nineteen",
];
const TENS: &[&str] = &[
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn num_words(n: u64) -> String {
    if n < 20 {
        return ONES[n as usize].to_string();
    }
    if n < 100 {
        let (t, o) = ((n / 10) as usize, (n % 10) as usize);
        return if o == 0 {
            TENS[t].to_string()
        } else {
            format!("{} {}", TENS[t], ONES[o])
        };
    }
    if n < 1000 {
        let (h, r) = (n / 100, n % 100);
        return if r == 0 {
            format!("{} hundred", ONES[h as usize])
        } else {
            format!("{} hundred {}", ONES[h as usize], num_words(r))
        };
    }
    if n < 1_000_000 {
        let (th, r) = (n / 1000, n % 1000);
        return if r == 0 {
            format!("{} thousand", num_words(th))
        } else {
            format!("{} thousand {}", num_words(th), num_words(r))
        };
    }
    n.to_string()
}

/// Expand digit runs to words: "5:16 PM" → "five sixteen PM",
/// "3.5" → "three point five", "100" → "one hundred".
fn normalize_tts(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && matches!(chars[i], '0'..='9' | ':' | '.' | ',') {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            out.push_str(&digits_run_words(&run));
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Public wrapper so tts_sherpa (and tests) share the same normalization.
pub fn normalize_tts_pub(text: &str) -> String {
    normalize_tts(text)
}

fn digits_run_words(run: &str) -> String {
    if run.contains(':') {
        // Time-like "5:16" → "five sixteen" (AM/PM letters pass through).
        return run
            .split(':')
            .map(|p| p.trim().parse::<u64>().map(num_words).unwrap_or_else(|_| p.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
    }
    if run.contains('.') {
        let mut parts = run.splitn(2, '.');
        let int = parts.next().unwrap_or("0").replace(',', "");
        let frac = parts.next().unwrap_or("");
        let mut s = int.parse::<u64>().map(num_words).unwrap_or_else(|_| int);
        if !frac.is_empty() {
            s.push_str(" point");
            for d in frac.chars() {
                if d.is_ascii_digit() {
                    s.push(' ');
                    s.push_str(ONES[d.to_digit(10).unwrap() as usize]);
                }
            }
        }
        return s;
    }
    let cleaned = run.replace(',', "");
    cleaned
        .parse::<u64>()
        .map(num_words)
        .unwrap_or_else(|_| run.to_string())
}

/// Speak text aloud. Backend order is controlled by JARVIS_TTS:
///   pocket | supertonic | edge | system | auto (default)
/// auto tries local sherpa-onnx models first, then Edge, then System.Speech.
/// Returns true if audio was produced.
pub fn speak(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let normalized = normalize_tts(text);
    let text = normalized.as_str();
    match env::var("JARVIS_TTS")
        .unwrap_or_else(|_| "auto".into())
        .as_str()
    {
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

#[allow(deprecated)]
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
    let normalized = normalize_tts(text);
    let audio = client
        .synthesize(normalized.as_str(), &config)
        .map_err(|e| e.to_string())?;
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
        std::thread::spawn(|| match crate::tts_sherpa::synth_supertonic("Yes?") {
            Ok(wav) => {
                let _ = YES_CLIP.set(wav.clone());
                let _ = play_wav(&wav);
            }
            Err(_) => {
                speak("Yes?");
            }
        });
    }
}

/// Short synthesized earcon — no TTS, no network. Two soft sine notes with
/// an exponential decay envelope: ascending for success, descending for
/// failure. Played through the same persistent rodio stream as everything
/// else, so it costs ~10 ms to queue.
static CHIME_OK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
static CHIME_ERR: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

fn chime_wav(notes: &[(f32, u32)], gain: f32) -> Vec<u8> {
    const RATE: u32 = 22050;
    let mut pcm: Vec<i16> = Vec::new();
    let gap = (RATE as f32 * 0.015) as usize;
    for &(freq, dur_ms) in notes {
        let n = (RATE as f32 * dur_ms as f32 / 1000.0) as usize;
        for i in 0..n {
            // 8 ms raised-cosine attack + exponential decay — no clicks.
            let t = i as f32 / RATE as f32;
            let attack =
                ((i as f32 / (RATE as f32 * 0.008)).min(1.0) * std::f32::consts::FRAC_PI_2).sin();
            let env = attack * (-3.0 * t / (dur_ms as f32 / 1000.0)).exp();
            let s = (2.0 * std::f32::consts::PI * freq * t).sin() * env * gain;
            pcm.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        }
        pcm.extend(std::iter::repeat(0i16).take(gap));
    }
    // Trim the trailing gap.
    pcm.truncate(pcm.len().saturating_sub(gap));
    let data_len = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

/// Audible command receipt/completion cue. `ok=true` → bright ascending
/// two-note chime; `ok=false` → low descending buzz. Non-blocking.
pub fn chime(ok: bool) {
    let slot = if ok { &CHIME_OK } else { &CHIME_ERR };
    let wav = slot.get_or_init(|| {
        chime_wav(
            if ok {
                &[(659.25, 90), (987.77, 160)] // E5 → B5
            } else {
                &[(233.08, 110), (155.56, 180)] // Bb3 → Eb3
            },
            0.35,
        )
    });
    let bytes = wav.clone();
    std::thread::spawn(move || {
        let _ = play_wav(&bytes);
    });
}

/// Speak via a spawned thread so callers don't block (mirrors Python's
/// daemon-thread TTS).
pub fn speak_async(text: &str) {
    eprintln!("[tts] speak: {text}");
    let t = text.to_string();
    std::thread::spawn(move || {
        speak(&t);
    });
}

pub fn speak_system(text: &str) {
    speak_powershell(text);
}

/// Block until queued playback drains. The rodio player is a background
/// thread, so short-lived CLI invocations (`jarvis say`, `jarvis tts`)
/// must wait here or the process exits before any audio is heard.
pub fn wait_playback(timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while PLAY_QUEUED.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        if std::time::Instant::now() > deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_words() {
        assert_eq!(normalize_tts("It's 5:16 PM."), "It's five sixteen PM.");
        assert_eq!(normalize_tts("Battery is at 100%."), "Battery is at one hundred%.");
        assert_eq!(normalize_tts("open 3 tabs"), "open three tabs");
        assert_eq!(normalize_tts("pi is 3.14"), "pi is three point one four");
        assert_eq!(normalize_tts("1,000 files"), "one thousand files");
        assert_eq!(normalize_tts("no digits here"), "no digits here");
    }
}
