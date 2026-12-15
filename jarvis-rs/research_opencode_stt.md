# Cloud / Near-Free STT APIs — Javis Research

**Purpose:** Evaluate free-tier and cheap cloud speech-to-text (STT) APIs as an alternative/addition to Javis's local stack, and produce a decision for (a) the short voice-command path and (b) long-form meeting/media transcription.

**Scope:** Research only. No code changes. Sources cited inline as URLs.

**Current local baseline (for comparison):**
- `sherpa-onnx` streaming zipformer-en-20M (wake/command path) + Parakeet TDT 0.6B int8 (command decode) + Silero VAD + KWS zipformer wake word.
- Runs CPU-only on Intel UHD, no GPU.
- Command utterances are short (1–5 s); requirement is true streaming partials **or** batch latency under ~500 ms.
- Also needs offline transcription of meetings/media files.

---

## TL;DR Verdict

**These are the two strongest moves on a free/near-free budget:**

- **Short voice-command path:** Keep the local wake word, but **do not replace the command decoder with a cloud streamer for the always-on path** — a network hop adds jitter and a hard dependency on connectivity for something already solved locally. **Best cloud fallback for short push-to-talk**: **Groq `whisper-large-v3-turbo`** (batch, ~$0.04/hr, very fast) for a push-to-talk (PTT) hotkey that uploads a finished 1–5 s clip. If you truly want streaming partials, **smallest.ai Pulse** (64 ms model latency) or **ElevenLabs Scribe v2 Realtime** (~150 ms) are the latency leaders. → [Groq](https://console.groq.com/docs/speech-to-text), [smallest.ai](https://smallest.ai/speech-to-text), [ElevenLabs](https://elevenlabs.io/pricing/api)

- **Long-form meeting/media transcription:** **Cohere Transcribe 2** via OpenRouter (~$0.09/hr, Apache-2.0) or **Speechmatics Melia** ($0.16/hr) give the best accuracy-per-dollar. **ElevenLabs Scribe v2** ($0.22/hr, >98% accuracy, word timestamps) and **AssemblyAI pre-recorded** (~$0.30/hr, strong diarization) are the quality-first picks. For a strictly **zero-cost** trial: **Azure F0** (5 audio hrs/mo, realtime only) or **Google V1** (60 min/mo). → [Cohere](https://cohere.com/blog/transcribe-2), [Speechmatics](https://www.speechmatics.com/pricing), [ElevenLabs](https://elevenlabs.io/pricing/api), [AssemblyAI](https://www.assemblyai.com/pricing), [Azure](https://azure.microsoft.com/en-us/pricing/details/speech), [Google](https://cloud.google.com/speech-to-text/pricing)

**Two hard constraints baked into recommendations:**
1. **OpenAI is deprecating** `whisper-1`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, and `gpt-4o-transcribe-diarize` — shutdown **Feb 26, 2027**. Any OpenAI path must target **`gpt-transcribe`** or **`gpt-live-transcribe`**. → [changelog](https://developers.openai.com/api/docs/changelog), [pricing](https://developers.openai.com/api/docs/pricing)
2. **Cerebras has no STT models** (LLM inference only) and is excluded. → [docs](https://inference-docs.cerebras.ai/integrations/livekit)

---

## Comparison Table

| Provider / Model | Free tier | Streaming | Short-command latency | Word-level timestamps | WER reputation | API key |
|---|---|---|---|---|---|---|
| **Groq** `whisper-large-v3-turbo` | 25 MB/file cap on free tier (rate-limited); no monthly hours figure | ❌ Batch only | Fast (RT factor ~216); batch only, so latency ≈ upload + inference for a short clip | ❌ (segment-level; Whisper gives segments, not per-word) | ~12% WER (Large-v3 ~10.3%) | Yes — free at console |
| **Deepgram** Flux / Nova-3 | **$200 free credit**, no card | ✅ WebSocket streaming (Flux/Nova) | Low (optimized real-time); billed per minute | ✅ | Strong (Nova family) | Yes |
| **OpenAI** `gpt-transcribe` / `gpt-live-transcribe` | No standalone free hours; **ChatGPT Pro/Business: up to $500/mo API credits** | ✅ (`gpt-live-transcribe`, `gpt-realtime-whisper`) | Realtime ~low; batch fast | ✅ (`gpt-transcribe`) | Strong | Yes |
| **Google Cloud STT** V1 | **0–60 min/mo free**, per billing account (V1 only; V2 has no free row) | ✅ (V1 streaming) | Low | ✅ | Solid | Yes (GCP billing) |
| **Azure AI Speech** | **F0: 5 audio hrs/mo** real-time (batch NOT supported) | ✅ Real-time; ❌ batch on F0 | Low | ✅ | Solid | Yes |
| **AssemblyAI** | **$50 free credits**, no card | ✅ Streaming (billed per **session** duration incl. idle) | Low (STT-3.7-Realtime) | ✅ | Strong | Yes |
| **ElevenLabs Scribe v2 / Realtime** | No free hours listed (paid per hr) | ✅ Scribe v2 Realtime (~150 ms) | ~150 ms realtime | ✅ Precise word-level | >98% accuracy claim | Yes |
| **Gladia** (Solaria-3) | **50 € free credits** on signup | ✅ Async + real-time | Low | ✅ | Strong (100+ langs) | Yes |
| **Speechmatics** Melia | **$100 free credits** | ✅ Real-time + pre-recorded | Low | ✅ | Highest-accuracy tier available (Enhanced) | Yes |
| **Cohere Transcribe 2 / Nano** | Free rate-limited trial key (vault.cohere.com); Apache-2.0 self-host | ❌ (ASR API, batch transcriptions) | Batch; fast | ✅ | Competitive (Nano cheaper, 2 = quality) | Yes |
| **Sarvam** STT | **₹100 free credits**, never expire | ✅ REST + realtime WS + batch | Low (realtime WS) | ✅ | Strong for Indic languages | Yes |
| **smallest.ai** Pulse / Pulse Pro | No explicit free hours surfaced (PAYG) | ✅ Pulse: live streaming + recorded | **64 ms** model latency | ✅ | Pulse Pro highest (EN-only) | Yes |
| **Cerebras** | — | — | — | — | **No STT** (excluded) | LLM only |

> Cells without a hard public figure are marked "no explicit figure" rather than guessed.

---

## Per-Provider Detail

### Groq — Whisper Large-v3 / Turbo
- `whisper-large-v3`: **$0.111/hr**, RT factor ~189, WER **10.3%**. `whisper-large-v3-turbo`: **$0.04/hr**, RT factor ~216, WER **~12%**.
- **Batch only** — no true streaming. Max file size **25 MB** (free tier) / 100 MB (dev tier).
- Best use: **push-to-talk** where a finished short clip is uploaded; extreme cheapness.
- Source: https://console.groq.com/docs/speech-to-text

### Deepgram — Flux / Nova-3
- **$200 free credit**, no credit card required.
- Streaming: **Flux STT English $0.0077/min**, Flux Multilingual **$0.0078/min**, **Nova-3 Monolingual $0.0077/min**.
- 60+ languages, diarization, keyterm prompting.
- Source: https://deepgram.com/pricing

### OpenAI — gpt-transcribe / gpt-live-transcribe (post-deprecation targets)
- Prices: `gpt-transcribe` **$0.0045/min**, `gpt-live-transcribe` **$0.017/min**, `gpt-realtime-whisper` **$0.017/min**, `gpt-realtime-translate` **$0.034/min**. (Old `gpt-4o-transcribe` $0.006/min, mini ~$0.003/min are **deprecated**.)
- **Deprecation:** `whisper-1`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `gpt-4o-transcribe-diarize` shut down **Feb 26, 2027**. Assistants API shut down **Aug 26, 2026**.
- **Free credits:** ChatGPT Pro/Business subscribers can claim up to **$500/month** API credits (since Oct 28).
- Sources: https://developers.openai.com/api/docs/pricing · https://developers.openai.com/api/docs/changelog · https://developers.openai.com/api/docs/guides/chatgpt-api-credits

### Google Cloud STT
- **Free tier is V1-only: 0–60 min/month**, **per billing account** (shared across projects — not per project). **V2 has no free row**; V2 standard (incl. Chirp) is **$0.016/min** from minute 1.
- Each channel/audio track is billed separately (multichannel = bill risk).
- Source: https://cloud.google.com/speech-to-text/pricing

### Azure AI Speech
- **F0 free tier: 5 audio hrs/month** real-time STT (Standard + Custom share the 5 hrs; **batch NOT supported on F0**). Speech Translation 5 hrs/mo; Neural TTS 0.5M chars/mo.
- PAYG realtime transcription **$1/hr**. Custom endpoint hosting: 1 free model/month.
- Source: https://azure.microsoft.com/en-us/pricing/details/speech

### AssemblyAI
- **$50 free credits, no credit card.** Credits work on Pre-recorded STT, Real-time STT, Speech Understanding, Streaming TTS — **not** LLM Gateway.
- **Streaming bills per WebSocket session duration (idle time counts)**. `STT-3.7-Realtime $0.30/hr`, `-Realtime-Agent $0.45/hr` (voice agents), Dictation API $0.62/hr (LLM cleanup built in), Sync API $0.30/hr, pre-recorded billed per audio hour (pro-rated to the second; failed transcripts not charged).
- Sources: https://www.assemblyai.com/pricing · https://www.assemblyai.com/docs/billing-and-pricing

### ElevenLabs — Scribe v2 / Scribe v2 Realtime
- **Scribe v2:** $0.22/hr, >98% accuracy, keyterm prompting, 90+ languages, audio tagging.
- **Scribe v2 Realtime:** **$0.39/hr**, **~150 ms latency**, precise word-level timestamps.
- Scribe v2 Medical: $0.22/hr, HIPAA-eligible, fewer clinical errors.
- Source: https://elevenlabs.io/pricing/api

### Gladia — Solaria-3 / Solaria-1
- **50 € free credits** on signup (no subscription). PAYG from **0.16 €/hr** async (~0.15 €/hr at 500 hrs/mo).
- 25 concurrent requests; 100+ languages, diarization, custom vocab, enhanced punctuation; GDPR/HIPAA/SOC 2 Type 2. Model training on by default (opt-out available).
- Source: https://www.gladia.io/pricing

### Speechmatics — Melia / Enhanced / Linden
- **$100 free credits**.
- Pre-recorded: **Melia 1 (multilingual, 55+ langs, mid-sentence switching) $0.16/hr**, Enhanced $0.50/hr (highest accuracy), Oak 1 medical $0.20/hr, Standard $0.30/hr.
- **Linden 1 (real-time only, built-in turn detection)** $0.20/hr. 33% off with model-training opt-in.
- Source: https://www.speechmatics.com/pricing

### Cohere Transcribe 2 / Transcribe 2 Nano
- **Apache 2.0 open weights** (self-hostable) + hosted API.
- On OpenRouter: Transcribe 2 **$0.000025/sec ≈ $0.09/hr**; Nano **$0.00000833/sec ≈ $0.03/hr**.
- **Free rate-limited trial API key** via https://vault.cohere.com/; free HF Space for testing.
- Endpoint: `https://api.cohere.com/v2/audio/transcriptions`; word-level timestamps, language detection, verbatim/clean modes.
- Source: https://cohere.com/blog/transcribe-2

### Sarvam STT (Indic-focused)
- **₹100 free credits** per verified user, never expire, universal across APIs.
- REST/realtime/batch STT **₹0.49/min** PAYG (cheaper on higher plans). Diarization batch ₹0.59/min. Realtime WS: `GET /speech-to-text-realtime/ws` (+ legacy `/speech-to-text/ws`).
- Source: https://docs.sarvam.ai/api/getting-started/pricing

### smallest.ai — Pulse / Pulse Pro
- **Pulse:** live streaming + recorded, **64 ms model latency**, 38+ languages, speaker labels. **~$0.005/min**.
- **Pulse Pro:** pre-recorded only, highest accuracy, English only, ~$0.004/min.
- PAYG, no commitment. **No explicit free-credit figure surfaced** — treat as paid.
- Sources: https://smallest.ai/speech-to-text · https://docs.smallest.ai/waves/v-4-0-0/model-cards/speech-to-text/pulse

### Cerebras — EXCLUDED
- Explicitly "does not currently offer speech-to-text (STT) models" — LLM inference only. Free API key at https://cloud.cerebras.ai/ applies to the LLM side only.
- Source: https://inference-docs.cerebras.ai/integrations/livekit

### OpenRouter (STT aggregator)
- Unified STT via `POST /api/v1/audio/transcriptions` (base64 audio → JSON with text + usage). Routes to Whisper, GPT-4o Transcribe, Deepgram, ElevenLabs, Cohere, etc.
- Model discovery: `GET https://openrouter.ai/api/v1/audio/transcriptions/models`. **No confirmed free STT tier found** — do not assume free here.
- Source: https://openrouter.ai/docs/guides/overview/multimodal/stt

---

## Recommendations / Decision Matrix

| Goal | Pick | Why | Cost signal |
|---|---|---|---|
| **Always-on wake + command (local)** | **Keep local** (sherpa-onnx + Parakeet + KWS) | No network dependency, no per-request cost, private. Cloud can't beat a solved local path for reliability. | $0 |
| **Short PTT cloud fallback** | **Groq `whisper-large-v3-turbo`** | Cheapest + fastest batch for 1–5 s clips | $0.04/hr |
| **Short streaming (if partials needed)** | **smallest.ai Pulse** or **ElevenLabs Scribe v2 Realtime** | 64 ms / ~150 ms — the latency leaders | Pulse ~$0.005/min; Scribe RT $0.39/hr |
| **Long-form, quality-first** | **ElevenLabs Scribe v2** / **AssemblyAI pre-recorded** | >98% accuracy / strong diarization + timestamps | $0.22–0.30/hr |
| **Long-form, cost-first** | **Cohere Transcribe 2** / **Speechmatics Melia** | Best accuracy-per-dollar | ~$0.09/hr / $0.16/hr |
| **Zero-cost trial** | **Azure F0** (5 hrs/mo realtime) / **Google V1** (60 min/mo) | Genuinely free, but capped and (Azure) batch-less | $0 |

**Bottom line:** Hybrid. Keep local for the always-on wake/command loop. Add **Groq turbo** as a PTT fallback and **Cohere Transcribe 2** (or Speechmatics Melia) for meeting/media files. Reach for **smallest.ai Pulse** / **Scribe v2 Realtime** only if true sub-200 ms cloud streaming becomes a product requirement.

---

## Open Questions / Unconfirmed

- **OpenRouter free STT:** no confirmed free endpoint/tier — verify before relying on "free via OpenRouter".
- **OpenAI free tier:** steady-state OpenAI has no free STT hours; the $500/mo credit is a ChatGPT Pro/Business perk, not a general free tier.
- **smallest.ai free credits:** pricing page did not surface a free-hours/credit figure — assume paid until confirmed.
- **Groq monthly free hours:** only a 25 MB/file free-tier cap is published; no monthly hours figure.
- **WER numbers are vendor/benchmark-reported**, not Javis-audio-measured — validate on our own command set before switching.
- **Google free tier is per billing account, not per project** — easy to exhaust across projects; confirm on a fresh account.

---

## Sources

- Groq STT — https://console.groq.com/docs/speech-to-text
- Deepgram pricing — https://deepgram.com/pricing
- OpenAI pricing — https://developers.openai.com/api/docs/pricing
- OpenAI changelog (deprecations) — https://developers.openai.com/api/docs/changelog
- OpenAI ChatGPT API credits — https://developers.openai.com/api/docs/guides/chatgpt-api-credits
- Google Cloud STT pricing — https://cloud.google.com/speech-to-text/pricing
- Azure AI Speech pricing — https://azure.microsoft.com/en-us/pricing/details/speech
- AssemblyAI pricing — https://www.assemblyai.com/pricing
- AssemblyAI billing docs — https://www.assemblyai.com/docs/billing-and-pricing
- ElevenLabs API pricing — https://elevenlabs.io/pricing/api
- Gladia pricing — https://www.gladia.io/pricing
- Speechmatics pricing — https://www.speechmatics.com/pricing
- Cohere Transcribe 2 — https://cohere.com/blog/transcribe-2
- Cohere trial key — https://vault.cohere.com/
- Sarvam pricing — https://docs.sarvam.ai/api/getting-started/pricing
- smallest.ai STT — https://smallest.ai/speech-to-text
- smallest.ai Pulse model card — https://docs.smallest.ai/waves/v-4-0-0/model-cards/speech-to-text/pulse
- Cerebras (no STT) — https://inference-docs.cerebras.ai/integrations/livekit
- OpenRouter STT — https://openrouter.ai/docs/guides/overview/multimodal/stt
