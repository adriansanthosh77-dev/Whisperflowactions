# Cloud speech-to-text: free tiers, latency, and fit for a local-first Windows voice assistant

**Scope:** JARVIS ("Javis") on Windows, no GPU. Local stack = sherpa-onnx `zipformer-en-20M` streaming (wake/command partials) + Parakeet TDT 0.6B int8 (command decode) + Silero VAD + KWS wake word. Use cases: short commands 1–5 s (target <~500 ms or true streaming), plus offline transcription of meetings/media files.

**Research date:** 2026-12-14. All prices/limits verified against vendor pages on that date unless noted. Free-tier terms change frequently — the console/account page is authoritative, not this file.

**Legend:** `vendor` = the provider's own claim. `bench` = independent third-party benchmark. Numbers from different benchmarks are **not** comparable to each other.

---

## 1. Bottom line

1. **No provider offers a genuinely unlimited free streaming tier.** Every one is either a one-time credit pool (Deepgram $200, AssemblyAI $50, Speechmatics $100, Gladia €50, ElevenLabs 4.5 h batch / 2.5 h live, Cohere 1,000 req/month) or a tiny recurring allowance (Groq 8 h audio/day + 2,000 req/day; Google 60 min/month on the **old V1 API**; Azure 5 h/month real-time only).
2. **Groq is the only recurring free allowance with real headroom** (2,000 requests/day, 28,800 audio-seconds/day, no card) — but it is **batch-only**, has a **10-second minimum billed per request**, and its WER is mid-tier (~12% on Groq's own table, ~6.9% on a voice-agent-specific bench). Good for push-to-talk file/clip transcription; **not** good for low-latency partials or for commands with numbers/names.
3. **Best command pick:** Deepgram Flux (per-audio billing, built-in turn detection, ~121 ms to final) as the default, with AssemblyAI STT-3.7-Realtime-Agent (~95 ms, 1.4% WER) as the accuracy-first alternative. **Best long-form pick:** MAI-Transcribe-2 at $0.10/hr (promo through 2026-12-31) if the promo still holds, otherwise AssemblyAI STT-3.7 at $0.21/hr; Groq `whisper-large-v3` at $0.111/hr is the cheap bulk option when you accept no diarization and ~10% WER.

---

## 2. Free limits, protocol, and billing model

| Provider / model | Free allowance (verified) | Streaming? (protocol) | What is billed | Signup / key |
|---|---|---|---|---|
| **Groq** `whisper-large-v3`, `whisper-large-v3-turbo` | Free plan: 20 RPM, 2,000 RPD, **7,200 audio-sec/hr**, **28,800 audio-sec/day (8 h)** — per model, per org, no card. 25 MB max file (100 MB dev). | **No.** Batch only (`POST /openai/v1/audio/transcriptions`). Not a streaming API. | Audio seconds, **10 s minimum billed per request**. Free tier = rate-limited (429), not billed. | console.groq.com, API key, no card |
| **Deepgram** Nova-3, Flux | **$200 credit**, no card, no expiry per pricing page (some guides say promo credits expire — verify in console). ≈43,000 min Nova-3 batch; ≈41,700 min streaming. No recurring free tier. | **Yes** — `wss://api.deepgram.com/v1/listen`, binary audio frames, interim + `is_final` results, `Error`/close codes. Flux adds `EndOfTurn`/`EagerEndOfTurn`/`TurnResumed`. | Per **second of processed audio**, no rounding, no silence charge. | console.deepgram.com, API key, no card |
| **AssemblyAI** STT-3.7, STT-3.7-Realtime(-Agent) | **$50 credit**, no card. Free tier: **5 new streams/min**. (Older FAQ claims 185 h pre-recorded / 333 h streaming — inconsistent with $50 at $0.21/$0.30 per hr; treat as legacy, don't plan on it.) | **Yes** — `wss://streaming.assemblyai.com/v3/ws` (v2 is dead). Partial + final results, session termination message. | **WebSocket session duration**, not audio sent — idle time bills. Auto-closes after 3 h and bills the full 3 h. | assemblyai.com dashboard, API key, no card |
| **OpenAI** `gpt-live-transcribe` (streaming), `gpt-transcribe` (batch) | **No free tier.** (`whisper-1`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `gpt-realtime-whisper` are all **deprecated, shutting down 2027-02-26**.) | **Yes** — Realtime transcription sessions over WebSocket (`/v1/realtime/transcription_sessions`, `intent=transcription`), or file upload for batch. | Audio duration. Streaming $0.017/min ($1.02/hr); batch `gpt-transcribe` ≈$0.0045/min (~$0.27/hr, third-party estimate). | platform.openai.com, API key, no free allowance |
| **Google Cloud STT** (V2 standard incl. Chirp 3) | **60 min/month free on V1 standard only** (with data logging $0; without logging $0.024/min after 60). **V2/Chirp bills from minute one** at $0.016/min. No free minutes on V2. Cloud Billing account required (card). | **Yes** — `StreamingRecognize` (gRPC/REST V2). Partials + finals; utterance-level timestamps only. | Per second, 1 s increments; each channel billed separately. | GCP project + billing + service account/API key |
| **Azure AI Speech** (F0 free tier) | **5 audio hours/month real-time transcription**, shared Standard+Custom. **Batch/fast transcription not supported on F0.** 0.5M chars TTS. 1 concurrent real-time request (not adjustable). | **Yes** — real-time via Speech SDK / WebSocket / short-audio REST. Fast Transcription is a synchronous file API (S0). | Per second, 1 s increments. | Azure subscription + Speech resource (F0 free), key |
| **Gladia** Solaria-1 / Solaria-3 | **€50 credits / 1 year**, no card. Free plan: 5 async + 5 real-time concurrent — but billed from the credits, no perpetual minutes. ≈142 h real-time Solaria-3, ≈294 h async. | **Yes** — WebSocket; partials <103 ms, finals 273 ms median; end-of-turn; 4 latency profiles. | Per hour of audio (€0.35/hr RT Solaria-3, €0.17/hr async). Prepaid wallet. | gladia.io dashboard, API key; card for self-serve after credits |
| **Speechmatics** Melia 1 / Enhanced / Linden 1 | **$100 credit**, no card. Free: **2 concurrent real-time** streams. | **Yes** — WebSocket; partials + segment-level finals, turn detection on Linden 1, VAD. Streams 24 h+. | Per second/hour of audio; credits (1 credit = $1). | speechmatics.com, API key, no card |
| **ElevenLabs** Scribe v3 / Scribe v3 Live | Free plan includes **4 h 30 min batch / 2 h 30 min live per month** (plan-included hours, not credits). API then $0.20/$0.22 per hour. | **Yes** — WebSocket (`scribe_v3_live`); partials + committed finals; turn prediction; diarization. | Audio duration, silence included; per second, no minimum. | elevenlabs.io, API key; card for paid plans |
| **Cohere** Transcribe 2.0 / 2.0-nano | Free **trial key**: 20 RPM, 1,000 requests/month, 25 MB/file, rate-limited, **not for commercial use**. | **No.** Batch HTTP only (`POST /v2/audio/transcriptions`). No streaming, no diarization, no keyword prompting. | No vendor-published per-hour API rate. OpenRouter resell: $0.000025/s (~$0.09/hr) for 2.0, ~$0.03/hr nano. Model Vault: $6.25/GPU-hr ($4.25 promo). | cohere.com dashboard, trial key |
| **Soniox** `stt-rt-v6` | **No free credits** (stopped Oct 2025). Pay-as-you-go only. | **Yes** — WebSocket; 10 concurrent streams default, 300-min session cap (cannot be raised). | Per hour ($0.12 RT / $0.10 async) plus small token charges. | soniox.com, API key |
| **Together** Whisper Large v3 (Streaming) / Parakeet TDT 0.6B v3 | **No free tier** (needs $15 prepaid; earlier signup credit retired). | **Yes** for the streaming variant (WebSocket, VAD + turn detection, 500 ms silence threshold). Batch for the rest. | Per audio minute: streaming $0.0035, batch $0.0015. | together.ai, API key + credits |
| **Cerebras** | **No free tier** ($5 one-time, 30 days, card required). **No STT models** on shared inference (chat only) → not an option for this task. | n/a | n/a | cerebras.ai |
| **OpenRouter** (aggregator) | Fish Audio `transcribe-2-pro:free` — free, rate-limited, batch only (released 2026-12-01). No free streaming STT that is generally usable. | No (Fish Audio free model is batch). | Free within rate limits; otherwise provider rate with no markup, `usage.cost` returned. | openrouter.ai, API key |

---

## 3. Latency, timestamps, and accuracy for short clips

All figures below are for a ~3–5 s utterance unless stated. "Time to final" = end-of-speech → final transcript, from the benchmark's own start convention.

| Provider / model | Time to final (independent bench) | WER evidence | Timestamps | Notes / risks |
|---|---|---|---|---|
| **AssemblyAI STT-3.7-Realtime-Agent** | **95 ms** p95 (Coval, 2026-12-03); 100 ms (Artificial Analysis) | **1.4%** (Coval, best of 31 streaming models); 4.53% on 12,460 real voice-agent calls (vendor) | Word-level; speaker labels +$0.12/hr RT | Best accuracy + latency combo. Session-billed → close socket per turn or idle minutes cost you. 32 langs, code-switching, 100 keyterms. |
| **ElevenLabs Scribe v3 Live** | **82 ms** (Coval); 81 ms (AA) | 2.8% (Coval); 2.9% (AA); Scribe v3 batch 1.95% AA-WER v2.2 (tied lowest) | Word-level, speaker labels | Fastest of the ten ranked. 90+ langs, turn prediction, commit control. EU data residency + zero retention only on Enterprise. |
| **Deepgram Flux** | **121 ms** (Coval); Nova-3 119 ms (Coval); 70 ms p50 (AA, Nova-3) | 6.6% Flux / 5.4% Nova-3 (Coval) | Word-level + intervals; diarization add-on | Flux has neural turn detection (`EndOfTurn` + eager event) — best fit for an agent loop. Per-audio billing is the big practical advantage. ~100 langs, 10-switch in-call. |
| **Soniox `stt-rt-v6`** | 127 ms (Coval); v5 50 ms (AA) | 3.3% (Coval); 4.5% v5 (AA) | Word-level, speaker labels, lang ID included | Cheapest streaming at $0.002/min. No free credits. v5 removal 2026-12-15 routes to v6. |
| **Speechmatics Linden 1** | 214 ms (Coval); 1.05% semantic WER (Pipecat, 1,000 turns) | 3.5% (Coval); 1.05% semantic (Pipecat) | Segment-level in RT; word-level in batch | Strong on phone/8 kHz audio per vendor testing. One language per stream (bilingual packs exist). 55+ langs. |
| **Google Gemini 3.5 Transcribe Live** | 338 ms (Coval); 395 ms (AA) | 3.1% (Coval); 4.0% (AA) | Segment/utterance in streaming | 85+ langs, code-switching, voice detection. Chirp 3 itself (batch/V1) has no published latency. |
| **OpenAI `gpt-live-transcribe`** | 812 ms (AA); 697 ms for `gpt-realtime-whisper` (Coval) | 3.9% (AA); 4.6% (Coval) | Item/word timestamps in transcription sessions | **Slowest of the group.** No built-in turn detection — your code must say when the turn ends (VAD). Cheapest per minute among "premium" options at $0.017/min, but the latency is wrong for <500 ms. |
| **Groq `whisper-large-v3-turbo`** (batch) | ~194 ms p50 / 273 ms p95 server-side on MISTT; but **631 ms on a 5 s file** (JigsawStack) and **909 ms p50 end-to-end** (PolarGrid, 765 ms of it upload) | 6.88% (MISTT, English voice-agent clips); 12% (Groq's own table); 14.47% (OpenTranscription) | Word + segment (`verbose_json`) | **Not streaming**, so "latency" includes waiting for your endpoint/silence rule. 10 s minimum billing. 216× realtime speed factor, $0.04/hr paid. Fine for push-to-talk, bad for continuous listening. |
| **Mistral Voxtral Realtime 3** | 755 ms (AA) | 3.6% (AA) | Segment-level, turn detection optional | Apache-2.0 open weights (self-host option); not on the free-tier shortlist. |

Vendor claims worth knowing but not independently verified: Gladia 273 ms median / <103 ms partials; Speechmatics "<1 s finals, 90%+ accuracy, 25% fewer errors than Microsoft"; Deepgram/AssemblyAI/Soniox publish their own latency numbers that differ from the benchmarks above.

**Timestamps:** all the streaming picks above return word-level or segment-level timestamps. Cohere and older Google V1 paths give word timestamps only in batch/sync, and **Google's streaming path does not support word-level timestamps** (utterance-level only) — relevant if your UI shows a highlighted transcript.

---

## 4. Free-tier math for this specific workload

Assume 200 short commands/day, ~3 s speech + ~1 s tail = 4 s of audio each → 800 s/day → ~24,000 s/month ≈ **400 audio-min/month**, plus occasional file transcription.

| Provider | Cost at 400 min/month (list price) | Free allowance | Does the free tier cover it? |
|---|---|---|---|
| Groq (turbo, 10 s min billing) | $0 | 2,000 req/day, 8 h audio/day | Yes, **if** you keep requests under 2,000/day. At 10 s min billing, 200 commands/day = 2,000 s billed/day = 0.55 h — well inside 8 h. RPD binds before the audio cap. |
| Deepgram Flux | 400 × $0.0065 ≈ **$2.60** | $200 credit (≈41,700 streaming min) | Yes, for months. |
| AssemblyAI Realtime | 400 min × $0.30/hr ≈ **$2.00** (if you close per turn; idle socket time is billed) | $50 | Yes. |
| ElevenLabs Live | 400 min × $0.22/hr ≈ **$1.47** | 2.5 h/month free | Partly; overage needs a paid plan. |
| Speechmatics Linden 1 | 400 min × $0.30/hr ≈ **$2.00** | $100 | Yes, easily. |
| Gladia Solaria-3 RT | 400 min × €0.35/hr ≈ **€2.33** | €50 | Yes. |
| Azure F0 | $0 | 5 h/month real-time | 400 min < 300 min? **No** — 400 min exceeds 5 h by ~100 min; batch/fast is not on F0 at all, so file transcription needs S0. |
| Google V1 | $0 | 60 min/month | No — 400 min is ~6.7× the allowance; and V2/Chirp has no free minutes. |
| OpenAI gpt-live-transcribe | 400 × $0.017 ≈ **$6.80** | none | Yes, paid only. |
| Soniox | 400 × $0.12/hr ≈ **$0.80** | none | Yes, paid only. |

Two billing traps that matter more than the headline rate:

- **Groq's 10-second minimum** means a 1 s command bills as 10 s (10×). Fine within the free daily quota; costly if you push to paid for high-frequency push-to-talk.
- **AssemblyAI/Gladia session billing** means leaving a WebSocket open while the user thinks silently bills you. Close with a terminate message per utterance. Deepgram/OpenAI/Soniox bill audio only, so an idle socket is free.

---

## 5. The local baseline (for comparison)

This is architectural expectation, not measurements from your box — measure it with your existing harness before committing.

| | Local stack (today) | Cloud streaming pick |
|---|---|---|
| Latency to first partial | ~100–300 ms after audio frames (model-dependent, no network) | 80–340 ms to final, plus RTT (~20–80 ms to nearest region) and socket setup if not already open |
| Latency to final command | Dominated by Parakeet 0.6B int8 CPU decode (order of 0.5–2 s for 5 s audio on a no-GPU box; RTF-dependent) | 80–220 ms to final, but you still need your own endpoint/silence rule or the model's turn detection |
| Cost | $0 marginal; costs electricity + CPU contention with the wake loop | $0.80–$6.80/month for the workload above; credits cover the first months |
| Accuracy | Parakeet 0.6B is strong on clean English; zipformer-20M partials are weaker and can hallucinate on silence/noise. Degrades with accent, distance, keyboard noise | Vendors report lower WER on noisy/far-field/accented audio in their own evals; Deepgram/AssemblyAI trail on clean-speech WER vs Scribe/AssemblyAI-agent |
| Privacy / data | Audio never leaves the machine | Audio (and possibly text) leaves the machine; check retention/ZDR terms. ElevenLabs EU/ZDR is Enterprise-only; AssemblyAI and Deepgram have EU endpoints at the same price |
| Offline / resilience | Works with no network | Fails when the network fails; needs a local fallback and audio buffering |
| Rate limits / quotas | None | Free tiers have hard daily caps; a loop that retries on 429 can burn quota fast (back off) |
| Operational cost | Model downloads once, then trivial | API key handling, proxy/relay, reconnect logic, billing alerts |

**The realistic architecture is hybrid, not either/or:** keep the local wake word + VAD + streaming partials (they're already low-latency and private), use cloud only for the **final decode of a confirmed utterance** (or for files), with local as fallback. That limits cloud cost to the utterances that matter and keeps the wake path offline.

---

## 6. Verdict

### (a) Voice commands (1–5 s, <~500 ms)

1. **Deepgram Flux** — default. ~121 ms to final, neural turn detection so you don't have to guess end-of-speech, **bills only processed audio seconds** (so an idle always-listening socket costs nothing), $200 free credit (≈41,700 streaming minutes). $0.0065/min. Trade-off: Coval WER 6.6%, so numbers/names need a local lexicon or a confirmation prompt.
2. **AssemblyAI STT-3.7-Realtime-Agent** — accuracy-first. ~95 ms, 1.4% WER (best of 31 streaming models on Coval), 100 keyterms, 32 langs. $0.45/hr for the Agent variant / $0.30/hr for plain Realtime, **billed per open second** — you must close per utterance. $50 free credit, 5 new streams/min (irrelevant for one user).

Use Groq `whisper-large-v3-turbo` instead if you want **zero recurring cost and push-to-talk UX**: 194–273 ms server-side, but 600–1,000 ms end-to-end from a Windows client (upload-dominated), 12% WER, 10 s min billing, and no partials. It's a fallback/accuracy-net, not a live streaming engine.

Do **not** pick OpenAI `gpt-live-transcribe` for the <500 ms target — ~700–812 ms to final is 2–4× the budget, and it costs 3–10× per minute.

### (b) Long-form transcription (meetings, media files)

1. **MAI-Transcribe-2** via Azure Fast Transcription — **$0.10/hour** promotional through **2026-12-31**, 60 languages, diarization, word-level timestamps, keyword biasing, sync and faster than realtime (~1 hour of audio in ~10 seconds per the model card). Cheapest frontier-ish option by a wide margin. **Caveat: the price is explicitly a limited-time promo** — do not architect around it without re-checking before it lapses; S0 quotas are 600 RPM / 100 audio-hours per day per resource.
2. **AssemblyAI STT-3.7** at $0.21/hr (Universal-2 $0.15/hr if you need 99 languages) — durable pricing, word timestamps, diarization only +$0.02/hr, 32 languages native, strong on short clips per their evals. $50 free credit. This is the safe default if MAI's promo expires.

Cheapest bulk option: **Groq `whisper-large-v3`** at $0.111/hr (turbo $0.04/hr), 8 h/day free, word+segment timestamps — but no diarization, ~10–12% WER, and the 10 s minimum billing. Acceptable for searchable meeting notes/media indexing; not acceptable where a misheard name or number is expensive.

Azure's 5 h/month free tier is **real-time only** (batch/fast not on F0), so it is not a long-form free tier in practice; it's useful if you already have an Azure subscription and want MAI-Transcribe on S0 at $0.10/hr during the promo.

---

## 7. Implementation gotchas

- **API key exposure.** Never ship a provider key in the desktop app. Put a tiny local relay (or the assistant's existing backend) in front, or use provider ephemeral tokens (Deepgram temporary keys, OpenAI client secrets, ElevenLabs single-use tokens) if the browser/desktop must connect directly.
- **Audio format.** Streaming wants 16 kHz (or 8 kHz for phone) mono PCM. Resample once at the capture boundary; don't re-encode per frame.
- **Endpointing.** If you already have Silero VAD, you can send a `Finalize`/`EndOfTurn` on your own silence rule and skip the model's turn detection — cheaper and faster, but you'll cut people off mid-dictation. Turn detection helps for natural speech, hurts for long single utterances with pauses.
- **Reconnect + buffering.** Streaming sockets drop. Buffer PCM locally and resume; never treat a closed socket as end-of-utternance.
- **Free-tier exhaustion.** Alert at ~70% of the daily/monthly allowance, and cap retries (429/413). Groq's 2,000 RPD and AssemblyAI's 5 streams/min are the two that will bite a demo loop.
- **Deprecations.** OpenAI's Whisper/4o-transcribe family shuts down **2027-02-26**; Soniox `stt-rt-v5` removal **2026-12-15** (routes to v6); Groq retires old models on their deprecation page. Pin model IDs and keep a fallback.
- **Billing units differ** (audio seconds vs session seconds vs request count). A single "price per minute" comparison across providers is misleading — use the section-4 math for your actual call pattern.

---

## 8. Sources (checked 2026-12-14)

- Groq rate limits / free plan: https://console.groq.com/docs/rate-limits · Whisper models & 10 s minimum, 25 MB: https://console.groq.com/docs/speech-to-text · deprecations: https://console.groq.com/docs/deprecations
- Deepgram pricing ($200 credit, per-second, concurrency): https://deepgram.com/pricing · streaming endpoint & models: https://developers.deepgram.com/docs/model
- AssemblyAI pricing ($50 credits, session billing, concurrency, rate card): https://www.assemblyai.com/llms/pricing.md and https://www.assemblyai.com/pricing · streaming rate limits: https://www.assemblyai.com/docs/streaming/rate-limits
- OpenAI deprecations (2027-02-26 shutdown) & transcription workflow: https://developers.openai.com/api/docs/deprecations · https://developers.openai.com/api/docs/guides/transcription · gpt-live-transcribe model page: https://developers.openai.com/api/docs/models/gpt-live-transcribe
- Google Cloud STT pricing (60 min V1, V2 from $0.016/min): https://cloud.google.com/speech-to-text/pricing · Chirp 3 model/limits: https://docs.cloud.google.com/speech-to-text/docs/models/chirp-3
- Azure quotas (F0 5 h, 1 concurrency, batch not on F0): https://learn.microsoft.com/en-us/azure/ai-services/speech-service/speech-services-quotas-and-limits · MAI-Transcribe-2: https://learn.microsoft.com/en-us/azure/ai-services/speech-service/mai-transcribe · model card ($0.10/hr promo): https://microsoft.ai/pdf/MAI-Transcribe-2-Model-Card.pdf
- Gladia pricing (€50, Solaria rates, concurrency): https://www.gladia.io/pricing · real-time latency claims: https://www.gladia.io/product/speech-to-text-api/real-time
- Speechmatics plans ($100 credit, 2 concurrent) & pricing (Melia/Linden/Enhanced): https://docs.speechmatics.com/administration/plans · https://www.speechmatics.com/pricing
- ElevenLabs API pricing (free plan hours, $0.20/$0.22): https://elevenlabs.io/pricing/api
- Cohere Transcribe models/limits (batch only, no diarization, trial key): https://docs.cohere.com/docs/transcribe · pricing routes: https://apidog.com/blog/cohere-transcribe-2-pricing/
- Soniox pricing ($0.12/hr, no free credit): https://soniox.com/pricing · v5→v6 deprecation: https://www.dograh.com/hub/blogs/soniox-speech-to-text-voice-agents
- Together pricing (Parakeet/Nemotron/Whisper per minute, no free tier): https://www.together.ai/pricing · Whisper streaming model page: https://www.together.ai/models/whisper-large-v3-streaming
- Cerebras (no free tier, no STT): https://inference-docs.cerebras.ai/support/rate-limits
- OpenRouter STT endpoint & free Fish Audio model: https://openrouter.ai/docs/guides/overview/multimodal/stt · https://openrouter.ai/fish-audio/transcribe-2-pro:free
- Independent benchmarks: Coval/Artificial Analysis table as compiled by Micdrop (2026-12-03): https://micdrop.dev/blog/top-speech-to-text-apis-voice-agents · Groq turbo MISTT (6.88% WER, 194/273 ms): https://research.getbluejay.ai/benchmarks/mistt/models/groq-whisper-large-v3-turbo-batch · 5 s file latency: https://jigsawstack.com/blog/jigsawstack-vs-groq-vs-assemblyai-vs-openai-speech-to-text-benchmark-comparison · PolarGrid streaming/sync benches: https://polargrid.mintlify.site/models/whisper-large-v3-turbo
