//! Cloud ASR for command decode — Groq Whisper and Azure Speech REST.
//!
//! The wake loop's VAD segments are short utterances; local Parakeet decode
//! is the bottleneck on CPU. When `JARVIS_COMMAND_ASR` selects a cloud
//! provider, the transcribe worker POSTs each segment instead and falls back
//! to local ASR on any failure.
//!
//! Env:
//!   JARVIS_COMMAND_ASR = local | groq | azure | auto   (default: auto)
//!   GROQ_API_KEY                          — console.groq.com, free tier
//!   AZURE_SPEECH_KEY                      — Azure AI Speech resource key
//!   AZURE_SPEECH_REGION                   — e.g. westus2 (default westus2)
//!
//! auto = first configured provider, groq before azure.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Groq,
    Azure,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Groq => "groq",
            Provider::Azure => "azure",
        }
    }
}

/// Selected cloud provider, or None to keep local-only ASR.
pub fn provider() -> Option<Provider> {
    let mode = std::env::var("JARVIS_COMMAND_ASR").unwrap_or_else(|_| "auto".into());
    let groq = std::env::var("GROQ_API_KEY")
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false);
    let azure = std::env::var("AZURE_SPEECH_KEY")
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false);
    match mode.to_lowercase().as_str() {
        "local" | "off" | "none" => None,
        "groq" => groq.then_some(Provider::Groq),
        "azure" => azure.then_some(Provider::Azure),
        _ => {
            if groq {
                Some(Provider::Groq)
            } else if azure {
                Some(Provider::Azure)
            } else {
                None
            }
        }
    }
}

/// 16 kHz mono f32 → 16-bit PCM WAV bytes (same layout as wake::write_wav16).
fn wav16_bytes(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.extend_from_slice(&v.to_le_bytes());
    }
    w
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build()
}

/// POST the WAV to Groq's OpenAI-compatible transcriptions endpoint.
fn groq(wav: &[u8]) -> Result<String, String> {
    let key = std::env::var("GROQ_API_KEY").map_err(|_| "GROQ_API_KEY not set")?;
    let model = std::env::var("GROQ_ASR_MODEL").unwrap_or_else(|_| "whisper-large-v3-turbo".into());
    let lang = std::env::var("GROQ_ASR_LANG").unwrap_or_else(|_| "en".into());
    let boundary = "----jarvisasr7f3a9c";
    let mut body = Vec::with_capacity(wav.len() + 512);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{lang}\r\n--{boundary}--\r\n"
        )
        .as_bytes(),
    );
    let resp = agent()
        .post("https://api.groq.com/openai/v1/audio/transcriptions")
        .set("Authorization", &format!("Bearer {key}"))
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send_bytes(&body)
        .map_err(|e| format!("groq request: {e}"))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("groq json: {e}"))?;
    v.get("text")
        .and_then(|t| t.as_str())
        .map(|s| s.trim().to_string())
        .ok_or_else(|| "groq: no text in response".into())
}

/// POST the WAV to Azure's classic short-audio recognition REST endpoint
/// (works on the F0 free tier; max ~60 s of 16 kHz mono PCM per request).
fn azure(wav: &[u8]) -> Result<String, String> {
    let key = std::env::var("AZURE_SPEECH_KEY").map_err(|_| "AZURE_SPEECH_KEY not set")?;
    let region = std::env::var("AZURE_SPEECH_REGION").unwrap_or_else(|_| "westus2".into());
    let lang = std::env::var("AZURE_SPEECH_LANG").unwrap_or_else(|_| "en-US".into());
    let url = format!(
        "https://{region}.stt.speech.microsoft.com/speech/recognition/conversation/cognitiveservices/v1?language={lang}&format=detailed"
    );
    let resp = agent()
        .post(&url)
        .set("Ocp-Apim-Subscription-Key", &key)
        .set(
            "Content-Type",
            "audio/wav; codecs=audio/pcm; samplerate=16000",
        )
        .set("Accept", "application/json")
        .send_bytes(wav)
        .map_err(|e| format!("azure request: {e}"))?;
    let v: serde_json::Value = resp.into_json().map_err(|e| format!("azure json: {e}"))?;
    // {"RecognitionStatus":"Success","Display":"...","NBest":[{"Display":"..."}]}
    let status = v
        .get("RecognitionStatus")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    if status != "Success" {
        return Err(format!("azure: RecognitionStatus={status}"));
    }
    v.pointer("/NBest/0/Display")
        .or_else(|| v.get("Display"))
        .and_then(|t| t.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "azure: empty transcript".into())
}

/// Transcribe 16 kHz mono f32 samples via the configured cloud provider.
/// Returns None when no provider is configured or the call fails — callers
/// should fall back to local ASR.
pub fn transcribe(samples: &[f32]) -> Option<String> {
    let p = provider()?;
    if samples.is_empty() {
        return None;
    }
    let wav = wav16_bytes(samples, 16_000);
    let r = match p {
        Provider::Groq => groq(&wav),
        Provider::Azure => azure(&wav),
    };
    match r {
        // Whisper hallucinates fluent non-English text on noise/music —
        // JARVIS is English-only, so a transcript with no Latin letters is
        // treated as a failed decode and falls back to local ASR.
        Ok(t) if !t.is_empty() && t.chars().any(|c| c.is_ascii_alphabetic()) => {
            eprintln!("[asr] {} cloud: {t}", p.label());
            Some(t)
        }
        Ok(t) if !t.is_empty() => {
            eprintln!("[asr] {} cloud: rejected non-English hallucination: {t}", p.label());
            None
        }
        Ok(_) => {
            eprintln!("[asr] {} cloud: empty transcript", p.label());
            None
        }
        Err(e) => {
            eprintln!("[asr] {} cloud failed: {e}", p.label());
            None
        }
    }
}

/// One-line status for `jarvis wake` startup / doctor output.
pub fn status() -> String {
    match provider() {
        Some(p) => format!("cloud ASR: {}", p.label()),
        None => "cloud ASR: off (local only)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_valid() {
        let wav = wav16_bytes(&[0.0, 0.5, -0.5, 1.0], 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[22..24], &1u16.to_le_bytes()); // mono
        assert_eq!(&wav[24..28], &16_000u32.to_le_bytes());
        assert_eq!(wav.len(), 44 + 8);
    }
}
