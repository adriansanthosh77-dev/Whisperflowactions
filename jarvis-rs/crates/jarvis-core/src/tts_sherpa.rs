//! Local neural TTS via sherpa-onnx (ONNX Runtime, int8 models).
//! Backends: Pocket TTS (zero-shot voice cloning) and Supertonic 3.
//! Model packs live in <models_dir>/<pack-name>/ — downloaded once from
//! github.com/k2-fsa/sherpa-onnx releases (tts-models tag).

use sherpa_onnx::{
    GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig,
    OfflineTtsPocketModelConfig, OfflineTtsSupertonicModelConfig, Wave,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

fn models_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("JARVIS_TTS_MODELS") {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            candidates.push(d.join("models"));
            candidates.push(d.join("..").join("models"));
            candidates.push(d.join("..").join("..").join("models"));
        }
    }
    candidates.push(PathBuf::from("models"));
    candidates.push(PathBuf::from("..").join("models"));
    candidates.into_iter().find(|p| p.is_dir())
}

/// Find an extracted model pack dir by name prefix (e.g. "pocket-tts" or
/// "supertonic-3") under the models dir.
fn model_dir(prefix: &str) -> Option<PathBuf> {
    let dir = models_dir()?;
    let mut hits: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.contains(prefix))
                    .unwrap_or(false)
        })
        .collect();
    hits.sort();
    hits.pop() // newest-sorting last entry wins on name ties
}

fn num_threads() -> i32 {
    if let Ok(v) = std::env::var("JARVIS_TTS_THREADS") {
        if let Ok(n) = v.parse() {
            return n;
        }
    }
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 8) as i32)
        .unwrap_or(2)
}

fn load_pocket() -> Result<Arc<OfflineTts>, String> {
    static TTS: OnceLock<Mutex<Option<Arc<OfflineTts>>>> = OnceLock::new();
    let slot = TTS.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().map_err(|e| e.to_string())?;
    if guard.is_none() {
        let dir = model_dir("pocket-tts").ok_or("pocket-tts model pack not found under models/")?;
        let f = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
        let config = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                pocket: OfflineTtsPocketModelConfig {
                    lm_flow: f("lm_flow.int8.onnx"),
                    lm_main: f("lm_main.int8.onnx"),
                    encoder: f("encoder.onnx"),
                    decoder: f("decoder.int8.onnx"),
                    text_conditioner: f("text_conditioner.onnx"),
                    vocab_json: f("vocab.json"),
                    token_scores_json: f("token_scores.json"),
                    voice_embedding_cache_capacity: 50,
                },
                num_threads: num_threads(),
                debug: false,
                ..Default::default()
            },
            ..Default::default()
        };
        *guard = Some(Arc::new(
            OfflineTts::create(&config).ok_or("OfflineTts::create failed (pocket)")?,
        ));
    }
    Ok(guard.as_ref().unwrap().clone())
}

fn load_supertonic() -> Result<Arc<OfflineTts>, String> {
    static TTS: OnceLock<Mutex<Option<Arc<OfflineTts>>>> = OnceLock::new();
    let slot = TTS.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().map_err(|e| e.to_string())?;
    if guard.is_none() {
        let dir = model_dir("supertonic-3")
            .or_else(|| model_dir("supertonic"))
            .ok_or("supertonic model pack not found under models/")?;
        let f = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
        let config = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                supertonic: OfflineTtsSupertonicModelConfig {
                    duration_predictor: f("duration_predictor.int8.onnx"),
                    text_encoder: f("text_encoder.int8.onnx"),
                    vector_estimator: f("vector_estimator.int8.onnx"),
                    vocoder: f("vocoder.int8.onnx"),
                    tts_json: f("tts.json"),
                    unicode_indexer: f("unicode_indexer.bin"),
                    voice_style: f("voice.bin"),
                },
                num_threads: num_threads(),
                debug: false,
                ..Default::default()
            },
            ..Default::default()
        };
        *guard = Some(Arc::new(
            OfflineTts::create(&config).ok_or("OfflineTts::create failed (supertonic)")?,
        ));
    }
    Ok(guard.as_ref().unwrap().clone())
}

fn timing_enabled() -> bool {
    std::env::var("JARVIS_TTS_TIMING").is_ok()
}

fn gen_to_wav(tts: &OfflineTts, gen: &GenerationConfig, text: &str) -> Result<Vec<u8>, String> {
    let path = std::env::temp_dir().join(format!("jarvis_local_tts_{}.wav", std::process::id()));
    let t0 = std::time::Instant::now();
    let normalized = crate::tts::normalize_tts_pub(text);
    let audio = tts
        .generate_with_config(normalized.as_str(), gen, None::<fn(&[f32], f32) -> bool>)
        .ok_or("tts generation failed")?;
    if timing_enabled() {
        let secs = audio.samples().len() as f32 / audio.sample_rate().max(1) as f32;
        eprintln!(
            "[tts] generated {:.2}s audio in {:.0}ms (RTF {:.2})",
            secs,
            t0.elapsed().as_secs_f32() * 1000.0,
            t0.elapsed().as_secs_f32() / secs.max(0.01)
        );
    }
    if !audio.save(path.to_string_lossy().as_ref()) {
        return Err("wav save failed".into());
    }
    if let Ok(dump) = std::env::var("JARVIS_TTS_DUMP") {
        let _ = std::fs::copy(&path, dump);
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("wav read: {e}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(bytes)
}

/// Speak with Pocket TTS. Uses JARVIS_POCKET_VOICE (path to a reference wav)
/// for zero-shot cloning, else the pack's bundled test voice.
pub fn speak_pocket(text: &str) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let tts = load_pocket()?;
    if timing_enabled() {
        eprintln!(
            "[tts] pocket model load: {:.0}ms",
            t0.elapsed().as_secs_f32() * 1000.0
        );
    }
    let mut gen = GenerationConfig {
        speed: 1.0,
        ..Default::default()
    };
    let mut extra = HashMap::new();
    extra.insert("seed".to_string(), serde_json::json!(42));
    gen.extra = Some(extra);

    let voice_wav = std::env::var("JARVIS_POCKET_VOICE")
        .ok()
        .map(PathBuf::from)
        .or_else(|| model_dir("pocket-tts").map(|d| d.join("test_wavs").join("bria.wav")));
    if let Some(w) = voice_wav.filter(|p| p.is_file()) {
        if let Some(wave) = Wave::read(&w.to_string_lossy()) {
            gen.reference_audio = Some(wave.samples().to_vec());
            gen.reference_sample_rate = wave.sample_rate();
            gen.extra.as_mut().unwrap().insert(
                "max_reference_audio_len".to_string(),
                serde_json::json!(10.0),
            );
        }
    }

    let wav = gen_to_wav(&tts, &gen, text)?;
    super::tts::play_wav_pub(&wav)
}

/// Synthesize with Supertonic 3 and return WAV bytes (no playback).
/// Speaker sid via JARVIS_SUPERTONIC_SID (default 0).
pub fn synth_supertonic(text: &str) -> Result<Vec<u8>, String> {
    let t0 = std::time::Instant::now();
    let tts = load_supertonic()?;
    if timing_enabled() {
        eprintln!(
            "[tts] supertonic model load: {:.0}ms",
            t0.elapsed().as_secs_f32() * 1000.0
        );
    }
    let sid: i32 = std::env::var("JARVIS_SUPERTONIC_SID")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut extra = HashMap::new();
    extra.insert("lang".to_string(), serde_json::json!("en"));
    let gen = GenerationConfig {
        sid,
        num_steps: std::env::var("JARVIS_SUPERTONIC_STEPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5),
        speed: std::env::var("JARVIS_SUPERTONIC_SPEED")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0),
        extra: Some(extra),
        ..Default::default()
    };
    gen_to_wav(&tts, &gen, text)
}

/// Speak with Supertonic 3 (fixed speaker set, sid selectable via
/// JARVIS_SUPERTONIC_SID, default 0).
pub fn speak_supertonic(text: &str) -> Result<(), String> {
    let wav = synth_supertonic(text)?;
    super::tts::play_wav_pub(&wav)
}

/// Preload the default local TTS model (supertonic) without speaking.
pub fn warm() {
    let _ = load_supertonic();
}

/// Which local backends have model packs installed.
pub fn available() -> Vec<&'static str> {
    let mut v = Vec::new();
    if model_dir("supertonic").is_some() {
        v.push("supertonic");
    }
    if model_dir("pocket-tts").is_some() {
        v.push("pocket");
    }
    v
}

/// Cheap probe: model pack present (does not load the model).
pub fn probe() -> serde_json::Value {
    serde_json::json!({
        "models_dir": models_dir().map(|p| p.display().to_string()),
        "available": available(),
    })
}
