//! Always-on "hey jarvis" wake-word listener.
//!
//! Pipeline (all sherpa-onnx / ONNX Runtime, fully local):
//!   mic (cpal) → resample 16 kHz → streaming KeywordSpotter (zipformer
//!   KWS, "hey jarvis") arms the listen window AND streaming zipformer ASR
//!   emits partial text (early wake) + endpoint events (utterance done,
//!   ~0.4 s trailing silence) AND Silero VAD segments speech (dumps only
//!   when streaming is on; legacy path transcribes VAD segments with
//!   Parakeet TDT int8 instead) → plan() → execute → speak.

use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, LinearResampler, OfflineRecognizer,
    OfflineRecognizerConfig, OfflineTransducerModelConfig, OnlineModelConfig, OnlineRecognizer,
    OnlineRecognizerConfig, OnlineTransducerModelConfig, SileroVadModelConfig, VadModelConfig,
    VoiceActivityDetector,
};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::exec::PcExecutor;
use crate::tts;
use crate::{cmdlog, hud};
use serde_json::Value;

const SAMPLE_RATE: i32 = 16000;
/// Keyword phones for "hey jarvis" (HH EY JH AA R V IH S), two stress variants.
const KEYWORDS: &str = "HH EY1 JH AA1 R V IH0 S @HEY_JARVIS\n";

fn find_dir(models: &PathBuf, prefix: &str) -> Option<PathBuf> {
    let mut hits: Vec<PathBuf> = std::fs::read_dir(models)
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
    hits.pop()
}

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
    candidates.into_iter().find(|p| p.is_dir())
}

fn f(path: &PathBuf, name: &str) -> String {
    path.join(name).to_string_lossy().into_owned()
}

/// Pick a model file inside a KWS pack dir: `<prefix>*`, preferring the
/// `.int8.onnx` variant (zh-en ships fp32 decoders, gigaspeech ships int8).
fn pick_model(dir: &PathBuf, prefix: &str) -> Option<String> {
    let mut cands: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let n = p.file_name()?.to_str()?.to_string();
            (p.is_file() && n.starts_with(prefix) && (n.ends_with(".onnx")))
                .then(|| p.to_string_lossy().into_owned())
        })
        .collect();
    cands.sort();
    cands
        .iter()
        .find(|p| p.ends_with(".int8.onnx"))
        .or_else(|| cands.first())
        .cloned()
}

/// KWS pack dir: JARVIS_KWS_PACK=<substring> overrides the default zh-en pack.
fn kws_pack_dir(models: &PathBuf) -> Option<PathBuf> {
    let pref = std::env::var("JARVIS_KWS_PACK").unwrap_or_else(|_| "kws-zipformer-zh-en".into());
    find_dir(models, &pref)
}

/// Keyword encoding for the spotter. Packs differ: zh-en uses ARPAbet
/// phones, gigaspeech uses BPE tokens (with ▁ word-boundary markers).
/// JARVIS_KWS_KEYWORDS overrides everything.
fn kws_keywords(pack_name: &str) -> String {
    if let Ok(k) = std::env::var("JARVIS_KWS_KEYWORDS") {
        return k;
    }
    if pack_name.contains("gigaspeech") {
        // BPE tokens for "HEY JARVIS" (+ "OK JARVIS", "HI JARVIS") —
        // tokenized with the pack's own bpe.model.
        return "▁HE Y ▁JA R VI S @HEY_JARVIS\n▁O K ▁JA R VI S @OK_JARVIS\n▁HI ▁JA R VI S @HI_JARVIS\n".into();
    }
    KEYWORDS.to_string()
}

fn kws_config(kws_dir: &PathBuf) -> Result<KeywordSpotterConfig, String> {
    let pack_name = kws_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let mut cfg = KeywordSpotterConfig::default();
    cfg.model_config = OnlineModelConfig {
        transducer: OnlineTransducerModelConfig {
            encoder: Some(pick_model(kws_dir, "encoder").ok_or("kws encoder missing")?),
            decoder: Some(pick_model(kws_dir, "decoder").ok_or("kws decoder missing")?),
            joiner: Some(pick_model(kws_dir, "joiner").ok_or("kws joiner missing")?),
        },
        tokens: Some(f(kws_dir, "tokens.txt")),
        num_threads: 2,
        ..Default::default()
    };
    cfg.keywords_buf = Some(kws_keywords(&pack_name));
    cfg.keywords_threshold = std::env::var("KWS_THRESHOLD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.15);
    Ok(cfg)
}

struct Asr {
    recognizer: Arc<Mutex<OfflineRecognizer>>,
    vad: VoiceActivityDetector,
    kws: KeywordSpotter,
    /// Streaming zipformer ASR — the primary transcriber in the wake loop
    /// when present (emits partial text during speech and endpoint events
    /// on trailing silence). `None` → legacy VAD+Parakeet path.
    online: Option<OnlineRecognizer>,
}

/// Streaming ASR config for the sherpa-onnx-streaming-zipformer-en pack
/// (int8 encoder/decoder/joiner + tokens.txt, BPE modeling handled by the
/// pack — no modeling_unit needed for this model).
fn online_config(dir: &PathBuf) -> Result<OnlineRecognizerConfig, String> {
    let mut cfg = OnlineRecognizerConfig::default();
    cfg.model_config.transducer = OnlineTransducerModelConfig {
        encoder: Some(pick_model(dir, "encoder-").ok_or("stream encoder missing")?),
        decoder: Some(pick_model(dir, "decoder-").ok_or("stream decoder missing")?),
        joiner: Some(pick_model(dir, "joiner-").ok_or("stream joiner missing")?),
    };
    cfg.model_config.tokens = Some(f(dir, "tokens.txt"));
    // Larger packs (2023-06-26+) ship bpe.model and need explicit modeling.
    let bpe = dir.join("bpe.model");
    if bpe.is_file() {
        cfg.model_config.modeling_unit = Some("bpe".into());
        cfg.model_config.bpe_vocab = Some(bpe.to_string_lossy().into_owned());
    }
    cfg.model_config.num_threads = 2;
    cfg.model_config.provider = Some("cpu".into());
    cfg.decoding_method = Some("greedy_search".into());
    cfg.enable_endpoint = true;
    // Endpoint on ~0.8-0.9 s trailing silence: natural mid-command pauses
    // are 300-700 ms, so the old 0.4 s split "open youtube" / "and search
    // lo-fi" into two commands. Rule2 is the inter-utterance gap, kept at
    // the same floor so a pause inside a command doesn't start a new one.
    cfg.rule1_min_trailing_silence = 0.9;
    cfg.rule2_min_trailing_silence = 0.9;
    cfg.rule3_min_utterance_length = 20.0;
    Ok(cfg)
}

fn load(with_online: bool) -> Result<Asr, String> {
    let models = models_dir().ok_or("models dir not found")?;
    let kws_dir = kws_pack_dir(&models).ok_or("KWS model pack not found under models/")?;
    let asr_dir = find_dir(&models, "parakeet-unified")
        .or_else(|| find_dir(&models, "parakeet-tdt"))
        .ok_or("Parakeet ASR pack not found under models/")?;
    let vad_model = models.join("silero_vad.int8.onnx");
    if !vad_model.is_file() {
        return Err("silero_vad.int8.onnx missing under models/".into());
    }

    // --- VAD (Silero, 16 kHz) ---
    let mut vad_cfg = VadModelConfig::default();
    vad_cfg.silero_vad = SileroVadModelConfig {
        model: Some(vad_model.to_string_lossy().into_owned()),
        threshold: 0.5,
        min_silence_duration: 0.8,
        // Short commands ("stop", "yes", "no") are ~0.3 s; the old 0.35 s
        // floor dropped some of them before they could be transcribed.
        min_speech_duration: 0.2,
        window_size: 512,
        max_speech_duration: 20.0,
    };
    vad_cfg.sample_rate = SAMPLE_RATE;
    vad_cfg.num_threads = 1;
    let vad = VoiceActivityDetector::create(&vad_cfg, 30.0).ok_or("VAD create failed")?;

    // --- Offline ASR (Parakeet TDT int8) ---
    let mut asr_cfg = OfflineRecognizerConfig::default();
    asr_cfg.model_config.transducer = OfflineTransducerModelConfig {
        encoder: Some(f(&asr_dir, "encoder.int8.onnx")),
        decoder: Some(f(&asr_dir, "decoder.int8.onnx")),
        joiner: Some(f(&asr_dir, "joiner.int8.onnx")),
    };
    asr_cfg.model_config.tokens = Some(f(&asr_dir, "tokens.txt"));
    asr_cfg.model_config.model_type = Some("nemo_transducer".into());
    asr_cfg.model_config.num_threads = 4;
    let recognizer = Arc::new(Mutex::new(
        OfflineRecognizer::create(&asr_cfg).ok_or("ASR create failed")?,
    ));

    // --- Streaming KWS (zipformer, ARPAbet "hey jarvis") ---
    // Runs on the same 16 kHz stream as the VAD and fires ~100-300 ms after
    // the keyword ends — long before the VAD segment closes. This is the
    // primary wake gate; transcript matching is the fallback.
    let kws_cfg = kws_config(&kws_dir)?;
    eprintln!(
        "[wake] kws pack={} threshold={}",
        kws_dir.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
        kws_cfg.keywords_threshold
    );
    let kws = KeywordSpotter::create(&kws_cfg).ok_or("KWS create failed")?;

    // --- Streaming ASR (zipformer-en) — emits partial text while you speak
    // and endpoint events on trailing silence, replacing the VAD+Parakeet
    // decode on the wake critical path. Disabled by JARVIS_WAKE_ASR_ONLY=1
    // or JARVIS_WAKE_STREAMING=0, or when the pack is absent.
    let want_online = with_online
        && !std::env::var("JARVIS_WAKE_ASR_ONLY").is_ok()
        && std::env::var("JARVIS_WAKE_STREAMING")
            .map(|v| v != "0")
            .unwrap_or(true);
    let online = if want_online {
        // Prefer the accurate 2023-06-26 pack; JARVIS_STREAM_PACK=<substring>
        // overrides, and any other streaming-zipformer-en pack is the fallback.
        let pref = std::env::var("JARVIS_STREAM_PACK")
            .unwrap_or_else(|_| "streaming-zipformer-en-2023".into());
        match find_dir(&models, &pref).or_else(|| find_dir(&models, "streaming-zipformer-en")) {
            Some(d) => match online_config(&d) {
                Ok(cfg) => OnlineRecognizer::create(&cfg),
                Err(e) => {
                    eprintln!("[wake] streaming ASR config failed: {e}");
                    None
                }
            },
            None => {
                eprintln!("[wake] no streaming-zipformer-en pack — VAD+Parakeet path");
                None
            }
        }
    } else {
        None
    };
    eprintln!(
        "[wake] streaming ASR: {}",
        if online.is_some() { "on" } else { "off" }
    );

    Ok(Asr {
        recognizer,
        vad,
        kws,
        online,
    })
}

/// Transcribe a WAV file — cloud ASR when configured (JARVIS_COMMAND_ASR),
/// else local Parakeet. Diagnostic for mic quality / cloud backend testing.
pub fn transcribe_file(path: &str) -> Result<String, String> {
    let wave = sherpa_onnx::Wave::read(path).ok_or("read wav failed")?;
    let mut samples = wave.samples().to_vec();
    if wave.sample_rate() != SAMPLE_RATE {
        let rs =
            LinearResampler::create(wave.sample_rate() as i32, SAMPLE_RATE).ok_or("resampler")?;
        samples = rs.resample(&samples, true);
    }
    if let Some(t) = crate::cloud_asr::transcribe(&samples) {
        return Ok(t);
    }
    let asr = load(false)?;
    transcribe(&asr, &samples).ok_or_else(|| "no speech recognized".into())
}

/// Benchmark local Parakeet vs configured cloud ASR on a WAV file.
/// `jarvis bench-asr <file.wav> [iters]` — models load once, then each
/// decoder runs `iters` times; reports median ms.
pub fn bench_file(path: &str, iters: usize) -> Result<String, String> {
    let iters = iters.max(1);
    let wave = sherpa_onnx::Wave::read(path).ok_or("read wav failed")?;
    let mut samples = wave.samples().to_vec();
    if wave.sample_rate() != SAMPLE_RATE {
        let rs =
            LinearResampler::create(wave.sample_rate() as i32, SAMPLE_RATE).ok_or("resampler")?;
        samples = rs.resample(&samples, true);
    }
    let dur = samples.len() as f32 / SAMPLE_RATE as f32;
    let mut out = format!("audio: {dur:.2}s (src {} Hz)\n", wave.sample_rate());

    let asr = load(false)?;
    let mut lt: Vec<f32> = Vec::new();
    let mut last_local = String::new();
    for _ in 0..iters {
        let t0 = Instant::now();
        match transcribe(&asr, &samples) {
            Some(t) => {
                last_local = t;
                lt.push(t0.elapsed().as_secs_f32() * 1000.0);
            }
            None => break,
        }
    }
    lt.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = lt.get(lt.len() / 2).copied().unwrap_or(0.0);
    out += &format!(
        "local parakeet: median {med:.0}ms over {} iters -> {last_local:?}\n",
        lt.len()
    );

    match crate::cloud_asr::provider() {
        Some(p) => {
            let mut ct: Vec<f32> = Vec::new();
            let mut last_cloud = String::new();
            for _ in 0..iters {
                let t0 = Instant::now();
                if let Some(t) = crate::cloud_asr::transcribe(&samples) {
                    last_cloud = t;
                }
                ct.push(t0.elapsed().as_secs_f32() * 1000.0);
            }
            ct.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med = ct.get(ct.len() / 2).copied().unwrap_or(0.0);
            out += &format!(
                "cloud {}: median {med:.0}ms over {} iters -> {last_cloud:?}\n",
                p.label(),
                ct.len()
            );
        }
        None => out += "cloud: not configured (set GROQ_API_KEY / AZURE_SPEECH_KEY)\n",
    }
    Ok(out)
}

fn transcribe(asr: &Asr, samples: &[f32]) -> Option<String> {
    let rec = asr.recognizer.lock().unwrap_or_else(|e| e.into_inner());
    let stream = rec.create_stream();
    stream.accept_waveform(SAMPLE_RATE, samples);
    rec.decode(&stream);
    stream
        .get_result()
        .map(|r| r.text)
        .filter(|t| !t.trim().is_empty())
}

/// Off-thread Parakeet worker. The audio loop must never block on a long VAD
/// segment — while it decodes, the KWS/online streams stop seeing audio and
/// wake words are missed (the bug this replaces). Segments go in here;
/// transcripts come back in order.
fn transcribe_worker(
    recognizer: Arc<Mutex<OfflineRecognizer>>,
    seg_rx: mpsc::Receiver<(Vec<f32>, bool)>,
    resp_tx: mpsc::Sender<(String, f32)>,
) {
    let cloud = crate::cloud_asr::provider();
    while let Ok((audio, cloud_ok)) = seg_rx.recv() {
        // Cloud ASR only for command-relevant segments (listen window armed,
        // recent KWS hit, or ASR-only wake mode) — idle room noise stays on
        // free local Parakeet so it doesn't burn the Groq/Azure quota.
        // Local Parakeet is also the fallback on any cloud failure.
        let mut text = if cloud_ok {
            cloud
                .and_then(|_| crate::cloud_asr::transcribe(&audio))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if text.is_empty() {
            text = {
                let rec = recognizer.lock().unwrap_or_else(|e| e.into_inner());
                let stream = rec.create_stream();
                stream.accept_waveform(SAMPLE_RATE, &audio);
                rec.decode(&stream);
                stream
                    .get_result()
                    .map(|r| r.text.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_default()
            };
        }
        let dur = audio.len() as f32 / SAMPLE_RATE as f32;
        if resp_tx.send((text, dur)).is_err() {
            break;
        }
    }
}

fn drain_transcripts(
    resp_rx: &mut mpsc::Receiver<(String, f32)>,
    phase: &mut Phase,
    acked: &mut bool,
    last_kws_hit: &mut Instant,
    cmd_tx: &mpsc::Sender<Command>,
    asr_only: bool,
) {
    while let Ok((text, dur)) = resp_rx.try_recv() {
        if text.is_empty() {
            eprintln!("[wake] segment {dur:.2}s — no text");
        } else {
            eprintln!("[wake] heard ({dur:.2}s): {text}");
            handle_utterance(
                text,
                dur,
                "vad",
                phase,
                acked,
                last_kws_hit,
                &cmd_tx,
                asr_only,
            );
        }
    }
}

/// Start the mic capture thread. Returns (sample_rate, receiver).
pub(crate) fn start_mic() -> Result<(u32, mpsc::Receiver<Vec<f32>>), String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    // JARVIS_MIC=<substring> picks an input device by name; default is the
    // system default input.
    let wanted = std::env::var("JARVIS_MIC")
        .ok()
        .or_else(|| std::env::var("JARVIS_MIC_PREF").ok())
        .unwrap_or_else(|| "realtek".to_string());
    let device = if wanted.is_empty() {
        host.default_input_device()
            .ok_or("no default input device")?
    } else {
        let mut found = None;
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                let name = d.name().unwrap_or_default();
                if name.to_lowercase().contains(&wanted.to_lowercase()) {
                    eprintln!("[wake] mic device: {name}");
                    found = Some(d);
                    break;
                }
            }
        }
        match found {
            Some(d) => d,
            None => {
                eprintln!("[wake] no mic matching '{wanted}' — using default");
                host.default_input_device()
                    .ok_or("no default input device")?
            }
        }
    };
    let supported = device
        .default_input_config()
        .map_err(|e| format!("input config: {e}"))?;
    let rate = supported.sample_rate().0;
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let err_fn = |e| eprintln!("[wake] mic error: {e}");
    // Force mono — the Realtek array defaults to 2 channels, and feeding
    // interleaved stereo to VAD/ASR produces garbled transcriptions.
    let mut base: cpal::StreamConfig = supported.clone().into();
    base.channels = 1;
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            let config = base.clone();
            device
                .build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        let _ = tx.send(data.to_vec());
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("input stream f32: {e}"))?
        }
        cpal::SampleFormat::I16 => {
            let config = base.clone();
            let tx2 = tx.clone();
            device
                .build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let _ = tx2.send(data.iter().map(|s| *s as f32 / 32768.0).collect());
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("input stream i16: {e}"))?
        }
        other => return Err(format!("unsupported sample format: {other:?}")),
    };
    stream.play().map_err(|e| format!("stream play: {e}"))?;
    // The daemon owns the process for its lifetime — leaking keeps the
    // cpal stream alive without an extra ownership dance.
    Box::leak(Box::new(stream));
    Ok((rate, rx))
}

enum Phase {
    Idle,
    Listening { deadline: Instant },
}

/// Run the wake-word loop. Blocks forever; intended as `jarvis wake`.
///
/// Wake detection is dual-path: the streaming KeywordSpotter fires on the
/// "hey jarvis" phoneme sequence (~100-300 ms, before VAD closes the
/// segment) and arms the command window immediately; in parallel, Silero
/// VAD segments the mic stream and Parakeet transcribes each utterance —
/// a transcript containing a "jarvis"-family word is the fallback trigger
/// (ambiguous ASR mishearings require a recent KWS hit unless
/// JARVIS_WAKE_ASR_ONLY=1; JARVIS_WAKE_KWS_ONLY=1 skips Idle ASR entirely).
/// Saying "hey jarvis <command>" in one breath executes immediately;
/// "hey jarvis" alone arms a ~10 s window for the next utterance.
pub fn run(hud_port: Option<u16>) -> Result<(), String> {
    let t0 = Instant::now();
    let asr = load(true)?;
    eprintln!("[wake] models loaded in {:.1}s", t0.elapsed().as_secs_f32());
    eprintln!("[wake] {}", crate::cloud_asr::status());
    crate::context::spawn_sampler();

    // Parakeet decodes off the audio loop; the loop keeps feeding KWS/online.
    let (seg_tx, seg_rx) = mpsc::sync_channel::<(Vec<f32>, bool)>(4);
    let (resp_tx, mut resp_rx) = mpsc::channel::<(String, f32)>();
    let worker_rec = asr.recognizer.clone();
    std::thread::spawn(move || transcribe_worker(worker_rec, seg_rx, resp_tx));

    let (mic_rate, rx) = start_mic()?;
    eprintln!("[wake] mic @ {mic_rate} Hz — say \"hey jarvis\"");

    let resampler = if mic_rate != SAMPLE_RATE as u32 {
        Some(LinearResampler::create(mic_rate as i32, SAMPLE_RATE).ok_or("resampler")?)
    } else {
        None
    };

    if let Some(port) = hud_port {
        let url = format!("ws://127.0.0.1:{port}");
        if hud::attach(&url) {
            eprintln!("[wake] hud client attached to {url}");
        } else {
            eprintln!("[wake] WARN: no hud client at {url}; captions/logging still work");
        }
    }
    let mut phase = Phase::Idle;
    // Commands execute on a dedicated worker so a slow op (agent-desktop,
    // CDP, web_task agent loop) can never stall the audio loop — wake
    // words and command audio keep flowing while the previous command runs.
    // Commands queue and execute in order.
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
    std::thread::spawn(move || {
        let mut worker = CommandWorker {
            executor: std::sync::Arc::new(PcExecutor::new()),
            last_ops: Vec::new(),
            last_launch: None,
            last_launch_app: None,
        };
        for cmd in cmd_rx.iter() {
            worker.run(&cmd);
        }
    });
    let kws_stream = asr.kws.create_stream();
    let streaming = asr.online.is_some();
    // Command transcription source:
    //   hybrid (default) — streaming ASR supplies early-wake partials only;
    //     VAD+Parakeet transcribes commands (far more accurate on real mics).
    //   streaming — endpoint events carry the command text (fastest, but
    //     the zipformer models mishear real speech badly — see wake_run.log).
    //   JARVIS_WAKE_STREAM_ASR=streaming|hybrid|parakeet
    let stream_cmds = streaming
        && std::env::var("JARVIS_WAKE_STREAM_ASR")
            .map(|v| v == "streaming")
            .unwrap_or(false);
    let online_stream = asr.online.as_ref().map(|r| r.create_stream());
    let mut online_samples: usize = 0;
    // Wake modes:
    //   default (hybrid) — KWS arms the listen window fast; transcript
    //     "jarvis"-family matches still work, but ambiguous ASR
    //     mishearings ("service"/"travis"/"hijab") require a recent KWS hit.
    //   JARVIS_WAKE_KWS_ONLY=1 — Idle ignores transcripts entirely; only the
    //     KWS spotter can arm the window (max CPU savings, needs good KWS).
    //   JARVIS_WAKE_ASR_ONLY=1 — ignore KWS; old transcript-only behavior.
    let kws_only = std::env::var("JARVIS_WAKE_KWS_ONLY").is_ok();
    let asr_only = std::env::var("JARVIS_WAKE_ASR_ONLY").is_ok();
    let mut last_kws_hit = Instant::now() - Duration::from_secs(3600);
    let mut acked = false; // "Yes?" already spoken for the current window
                           // Optional: dump the first ~8 s of resampled mic audio for verification.
    let dump_path = std::env::var("JARVIS_WAKE_DUMP").ok();
    let mut dump_buf: Vec<f32> = Vec::new();
    let mut dump_done = dump_path.is_none();
    // Warm the TTS model, pre-render the "Yes?" ack, and load the intent
    // embedder — all in the background so first commands are instant.
    std::thread::spawn(crate::tts_sherpa::warm);
    crate::tts::prime_ack();
    crate::intent::warmup();

    loop {
        let chunk = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Phase::Listening { deadline } = phase {
                    if Instant::now() > deadline {
                        eprintln!("[wake] command timeout — re-arming");
                        phase = Phase::Idle;
                        acked = false;
                        hud::state("idle", "");
                    }
                }
                drain_transcripts(
                    &mut resp_rx,
                    &mut phase,
                    &mut acked,
                    &mut last_kws_hit,
                    &cmd_tx,
                    asr_only,
                );
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("mic closed".into()),
        };
        let samples = match &resampler {
            Some(r) => r.resample(&chunk, false),
            None => chunk,
        };
        if samples.is_empty() {
            continue;
        }
        if std::env::var("JARVIS_WAKE_DEBUG").is_ok() {
            let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
            eprintln!("[wake] chunk {} samples, rms {:.4}", samples.len(), rms);
        }
        if !dump_done {
            dump_buf.extend_from_slice(&samples);
            if dump_buf.len() >= SAMPLE_RATE as usize * 8 {
                if let Some(p) = &dump_path {
                    let ok = write_wav16(p, &dump_buf, SAMPLE_RATE);
                    eprintln!("[wake] dumped {} samples to {p} (ok={ok})", dump_buf.len());
                }
                dump_buf.clear();
                dump_done = true;
            }
        }

        // Streaming KWS on the same 16 kHz stream — fires while the utterance
        // is still in progress, ~100-300 ms after "jarvis" ends.
        if !asr_only {
            kws_stream.accept_waveform(SAMPLE_RATE, &samples);
            while asr.kws.is_ready(&kws_stream) {
                asr.kws.decode(&kws_stream);
            }
            if let Some(r) = asr.kws.get_result(&kws_stream) {
                if !r.keyword.is_empty() {
                    eprintln!("[wake] kws hit: {}", r.keyword);
                    last_kws_hit = Instant::now();
                    asr.kws.reset(&kws_stream);
                    match phase {
                        Phase::Idle => {
                            tts::speak_yes();
                            acked = true;
                            phase = Phase::Listening {
                                deadline: Instant::now() + Duration::from_secs(15),
                            };
                            hud::state("listening", "");
                        }
                        Phase::Listening { .. } => {
                            // Repeated wake inside the window — extend it.
                            phase = Phase::Listening {
                                deadline: Instant::now() + Duration::from_secs(15),
                            };
                        }
                    }
                }
            }
        }

        // Streaming ASR on the same 16 kHz stream: partial text lets us arm
        // the listen window the moment "jarvis" is recognized — before the
        // utterance even ends; endpoint events deliver completed utterances
        // ~0.4 s after you stop talking, with no Parakeet decode on the path.
        if let (Some(rec), Some(stream)) = (&asr.online, &online_stream) {
            stream.accept_waveform(SAMPLE_RATE, &samples);
            online_samples += samples.len();
            while rec.is_ready(stream) {
                rec.decode(stream);
                if let Some(res) = rec.get_result(stream) {
                    let ptext = res.text.trim().to_string();
                    // Live caption on the HUD while the command window is
                    // armed — mishears must be visible as they happen.
                    if !ptext.is_empty() && matches!(phase, Phase::Listening { .. }) {
                        hud::caption(&ptext, false);
                    }
                    // Early wake: a "jarvis"-family match in the partial arms
                    // the window immediately (the command, if any, still
                    // waits for the endpoint event).
                    if !ptext.is_empty()
                        && !kws_only
                        && matches!(phase, Phase::Idle)
                        && wake_split(&ptext).is_some()
                    {
                        eprintln!("[wake] streaming wake: {ptext}");
                        last_kws_hit = Instant::now();
                        if !acked {
                            tts::speak_yes();
                            acked = true;
                        }
                        phase = Phase::Listening {
                            deadline: Instant::now() + Duration::from_secs(15),
                        };
                        hud::state("listening", "");
                    }
                }
                if rec.is_endpoint(stream) {
                    let dur = online_samples as f32 / SAMPLE_RATE as f32;
                    online_samples = 0;
                    let text = rec
                        .get_result(stream)
                        .map(|r| r.text.trim().to_string())
                        .unwrap_or_default();
                    rec.reset(stream);
                    // Hybrid mode: endpoints only reset the partial stream —
                    // VAD+Parakeet owns command transcription.
                    if !stream_cmds {
                        continue;
                    }
                    if text.is_empty() {
                        continue;
                    }
                    eprintln!("[wake] endpoint: {text}");
                    // KWS-only mode: Idle endpoints need a recent KWS hit.
                    let skip = matches!(phase, Phase::Idle)
                        && kws_only
                        && !asr_only
                        && last_kws_hit.elapsed() >= Duration::from_millis(1500);
                    if skip {
                        eprintln!("[wake] endpoint skipped (kws idle)");
                    } else {
                        handle_utterance(
                            text,
                            dur,
                            "streaming",
                            &mut phase,
                            &mut acked,
                            &mut last_kws_hit,
                            &cmd_tx,
                            asr_only,
                        );
                    }
                }
            }
        }

        asr.vad.accept_waveform(&samples);
        // Drain every completed speech segment.
        while let Some(seg) = asr.vad.front() {
            let audio: Vec<f32> = seg.samples().to_vec();
            let seg_dur = audio.len() as f32 / SAMPLE_RATE as f32;
            asr.vad.pop();
            if let Ok(dir) = std::env::var("JARVIS_WAKE_SEGDIR") {
                static SEG_N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = SEG_N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = write_wav16(&format!("{dir}/seg_{n:04}.wav"), &audio, SAMPLE_RATE);
            }
            if stream_cmds {
                // VAD still segments (for SEGDIR dumps) but transcription
                // comes from the online stream's endpoint events instead.
                continue;
            }
            // In KWS-only mode, Idle segments skip the expensive ASR decode
            // entirely — the spotter is the only wake gate. Hybrid mode still
            // transcribes everything but gates ambiguous variants below.
            let in_listening = matches!(phase, Phase::Listening { .. });
            let kws_recent = last_kws_hit.elapsed() < Duration::from_millis(1500);
            let do_asr = in_listening || asr_only || (!kws_only || kws_recent);
            if !do_asr {
                eprintln!("[wake] segment {seg_dur:.2}s — skipped (kws idle)");
                continue;
            }
            // Offload the decode; never block the audio loop on Parakeet.
            // cloud_ok marks command-relevant segments (listen window armed,
            // recent KWS hit, or ASR-only wake) so cloud ASR skips idle noise.
            let cloud_ok = in_listening || kws_recent || asr_only;
            if seg_tx.try_send((audio, cloud_ok)).is_err() {
                eprintln!("[wake] transcript queue full — dropped segment");
            }
        }
        drain_transcripts(
            &mut resp_rx,
            &mut phase,
            &mut acked,
            &mut last_kws_hit,
            &cmd_tx,
            asr_only,
        );
        // Listening timeout while audio still flows.
        if let Phase::Listening { deadline } = phase {
            if Instant::now() > deadline {
                eprintln!("[wake] command timeout — re-arming");
                phase = Phase::Idle;
                // Next wake must speak "Yes?" again — acked only tracks
                // whether the current armed window already greeted.
                acked = false;
                hud::state("idle", "");
            }
        }
    }
}

/// Utterances under 0.7 s that aren't on this list are fragments/noise and
/// are discarded instead of being executed. Explicit short commands get a
/// 0.25 s floor so "stop"/"yes"/"no" survive the VAD and endpoint rules.
fn is_short_command(text: &str) -> bool {
    const SHORT: &[&str] = &[
        "stop",
        "mute",
        "unmute",
        "yes",
        "yeah",
        "yep",
        "yup",
        "sure",
        "no",
        "nope",
        "okay",
        "ok",
        "done",
        "next",
        "previous",
        "back",
        "forward",
        "up",
        "down",
        "louder",
        "quieter",
        "close",
        "open",
        "help",
        "cancel",
        "sleep",
        "wake",
        "go",
        "pause",
        "play",
        "resume",
        "decrease",
        "increase",
        "close it",
        "turn up",
        "turn down",
        "go back",
        "go forward",
        "next tab",
        "close tab",
        "open tab",
        "shut up",
        "thank you",
        "thanks",
    ];
    let t = text
        .trim()
        .to_lowercase()
        .trim_matches(|c: char| c == '?' || c == '!' || c == '.')
        .trim()
        .to_string();
    SHORT.contains(&t.as_str())
}

/// Post-command follow-up window: after a command executes, stay in
/// Listening for JARVIS_FOLLOWUP_SECS (default 8 s, 0 disables) so
/// "open youtube" → "close it" / "type ..." works without re-saying the
/// wake word. The old 30 s default let ambient speech and fragments queue
/// as commands; 8 s bounds that while still covering a real pause.
fn followup_or_idle() -> Phase {
    let secs = std::env::var("JARVIS_FOLLOWUP_SECS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(8.0);
    if secs <= 0.0 {
        Phase::Idle
    } else {
        Phase::Listening {
            deadline: Instant::now() + Duration::from_secs_f64(secs),
        }
    }
}

/// Route one completed utterance (VAD+Parakeet transcript or streaming
/// endpoint text) through the wake/command phase machine.
#[allow(clippy::too_many_arguments)]
fn handle_utterance(
    text: String,
    dur: f32,
    source: &str,
    phase: &mut Phase,
    acked: &mut bool,
    last_kws_hit: &mut Instant,
    cmd_tx: &mpsc::Sender<Command>,
    asr_only: bool,
) {
    // JARVIS's own TTS reply gets picked up by the mic — don't let it
    // become a follow-up "command". The mic hears the reply ~0.4 s after
    // playback ends (VAD trailing silence), so a 1 s grace covers it.
    // A wake-word transcript is exempt: "Yes?" plays right as the wake
    // utterance is still being transcribed, and discarding it would eat
    // the wake itself.
    if wake_split(&text).is_none() {
        if let Phase::Listening { deadline } = &*phase {
            if let Some(end) = tts::last_playback_end() {
                if end.elapsed() < Duration::from_millis(1000) {
                    eprintln!("[wake] ignored self-speech utterance");
                    cmdlog::discarded(&text, "jarvis self-speech", source, dur);
                    // The window stays open; don't extend it past its deadline.
                    let _ = deadline;
                    return;
                }
            }
        }
    }
    // Very short clips that aren't recognised commands are noise/fragments,
    // not commands. Explicit short commands ("stop", "yes") get a 0.25 s
    // floor so they are never discarded by the VAD/endpoint rules.
    if dur > 0.0 && dur < 0.7 && !is_short_command(&text) {
        eprintln!("[wake] discarded short utterance ({dur:.2}s): {text}");
        cmdlog::discarded(&text, "short utterance", source, dur);
        return;
    }
    match *phase {
        Phase::Idle => {
            if let Some((cmd, strong)) = wake_split(&text) {
                // Ambiguous ASR variants ("service"/"travis"/"hijab")
                // only count when the KWS spotter recently fired —
                // otherwise TV dialogue triggers us constantly.
                let kws_recent = last_kws_hit.elapsed() < Duration::from_secs(8);
                if !strong && !kws_recent && !asr_only {
                    eprintln!("[wake] ignored ambiguous wake variant (no kws hit)");
                    return;
                }
                if cmd.is_empty() {
                    if !*acked {
                        tts::speak_yes();
                        *acked = true;
                    }
                    *phase = Phase::Listening {
                        deadline: Instant::now() + Duration::from_secs(15),
                    };
                    hud::state("listening", "");
                } else {
                    let _ = cmd_tx.send(Command {
                        text: cmd,
                        source: source.to_string(),
                        phase: "idle",
                        dur,
                    });
                    *acked = false;
                    // Inline "hey jarvis open youtube" — keep a short
                    // follow-up window for "close it" style replies.
                    *phase = followup_or_idle();
                    hud::state("listening", "");
                }
            }
        }
        Phase::Listening { .. } => {
            // A repeated wake word just re-arms the window.
            if let Some((cmd, _)) = wake_split(&text) {
                if cmd.is_empty() {
                    if !*acked {
                        tts::speak_yes();
                        *acked = true;
                    }
                    *phase = Phase::Listening {
                        deadline: Instant::now() + Duration::from_secs(15),
                    };
                    hud::state("listening", "");
                    return;
                }
                let _ = cmd_tx.send(Command {
                    text: cmd,
                    source: source.to_string(),
                    phase: "followup",
                    dur,
                });
            } else {
                let _ = cmd_tx.send(Command {
                    text: text.clone(),
                    source: source.to_string(),
                    phase: "followup",
                    dur,
                });
            }
            // Follow-up window instead of dropping straight to Idle —
            // consecutive commands don't each need the wake word.
            *phase = followup_or_idle();
            *acked = false;
        }
    }
}

/// Split a transcript on the wake word. Returns (command, is_strong):
/// `is_strong` = matched an unambiguous "jarvis"-family word; ambiguous
/// ASR mishearings ("service", "travis", "hijab"…) return false and only
/// count when the KWS spotter recently fired.
///
/// The wake word must be a prefix. The remainder is returned verbatim —
/// no words are deleted inside the command and no punctuation is stripped
/// (URLs, decimals and quoted text survive). See `wake_text`.
fn wake_split(text: &str) -> Option<(String, bool)> {
    crate::wake_text::split_wake(text)
}

/// Debug: transcribe a WAV through the streaming recognizer and print each
/// endpoint segment — offline accuracy check for the wake-path ASR.
/// Usage: jarvis stream-test <file.wav>
pub fn stream_file(path: &str) -> Result<(), String> {
    let models = models_dir().ok_or("models dir not found")?;
    let pref = std::env::var("JARVIS_STREAM_PACK")
        .unwrap_or_else(|_| "streaming-zipformer-en-2023".into());
    let dir = find_dir(&models, &pref)
        .or_else(|| find_dir(&models, "streaming-zipformer-en"))
        .ok_or("streaming ASR pack not found")?;
    eprintln!(
        "[stream-test] pack={}",
        dir.file_name().and_then(|n| n.to_str()).unwrap_or("?")
    );
    let rec = OnlineRecognizer::create(&online_config(&dir)?).ok_or("stream ASR create failed")?;
    let stream = rec.create_stream();
    let wave = sherpa_onnx::Wave::read(path).ok_or("cannot read wav")?;
    let samples: Vec<f32> = if wave.sample_rate() == SAMPLE_RATE {
        wave.samples().to_vec()
    } else {
        let r = LinearResampler::create(wave.sample_rate(), SAMPLE_RATE).ok_or("resampler")?;
        r.resample(wave.samples(), true)
    };
    for c in samples.chunks((SAMPLE_RATE as usize) / 10) {
        stream.accept_waveform(SAMPLE_RATE, c);
        while rec.is_ready(&stream) {
            rec.decode(&stream);
            if rec.is_endpoint(&stream) {
                let text = rec
                    .get_result(&stream)
                    .map(|r| r.text.trim().to_string())
                    .unwrap_or_default();
                rec.reset(&stream);
                if !text.is_empty() {
                    println!("[endpoint] {text}");
                }
            }
        }
    }
    // Tail padding lets trailing phonemes flush, then finish the stream.
    let tail = vec![0.0f32; SAMPLE_RATE as usize]; // 1s — endpoint rules need ~0.4s trailing silence
    stream.accept_waveform(SAMPLE_RATE, &tail);
    stream.input_finished();
    while rec.is_ready(&stream) {
        rec.decode(&stream);
        if rec.is_endpoint(&stream) {
            let text = rec
                .get_result(&stream)
                .map(|r| r.text.trim().to_string())
                .unwrap_or_default();
            rec.reset(&stream);
            if !text.is_empty() {
                println!("[endpoint] {text}");
            }
        }
    }
    Ok(())
}

/// Debug: feed a WAV file through the KWS stream and report detections.
/// Usage: jarvis wake-test <file.wav>
pub fn test_file(path: &str) -> Result<(), String> {
    let models = models_dir().ok_or("models dir not found")?;
    let kws_dir = kws_pack_dir(&models).ok_or("KWS model pack not found")?;
    let cfg = kws_config(&kws_dir)?;
    eprintln!("threshold={}", cfg.keywords_threshold);
    let kws = KeywordSpotter::create(&cfg).ok_or("KWS create failed")?;
    let stream = kws.create_stream();

    let wave = sherpa_onnx::Wave::read(path).ok_or("cannot read wav")?;
    eprintln!(
        "wav: {} Hz, {} samples",
        wave.sample_rate(),
        wave.samples().len()
    );
    let samples: Vec<f32> = if wave.sample_rate() == SAMPLE_RATE {
        wave.samples().to_vec()
    } else {
        let r = LinearResampler::create(wave.sample_rate(), SAMPLE_RATE).ok_or("resampler")?;
        r.resample(wave.samples(), true)
    };
    // Feed in 100 ms chunks like live audio.
    let chunk = if std::env::var("KWS_TINY_CHUNKS").is_ok() {
        SAMPLE_RATE as usize / 100
    } else {
        (SAMPLE_RATE as usize) / 10
    };
    let mut hits = 0;
    for c in samples.chunks(chunk.max(1)) {
        stream.accept_waveform(SAMPLE_RATE, c);
        if kws.is_ready(&stream) {
            kws.decode(&stream);
        }
        if let Some(r) = kws.get_result(&stream) {
            if !r.keyword.is_empty() {
                eprintln!("HIT: {} @ {:.2}s", r.keyword, r.start_time);
                hits += 1;
                kws.reset(&stream);
            }
        }
    }
    stream.input_finished();
    while kws.is_ready(&stream) {
        kws.decode(&stream);
        if let Some(r) = kws.get_result(&stream) {
            if !r.keyword.is_empty() {
                eprintln!("HIT(final): {}", r.keyword);
                hits += 1;
            }
        }
    }
    eprintln!("done — {hits} detection(s)");
    Ok(())
}

struct Command {
    text: String,
    source: String,
    phase: &'static str,
    dur: f32,
}

struct CommandWorker {
    executor: std::sync::Arc<PcExecutor>,
    last_ops: Vec<crate::op::Op>,
    last_launch: Option<Instant>,
    last_launch_app: Option<String>,
}

impl CommandWorker {
    fn run(&mut self, cmd: &Command) {
        let text = &cmd.text;
        // Fire any due reminders before handling the new command.
        for due in crate::memory::due_reminders() {
            tts::speak_async(&format!("Reminder: {due}"));
        }
        // Truthful log + HUD: every utterance starts a record and a HUD event,
        // before any op runs, so a crash mid-command is still visible.
        cmdlog::record(cmdlog::command_start(text, &cmd.source, cmd.phase, cmd.dur));
        hud::caption(text, true);
        hud::state("executing", &text.to_lowercase());
        let plan_t0 = Instant::now();
        let (tier, planned) = crate::plan_with_tier(text);
        let plan_ms = plan_t0.elapsed().as_secs_f32() * 1000.0;
        if planned.is_empty() {
            cmdlog::record(cmdlog::command_end(text, tier, plan_ms, &[], false, None, false));
            hud::command(text, tier, &[], false, "failed");
            hud::state("error", "no command understood");
            tts::speak_async("I didn't catch a command.");
            self.last_ops.clear();
            self.last_launch = None;
            return;
        }
        let is_chat = planned.first().map(|o| o.operation()).as_deref() == Some("chat");
        let mut ops = planned.clone();
        // Follow-up typing after a fresh app launch: give the window a moment
        // to take focus before the keystrokes go out. The composed
        // "open X and type Y" path already carries its own wait.
        let is_type = matches!(
            ops.first().map(|o| o.operation()).as_deref(),
            Some("type" | "desktop_type")
        );
        let prev_launch_app = self.last_launch_app.clone();
        let fresh_launch = self
            .last_launch
            .map_or(false, |t| t.elapsed() < Duration::from_secs(300));
        if is_type {
            // Bind a follow-up type to the app launched last time, and use
            // the app-targeted executor. If that app is closed, the exec
            // fails instead of typing into whatever window is focused
            // (e.g. Hermes). An explicit app in the plan wins.
            let has_prev_launch = prev_launch_app.is_some();
            if let Some(app) = prev_launch_app {
                if let Some(op) = ops.first_mut() {
                    let has_app = op.get_str("app").map(|a| !a.is_empty()).unwrap_or(false);
                    if !has_app {
                        op.data.insert("app".into(), app.into());
                    }
                }
            }
            if has_prev_launch && fresh_launch && !ops.iter().any(|o| o.operation() == "wait") {
                ops.insert(0, crate::validate::wait_op(1.5, text));
            }
        }
        eprintln!(
            "[wake] plan ({} ops): {}",
            ops.len(),
            ops.iter()
                .map(|o| o.operation())
                .collect::<Vec<_>>()
                .join("|")
        );
        // Ops whose message is an answer worth speaking (vs. an action
        // confirmation that only needs the chime).
        const INFO_OPS: &[&str] = &[
            "chat",
            "chat_reflex",
            "agent_task",
            "get_current_time",
            "get_current_date",
            "get_current_user",
            "search_memory",
            "web_state",
            "web_extract",
            "web_read",
            "desktop_status",
            "reach_read_url",
        ];
        let mut all_ok = true;
        let mut reply: Option<String> = None;
        let mut op_values: Vec<Value> = Vec::new();
        let mut op_names: Vec<String> = Vec::new();
        let exec_t0 = Instant::now();
        for op in &ops {
            let operation = op.operation();
            let op_t0 = Instant::now();
            let (ok, msg) = self.executor.execute(op);
            let op_ms = op_t0.elapsed().as_secs_f32() * 1000.0;
            all_ok &= ok;
            op_values.push(cmdlog::op_result(operation.as_str(), ok, op_ms, &msg));
            op_names.push(operation.clone());
            if ok && INFO_OPS.contains(&operation.as_str()) {
                reply = Some(msg.chars().take(400).collect());
            }
            eprintln!(
                "[wake] {operation} ({}ms): {}",
                op_ms as u64,
                if ok {
                    "ok".to_string()
                } else {
                    format!("fail — {msg}")
                }
            );
        }
        eprintln!(
            "[wake] done tier={tier} plan={plan_ms:.0}ms exec={:.0}ms",
            exec_t0.elapsed().as_secs_f32() * 1000.0
        );
        // Record the outcome and update the HUD. Verification is a separate
        // event: the executor's ok flag is not the same as a readback.
        cmdlog::record(cmdlog::command_end(
            text,
            tier,
            plan_ms,
            &op_values,
            all_ok,
            reply.as_deref(),
            crate::reflex::is_learnable(tier) && all_ok,
        ));
        hud::command(
            text,
            tier,
            &op_names,
            all_ok,
            if all_ok { "done" } else { "failed" },
        );
        if all_ok {
            hud::state("success", &text.to_lowercase());
        } else {
            hud::state("error", &text.to_lowercase());
        }
        spawn_verification(Arc::clone(&self.executor), text.to_string(), ops.clone());
        // Learn: promote successful slow-path plans into reflexes so the
        // next occurrence replays instantly.
        if all_ok && crate::reflex::is_learnable(tier) {
            crate::reflex::record(text, &planned, tier);
        }
        // Earcon on completion; informational ops also get their answer
        // spoken (previously the daemon never spoke results at all).
        tts::chime(all_ok);
        if let Some(r) = reply {
            tts::speak_async(&r);
        } else if is_chat {
            tts::speak_async("I'm still learning that one.");
        }
        let last_launch_op = ops.iter().rev().find(|o| o.operation() == "launch_app");
        if let Some(op) = last_launch_op {
            self.last_launch = Some(Instant::now());
            if let Some(app) = op.get_str("app") {
                self.last_launch_app = Some(app);
            }
        }
        self.last_ops = ops;
    }
}

fn spawn_verification(
    executor: std::sync::Arc<PcExecutor>,
    transcript: String,
    ops: Vec<crate::op::Op>,
) {
    std::thread::spawn(move || {
        for op in ops
            .iter()
            .filter(|o| o.operation() == "launch_app" || o.operation() == "type" || o.operation() == "desktop_type")
        {
            let app = op.get_str("app").unwrap_or_default();
            if app.is_empty() {
                continue;
            }
            let (ok, detail) = if op.operation() == "launch_app" {
                (
                    wait_for(|| executor.verify_launch(&app), 3000),
                    format!("window for {app} present after launch"),
                )
            } else {
                let text = op.get_str("text").unwrap_or_default();
                (
                    wait_for(|| executor.verify_typed(&app, &text), 2000),
                    format!("field text in {app} contains {text:?}"),
                )
            };
            let event = cmdlog::verification(&transcript, op.operation().as_str(), ok, &detail);
            cmdlog::record(event.clone());
            crate::hud::verification_event(&transcript, op.operation().as_str(), ok, &detail);
            eprintln!("[wake] verify {} {app}: {ok} — {detail}", op.operation());
        }
    });
}

/// Poll a predicate until true or the timeout elapses. Readbacks are slow
/// (a separate agent-desktop process), so this runs off the audio/worker path.
fn wait_for<F: Fn() -> bool>(f: F, timeout_ms: u64) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
fn write_wav16(path: &str, samples: &[f32], rate: i32) -> bool {
    use std::io::Write;
    let data_len = (samples.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&(rate as u32).to_le_bytes());
    w.extend_from_slice(&(rate as u32 * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(&w))
        .is_ok()
}

#[cfg(test)]
mod followup_tests {
    use super::*;
    use serde_json::Value;
    use std::process::Command;

    fn ad_bin() -> String {
        std::env::var("AGENT_DESKTOP_BIN").unwrap_or_else(|_| {
                r"C:/Users/cw_63/AppData/Roaming/npm/node_modules/agent-desktop/bin/agent-desktop-win32-x64.exe".into()
            })
    }

    fn notepad_values() -> Vec<String> {
        let Ok(out) = Command::new(ad_bin())
            .args(["snapshot", "--app", "notepad", "--interactive-only"])
            .output()
        else {
            return Vec::new();
        };
        let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) else {
            return Vec::new();
        };
        fn walk(n: &Value, out: &mut Vec<String>) {
            if n.get("role").and_then(|r| r.as_str()) == Some("textfield") {
                if let Some(v) = n.get("value").and_then(|v| v.as_str()) {
                    out.push(v.to_string());
                }
            }
            if let Some(arr) = n.as_array() {
                for x in arr {
                    walk(x, out);
                }
            }
            if let Some(obj) = n.as_object() {
                for val in obj.values() {
                    walk(val, out);
                }
            }
        }
        let mut vals = Vec::new();
        walk(&v, &mut vals);
        vals
    }

    #[test]
    #[ignore = "requires Notepad and agent-desktop"]
    fn follow_up_type_targets_last_launch() {
        let _ = Command::new("taskkill")
            .args(["/IM", "notepad.exe", "/F"])
            .output();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let mut worker = CommandWorker {
            executor: std::sync::Arc::new(PcExecutor::new()),
            last_ops: Vec::new(),
            last_launch: None,
            last_launch_app: None,
        };
        worker.run(&super::Command {
            text: "open notepad".into(),
            source: "test".into(),
            phase: "idle",
            dur: 1.0,
        });
        worker.run(&super::Command {
            text: "type hello from worker".into(),
            source: "test".into(),
            phase: "followup",
            dur: 1.0,
        });
        std::thread::sleep(std::time::Duration::from_secs(1));
        let vals = notepad_values();
        eprintln!("notepad values: {vals:?}");
        assert!(
            vals.iter().any(|v| v.contains("hello from worker")),
            "follow-up type did not land in Notepad: {vals:?}"
        );
    }
}
