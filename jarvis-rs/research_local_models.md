# Local specialist models for JARVIS — i5-8250U, CPU-only research report

Date: 2026-12-15
Scope: research only. No Rust source files were modified. All recommendations are for the
`jarvis-rs` workspace (crates `jarvis-core`, `jarvis`, `jarvis-mcp`).

Hardware assumed by the task: Intel Core i5-8250U (4 cores / 8 threads, Kaby Lake-R,
AVX2, no AVX-512), 16 GB RAM total (~10–12 GB realistically available), Windows 11,
CPU-only inference. Intel UHD 620 is not a useful inference accelerator for LLM/VLM work.

How to read the numbers: entries marked **published** come from the cited model card,
paper, vendor benchmark, or release note. Entries marked **community** are third-party
measurements on similar hardware. Entries marked **estimate** are my planning numbers
derived from those anchors; they are not measurements on this exact machine. The i5-8250U
is a 15 W 4C/8T part, so absolute tok/s are much lower than the 12-core/16-core and
mobile-SoC numbers in the sources. Validate any candidate with a 20–30 prompt A/B before
committing a model to the planner.

---

## 0. TL;DR / recommended stack

- **Planner:** `LFM2.5-1.2B-Instruct` QAD Q4_0 (or Q4_K_M if QAD is unavailable) is the
  best first replacement for `llama3.2:1b`: 1.17B params, strong instruction-following /
  tool-use numbers for its size, fast hybrid architecture, ~0.8–1.2 GB Q4 weights. Keep
  `Qwen3-1.7B` as the Apache-2.0 fallback. Use LFM2.5-2.6B only for offline/complex
  planning. Do **not** put Qwen3-4B, Phi-4-mini, Gemma-3-4B, SmolLM3-3B, or MiniCPM4-8B
  on the interactive planner path; they are 4–12 tok/s-class on this CPU.
- **JSON:** use schema-constrained decoding (llama.cpp GBNF/JSON schema, mistral.rs
  `generate_structured`, or Ollama schema/grammar) with a 1.7B+ planner. Constrained
  decoding gets schema validity to ~100% even for 0.6B, but it does **not** fix semantic
  gaps; 0.6B remains the weakest, and multi-call/semantic incompleteness persists. For a
  1.2B planner, use a two-stage "generate loosely, validate/repair, constrain late"
  pattern and log wrong-valid-schema outputs.
- **Vision:** use the accessibility tree first. For pixels-only questions, Moondream2
  (1.86B, Apache-2.0, ~1–3 s/image on CPU in community reports) or SmolVLM-500M
  (Apache-2.0, sub-2 GB class) is the practical on-demand default. Qwen2.5-VL-3B is
  stronger for OCR/complex UI but ~5 GB peak and likely 10–30 s/image on this CPU;
  MiniCPM-V 4.5 (8B) is for document OCR/batch, not interactive.
- **ASR:** keep the existing sherpa-onnx Parakeet TDT 0.6B int8 as the primary command
  decoder. It is strong (1.95% LibriSpeech clean / 4.6% test-other for v3) and already
  integrated. Moonshine Medium 245M (MIT, English-only, 2.17% LibriSpeech clean, ~269 ms
  on Linux x86) is a good low-latency/streaming A/B candidate, not an automatic
  replacement. Whisper.cpp small/medium is for offline file/meeting transcription, not
  live commands.
- **Embeddings:** keep `all-MiniLM-L6-v2` for the 103-intent matcher. The current code
  already notes that BGE-small produced spurious matches on the 701-phrase corpus; do not
  swap embeddings blind. If you need a retrieval upgrade, `EmbeddingGemma-300M` Q4 via
  fastembed is the best fastembed-native quality/size option (768-d, English MTEB 69.67);
  `Qwen3-Embedding-0.6B` is stronger (1024-d, 70.70) but fastembed support is
  candle-backend-only, not ONNX. Re-index and A/B; vector dimensions are not interchangeable.
- **Intent/router:** keep the rules + fastembed hybrid. The no-LLM tier already passes
  701/704 corpus rows. Add a learned <100M classifier only if semantic coverage fails;
  a linear head on MiniLM embeddings is the simplest first step.
- **RAM budget:** typical planner + MiniLM + Parakeet + Moondream2 is roughly 6–9 GB
  resident, with 10–12 GB peak if a 3B VLM is loaded. With Qwen2.5-VL-3B, budget
  11–14 GB; with MiniCPM-V 4.5, 14–16 GB is risky. Run one heavy model at a time, unload
  between roles, and preload only the embedder.

---

## 1. Hardware, throughput anchors, and what "fast" means here

The i5-8250U is the constraint, not the model card. Useful anchors from the research:

| Anchor | Result | Source type |
|---|---|---|
| Qwen2.5-3B Q4_K_M, CPU only on i5-8250U / UHD 620, 8 GB | ~2.32 tok/s generation; a ~7-minute response on a 428 s run | community benchmark |
| Qwen2.5-1.5B Q4_K_M on i5-8250U, single-channel DDR4-2400 | ~24.2 tok/s, ~1.45 GB working set | community benchmark |
| Phi-4-mini Q4_K_M (3.8B) on i5-8250U | ~4–6 tok/s (Ollama), ~5–7 tok/s (llama.cpp) | community aggregate |
| SmolLM2-1.7B Q4_K_M on i5-8250U | ~10–14 tok/s (Ollama), ~12–16 tok/s (llama.cpp) | community aggregate |
| LFM2-1.2B Q4_0 on AMD Ryzen AI 9 HX 370 (12C/16T) | ~99.7 tok/s decode / 2,784 tok/s prefill (1K ctx) | LFM2 technical report |
| Qwen3-1.7B Q4_0 on Ryzen AI 9 HX 370 | ~60.8 tok/s decode / 2,019 tok/s prefill (1K ctx) | LFM2 technical report |
| Qwen3-4B Q4_0 on Ryzen AI 9 HX 370 | ~31.0 tok/s decode / 861 tok/s prefill (1K ctx) | LFM2 technical report |
| SmolLM3-3B Q4_0 on Ryzen AI 9 HX 370 | ~42.4 tok/s decode / 1,248 tok/s prefill (1K ctx) | LFM2 technical report |
| Parakeet TDT 0.6B v3 INT8 ONNX on 4-core EPYC | ~16–20x realtime; ~1.5 GB peak RSS | third-party CPU profile |
| Parakeet TDT 0.6B v3 on Ryzen 7 4750U via transcribe.cpp | ~7–9x realtime for 11 s audio | third-party CPU profile |
| Moonshine Medium 245M on Ryzen 7 4750U via transcribe.cpp | 11 s audio in 817 ms (~13.5x realtime) | third-party CPU profile |
| Moonshine Medium on Linux x86 (phrase latency) | ~269 ms end-of-speech-to-transcript | Moonshine docs |

The practical consequence: on this CPU, a 1–1.7B model in the 15–30 tok/s class can
produce 100–200 tokens in roughly 5–15 seconds including prefill; a 3B model in the
8–12 tok/s class needs 10–25 seconds for the same output. The task's "<2–3 s per planner
call" is achievable only for a fast path (regex/embedding, no LLM), a very short prompt
(<500 tokens), a short output (<80–100 tokens), a warm model, and a 0.5–1.2B model. For
the LLM fallback path, plan for 3–10 s p50 and higher p95, and make the LLM call
asynchronous/optional where the UX allows.

Current architecture note: `crates/jarvis-core/src/plan.rs` has a regex fast plan
(~1 ms, ~120 ops), `intent.rs` is a fastembed cosine matcher over 103 intents / ~800
exemplars with a default threshold of 0.58, and `llm.rs` calls Ollama `llama3.2:1b`
only on low confidence with `temperature: 0`, `num_predict: 512`, `num_ctx: 4096`,
`num_thread: 4`, and `format: "json"`. That cascade is the right shape. The work is to
replace the weak Tier-2 model and harden the JSON contract, not to send every utterance
to an LLM.

---

## 2. Role 1 — Planner / intent LLM

### 2.1 Candidate table (planner)

Sizes are approximate Q4_K_M/Q4_0 weights; add KV cache and runtime overhead for RAM.
"Expected tok/s" is a planning range on the i5-8250U, not a measurement on this machine.

| Model | Params | Q4 size / RAM | Expected decode on i5-8250U | License | Runtime | JSON reliability | Verdict |
|---|---:|---:|---:|---|---|---|---|
| **LFM2.5-1.2B-Instruct** (QAD Q4_0) | 1.17B | ~0.8–1.0 GB | ~20–30 tok/s (est.) | LFM Open License v1.0 (commercial free under $10M annual revenue; otherwise license) | llama.cpp GGUF / Ollama / mistral.rs | Good with schema + 1.7B-class prompting; 1.2B is strong on IFEval/IFBench/Multi-IF/BFCL; still needs schema | **Primary planner pick** |
| LFM2.5-2.6B | 2.69B | ~1.7–2.0 GB | ~10–15 tok/s (est.) | LFM Open License v1.0 | same | Strong agentic/tool-use; 128K ctx; not for coding/knowledge-heavy | **Offline/complex planner** |
| Qwen3-1.7B | 1.74B | ~1.1–1.2 GB | ~12–18 tok/s (est.) | Apache-2.0 | llama.cpp / Ollama / mistral.rs | Good; 0.6B is weaker, 1.7B is the practical floor for multi-step JSON | **Solid fallback / best-licensed general pick** |
| Qwen3-0.6B | 0.596B | ~0.4–0.5 GB | ~25–40 tok/s (est.) | Apache-2.0 | same | Weakest semantically; schema validity can be forced, but content/multi-call gaps remain | **Router/short classification only; not multi-step planner** |
| LFM2-1.2B (older) | 1.17B | ~0.8 GB | ~20–30 tok/s (est.) | LFM Open License v1.0 | llama.cpp / Ollama | Good; superseded by LFM2.5 | **Only if LFM2.5 weights unavailable** |
| LFM2-2.6B (older) | 2.57B | ~1.8 GB | ~10–15 tok/s (est.) | LFM Open License v1.0 | same | Good; superseded by LFM2.5 | **Legacy option** |
| Gemma 3 1B | ~1.0B | 806 MB (Ollama Q4_K_M) | ~18–25 tok/s (est.) | Gemma Terms of Use | Ollama / llama.cpp | Decent instruction following; weaker than LFM2.5/Qwen3 on IF/tool use | **Fallback; good size/speed** |
| Gemma 3 4B | 3.88B | ~2.5 GB text; 3.4 GB with 851 MB vision projector | ~5–8 tok/s (est.) | Gemma Terms of Use | Ollama / llama.cpp (multimodal) | Better quality, but too slow for interactive planner | **Not for interactive planner; vision use** |
| Phi-4-mini-instruct | 3.8B | ~2.5 GB | ~4–6 tok/s (published community range) | MIT | llama.cpp / Ollama | Strong reasoning/instruction following for size; 3.8B is too slow for <3 s | **Offline/complex only** |
| MiniCPM4-0.5B | 0.5B | ~0.4 GB | ~30–45 tok/s (est.) | Apache-2.0 | llama.cpp / Ollama | Small-model semantics limited; useful for short classification | **Tiny classifier/short prompts; not a general planner** |
| MiniCPM4-8B | 8.2B | ~5.6 GB | ~2–4 tok/s (est.) | Apache-2.0 | llama.cpp / Ollama | Strong for size, but far too slow interactively | **Offline/batch only; not interactive** |
| SmolLM3-3B | 3.08B | ~2.0 GB | ~8–12 tok/s (est.) | Apache-2.0 | llama.cpp / Ollama | Strong reasoning for 3B; dual thinking/non-thinking | **Quality-over-speed option; 5–15 s per call** |
| EXAONE-4.0-1.2B | 1.28B | ~0.8 GB | ~15–25 tok/s (est.) | EXAONE AI Model License 1.2-NC (non-commercial; research/education) | llama.cpp (GGUF) / Ollama? verify | Good for size; NC license is the blocker | **Personal/research only; not commercial** |
| Llama 3.2 1B (current baseline) | 1.24B | ~1.2 GB | ~10–16 tok/s (community) | Llama 3.2 Community License | Ollama | Weak; often collapses to chat or drops multi-step | **Replace** |

Notes:

- **LFM2.5-1.2B-Instruct** is the most compelling planner candidate in the 2026 lineup:
  1.17B params, 28T pretraining tokens, 32K context, hybrid short-convolution/attention
  architecture, 239 tok/s on an AMD CPU and 82 tok/s on mobile NPU per the model card
  (vendor claims), and IFEval 86.23 / IFBench 47.33 / Multi-IF 60.98 / BFCLv3 49.12 —
  far ahead of Llama 3.2 1B (52.37 / 15.93 / 30.16 / 21.44) and close to Qwen3-1.7B
  (73.68 / 21.33 / 56.48 / 46.30) on the Liquid-published table. The Aug 2026 QAD Q4_0
  checkpoints recover ~97% of BF16 average quality and beat standard Q4_0/Q4_K_M on
  their benchmark. Knowledge cutoff is mid-2024; it is not recommended for
  knowledge-heavy or coding tasks. License: LFM Open License v1.0, Apache-2.0-derived,
  with a $10M annual-revenue condition for commercial use; above that, a separate
  commercial license is required. This is the main licensing caveat.
- **Qwen3-1.7B** is the safer open-license fallback: Apache-2.0, 1.74B, 32K context,
  strong instruction following, and the broadest llama.cpp/Ollama/mistral.rs support.
  It is ~1.1–1.2 GB Q4. Qwen3 has thinking mode; for planner JSON, disable thinking
  (or use the non-thinking template) and use low temperature, because thinking burns
  output tokens and latency. Qwen3's own best-practices warn against greedy decoding in
  thinking mode; in non-thinking mode, temperature 0 is reasonable for schema-constrained
  planning.
- **Qwen3-0.6B** is fast but the semantic floor is real. In the constrained-decoding
  study, Qwen-0.6B's best content accuracy was 0.943 vs 1.000 for Qwen-4B and 1.000 for
  Phi-4-mini; on a multi-call task it emitted only one of two required calls under every
  decoder. Use it for routing/short classification, not for composing 2–3-op agent plans.
- **Gemma 3 1B/4B** are 1B/3.88B with Gemma Terms of Use (not Apache). The 4B is
  multimodal (text+image, 128K context) and is a better vision candidate than planner.
  The 1B is 806 MB Q4_K_M in Ollama and fast, but its IF/tool numbers are below
  LFM2.5-1.2B and Qwen3-1.7B on Liquid's table.
- **Phi-4-mini** is MIT, 3.8B, 128K context, strong reasoning/function calling, and a
  good "quality over speed" model. It is ~2.5 GB Q4 and ~4–6 tok/s on this CPU; a
  100–200 token plan takes ~20–40 s. Use it offline or for one-off complex analysis,
  not the interactive fallback.
- **MiniCPM4** comes in 0.5B and 8B (Apache-2.0). The 8B is excellent for its size but
  ~5.6 GB Q4 and only a few tok/s on this CPU; the 0.5B is fast but semantically
  limited. Neither is the planner pick.
- **SmolLM3-3B** is Apache-2.0, 3.08B, 64K trained / 128K with YaRN, 6 languages, and
  strong reasoning for the size. It is a fully open alternative if you want a 3B and can
  tolerate 5–15 s per call. It is not a latency win.
- **EXAONE-4.0-1.2B** is a well-sized 1.28B hybrid with non-reasoning/reasoning modes,
  but its license is explicitly non-commercial (research/education only; commercial use
  requires a separate LG agreement). For a personal assistant it may be fine; for any
  shipped product it is a blocker. The task's "EXAONE tiny" maps most closely to this
  1.2B model; EXAONE 3.5 2.4B is the other small option.
- **Llama 3.2 1B** is the current fallback and is genuinely weak for multi-step JSON:
  it often collapses to chat or returns only the first op. Replacing it is the highest
 -value change in this research.

### 2.2 "Worse than it looks": small models and JSON

The 2026 literature is clear that format validity and semantic correctness are different
problems:

- A constrained-decoding study reports schema validity rising to 100% for Llama-1B,
  Llama-3B, Qwen-0.6B, Qwen-4B, and Phi-4-mini under both Outlines and XGrammar, versus
  78.6–92.9% native. But content accuracy remains scale-dependent: Qwen-0.6B improves
  from 0.871 native to 0.943 best (XGrammar), while Qwen-4B and Phi-4-mini reach ~1.000.
  On a task requiring two function calls, Qwen-0.6B emitted only one under every decoder
  (0.200 function-call score), producing schema-valid but semantically incomplete output.
  This is the "hollow rescue" problem: the parser sees valid JSON; the executor sees a
  plan with missing steps.
- Another study, "The Constraint Tax," finds that hard answer-only schema decoding raises
  schema validity from 61.5% to 100% but lowers answer accuracy from 19.7% to 11.0% and
  raises wrong-valid-schema outputs from 49.5% to 88.9% on small models. In a calendar
  tool-call analogue, prompt-only JSON achieved 91.5% executable accuracy while a hard
  tool-call schema reached only 48.0%. The recommended pattern is "reason free, constrain
  late": let the model produce a natural/reasoning draft, then validate/repair/constrain
  the final payload.
- Constrained-decoding overhead is not zero: XGrammar compiles a schema in ~4–8 ms and
  costs ~1.6–3.7% throughput; Outlines compiles in 2.0–4.9 s per model (peaking at
  19.5 s) and costs 9–13% generation throughput. Grammar structure matters: recursive
  grammars can induce looping/repetition; JSON Schema grammars are mostly tree-structured
  and safer.
- Practical recipe for JARVIS:
  1. Keep a strict JSON Schema for the planner step array (intent, app, target, data,
     wait, safety level). Use llama.cpp GBNF/JSON schema or mistral.rs
     `generate_structured`; Ollama's `format` can be a schema/grammar, but the current
     code only uses `"format": "json"`, which enforces parseable JSON, not schema.
  2. Disable Qwen3 thinking for the planner; use temperature 0 (or 0.1 for LFM2.5's
     recommended generation settings) and a hard `num_predict` cap (current 512 is fine;
     lower to 256–384 if the schema is tight).
  3. Generate a draft with a looser schema or natural text, validate with Rust
     (`serde_json` + a schema validator), and on failure retry once with the validator
     error appended. If the retry fails, fall back to the intent matcher/smart fallback
     or a teach/clarify prompt — do not execute a guessed plan.
  4. Log three separate metrics: schema validity, executable/semantic accuracy, and
     wrong-valid-schema rate. Parse rate alone will hide the 0.6B/1.2B failure modes.
  5. Test on the 701-phrase corpus plus unseen paraphrases and multi-step
     "A and B" commands; the current corpus has known LLM-only multi-step misses
     (`story`/chat fallbacks and some multi-step rows marked `*`).
- The current Ollama prompt asks for "ONLY a JSON array inside a ```json block" while
  `format: "json"` asks for JSON. That is not contradictory for Ollama's parser, but it
  is an unnecessary fence. If you switch to strict schema/grammar, remove the fence and
  let the schema define the array/object. `extract_json_array` already strips fences and
  extracts objects, so a fence is tolerated today; do not rely on that tolerance in the
  strict path.

### 2.3 Runtime comparison for the planner

| Runtime | Strengths | CPU reality | Windows/integration | JSON/schema | Verdict |
|---|---|---|---|---|---|
| **Ollama** | Easiest; GGUF/LoRA/multimodal; HTTP API; already used; `format`/grammar support | Good CPU performance; process/server overhead; RAM retention via `keep_alive` | Prebuilt Windows binary; separate process; HTTP latency ~ms; easy logs | `format: "json"` or schema/grammar depending on version; verify schema support | **Quickest path**; good for Ollama-only deployment, less ideal for a single native Rust binary |
| **llama.cpp / `llama-cpp-2`** | Best CPU tuning and quant support; in-process; GBNF/JSON schema; multimodal via mtmd; cache routing | Strong; `-t 4`, `-b 8`/`-np` tuning; no HTTP overhead; load/unload control | Needs C++ build/DLLs or a prebuilt binding; `llama-cpp-2` is a binding, not pure Rust; ship DLLs | Excellent GBNF/grammar and schema support | **Best for a native Rust assistant**; more build/deploy work |
| **mistral.rs** | Pure Rust MIT engine; GGUF/ISQ; embeddings; structured output; multimodal; active (v0.9.5, Oct 2026) | v0.9.0 claims up to ~1.8x CPU decode vs llama.cpp on x86/ARM (Sapphire Rapids/GB10), Qwen3-4B 32 vs 28 tok/s; AVX2 path ~75% of AVX-512; no i5-8250U benchmark | Pure Rust default (no C compiler), prebuilt wheels/CLI; good for embedding a single engine | `generate_structured`; good | **Strong alternative / future engine**; benchmark on this CPU before committing; CPU claims are high-end/server, not this 15 W part |
| **candle** | Pure Rust HF ML framework; good for custom models/embeddings; used by mistral.rs | Flexible, not a tuned serving engine; can be slower for standard LLM/BERT inference unless optimized | Pure Rust; good embedding in Rust | Limited/less mature constrained decoding | **Research/embeddings/custom architectures**, not the default planner engine |
| **sherpa-onnx** | Already used for ASR/KWS/TTS; C++ core + Rust bindings; streaming | Excellent for audio/KWS, not an LLM server | Mature Windows/C++ | Not an LLM JSON planner | **Keep for ASR/KWS/TTS only** |
| **ONNX Runtime / fastembed / ort** | Optimized CPU inference for BERT/embedding/classifier models; low overhead | Excellent for small transformer encoders; not for LLMs | Rust via `ort`; easy in-process | Not an LLM generator | **Embeddings/classifiers only** |

Mistral.rs caveat: its public CPU benchmarks are on Sapphire Rapids, GB10, and similar
high-end parts, plus an older community note that CTranslate2 had ~35% lower non-batched
throughput and higher latency on a 2-vCPU AVX-512 edge system. That does not prove it is
faster on an i5-8250U, but its AVX2/FMA kernels and f16 KV work are relevant. Treat it as a
"benchmark before commit" option, not a guaranteed upgrade.

---

## 3. Role 2 — Vision / UI understanding

The task already has screen context via the accessibility tree. A VLM is for pixels-only
cases: text in an image the accessibility API cannot read, dialog/OCR, screenshots, or
visual grounding. Use it on demand, cache by screenshot hash, and keep the answer short
and structured. Image encoding (vision encoder + multimodal projector) usually dominates
LLM decode time on CPU; a 500M model can be slower to prefill than a 1.7B text model to
generate.

### 3.1 Candidate table (vision)

| Model | Params | Q4 size / RAM | Expected CPU time/image | License | Runtime | Notes / verdict |
|---|---:|---:|---:|---|---|---|
| **Moondream2** (2025-06-21) | 1.86B | ~1.5–2 GB Q4; ~3.9 GB fp16 download | ~1–3 s short VQA/caption (community); image encoding bound | Apache-2.0 | llama.cpp GGUF/mtmd; Ollama (verify revision); Transformers | Practical default for "what is on screen / read this dialog." Older generation; Moondream 3 preview exists. Check GGUF revision/architecture. |
| **SmolVLM-500M-Instruct** | ~500M | ~0.5–1 GB text + mmproj; ~1.9 GB peak on Jetson Orin Nano | ~0.4–2 s short answer (Jetson 15 W: 403 ms TTFT, 75 tok/s; i5 estimate 1–3 s) | Apache-2.0 | llama.cpp mtmd + mmproj; prebuilt GGUFs | Good 500M smoke-test/quick VQA; image encoding dominates; treat as pipeline smoke test, not OCR/grounding. |
| **SmolVLM2-2.2B-Instruct** | 2.2B | 1.04 GB text Q4_K_M + 565 MB mmproj | Seconds on embedded/jetson-class hardware; one 4-core measurement showed 63–142 s just to prefill a 266–599-token image (worst-case/first-run); i5 estimate ~3–15 s | Apache-2.0 | llama.cpp mtmd; Ollama? verify | Better quality than 500M, but image encoding makes it unpredictable on 4C/8T. Use for offline/complex screenshots, not every command. |
| **Qwen2.5-VL-3B** | 3B | ~2 GB text Q4 + ~0.7 GB mmproj; ~5.25 GB peak on Jetson | Jetson Orin Nano: ~1.9 s TTFT at 640×360, 15 tok/s decode, 301 image tokens; i5 estimate ~10–30 s/image | Apache-2.0 | llama.cpp mtmd + mmproj; Ollama; mistral.rs multimodal | Strong OCR/UI/chart understanding; best "heavy on-demand" option. 5 GB RAM and 10–30 s make it unsuitable for every command. |
| **MiniCPM-V 4.5** | 8B (Qwen3-8B + SigLIP2-400M) | 5.03 GB Q4_K_M text + mmproj; ~8–10 GB RAM | Likely 30–90 s/image on 4C/8T (8B + vision encoder); not measured here | Apache-2.0 (weights; optional questionnaire for commercial) | llama.cpp mtmd; Ollama (OpenBMB fork/build); Transformers | Best OCR/document parsing/OCRBench-class capability; for document OCR/batch, not interactive UI. |
| **LFM2.5-VL-1.6B** | 1.6B | ~1 GB Q4 (verify) | Unverified; LFM2.5 is optimized for edge/fast inference; check CPU/VLM benchmarks | LFM Open License v1.0 | llama.cpp / mistral.rs / Ollama? verify | Newer hybrid VLM candidate; worth benchmarking alongside SmolVLM-500M/Qwen2.5-VL-3B. Do not assume CPU parity from text LFM2.5 numbers. |
| **llava-phi3** | ~4B class | ~2.5 GB Q4 (verify) | Likely 5–20 s/image | LLaVA/Phi-3 license terms (verify per checkpoint) | llama.cpp/Transformers | Small LLaVA variant, weaker OCR/grounding than Qwen2.5-VL/MiniCPM-V; not a compelling CPU pick. |
| **llava-1.6** | 7B/13B | ~4–8 GB+ Q4 | Too slow (tens of seconds to minutes) | Llama 2/LLaVA license terms | llama.cpp/Transformers | Viable only on larger hardware; not for this i5. |

Notes:

- **Moondream2** is the best effort-to-quality ratio for short pixel questions. It is
  Apache-2.0, ~1.86B, and community reports put CPU inference at ~1–3 s per image
  (one project cites <2 s/frame on a modern CPU; another cites ~3 s on an M2 CPU and
  ~15 s on a Raspberry Pi 5). It supports VQA, captioning, object detection, and pointing.
  The repo notes that newer Moondream 3 is the current generation; Moondream 2 is the
  previous generation. If you need the newest model, benchmark Moondream 3 separately —
  its license/CPU profile may differ.
- **SmolVLM-500M** is Apache-2.0, tiny, and has prebuilt GGUFs/mmproj in llama.cpp.
  The Jetson Orin Nano Super (15 W, 6-core ARM) measurement was 403 ms TTFT, 75 tok/s
  decode, ~1.9 GB peak for a 640×360 image with 134 image tokens. That is not the i5,
  but it shows the 500M class can be interactive when image encoding is efficient. The
  2.2B model has 1.04 GB text Q4 + 565 MB mmproj; one 4-core benchmark took 63–142 s to
  prefill a 266–599-token image, which is a warning about image encoding and first-run
  overhead, not a fair steady-state number. Use 500M for quick VQA, 2.2B for offline
  quality.
- **Qwen2.5-VL-3B** is Apache-2.0 and the strongest of the small/medium VLMs for OCR,
  documents, charts, and UI text. Jetson Orin Nano measurements: 1,701 ms preprocessing,
  2,461 ms prefill, 721 ms decode, ~5.06 GB peak at Q4_K_M; 301 image tokens at
  640×360, 68 at 320×180; 15 tok/s decode. On the i5, expect the image/prefill to
  dominate and total time to be tens of seconds. Use it when the question requires
  reading dense text or understanding a complex screen, and cache the result.
- **MiniCPM-V 4.5** is 8B (Qwen3-8B backbone + SigLIP2-400M vision encoder), Apache-2.0,
  with strong OCR/document parsing (OCRBench/OmniDocBench claims), high-resolution input
  up to ~1.8 MP, and 4× fewer visual tokens than many MLLMs. Q4_K_M is 5.03 GB; llama.cpp
  and Ollama support are listed. It is a document-OCR/batch model, not an interactive
  screen-question model on 16 GB/4C.
- **llava-1.6** (7B/13B) and **llava-phi3** are not competitive here: 7B/13B is too slow
  and memory-hungry; the phi3 variant is smaller but not better on OCR/grounding than
  Qwen2.5-VL/MiniCPM-V. The task's "llava-phi3/llava-1.6" candidates are best treated as
  historical/legacy options.
- **Runtime/integration:** llama.cpp's `mtmd` + `mmproj` is the most practical CPU path;
  prebuilt GGUF/mmproj pairs exist for SmolVLM, Qwen2.5-VL, MiniCPM-V, and Moondream2
  (revision-dependent). Ollama supports some VLMs but may add process/HTTP overhead and
  model-specific templates. mistral.rs has multimodal support and a pure-Rust engine;
  verify the exact model/projector support. Transformers/Python works for experiments
  but is not the embedded runtime. Resize images to 640–896 px on the long side, ask for
  short structured answers, and cache by image hash; do not send full-resolution screenshots
  to a 500M model.

---

## 4. Role 3 — ASR

Current stack: sherpa-onnx streaming zipformer-en-20M for wake/partials, Parakeet TDT
0.6B int8 for command decode (legacy/fallback and `transcribe`), Silero VAD, KWS zipformer,
plus Groq Whisper large-v3-turbo cloud for command decode when configured. The question is
whether a clearly better local option exists. For English short commands, Moonshine is
the only credible alternative that is both fast and local; Parakeet remains stronger and
more general, especially on noise/accents/multilingual.

### 4.1 Candidate table (ASR)

| Model | Params | WER (reported) | CPU speed/latency | Streaming? | Runtime / license | Verdict |
|---|---:|---|---|---|---|---|
| **Parakeet TDT 0.6B v3** (current, int8) | 0.6B | 1.95% LibriSpeech test-clean (F32 reference); 4.62% avg / 3.74% corpus test-other (v3 CPU); 1.98% Q4_K_M LibriSpeech clean | ~7–9x realtime on Ryzen 7 4750U via transcribe.cpp (11 s in 1.22 s Q4_K_M); ~16–20x realtime on 4-core EPYC INT8 ONNX; ~0.022 RTF on i9-14900K; i5 estimate ~4–8x realtime | No (offline/endpoint) | sherpa-onnx / transcribe.cpp / ONNX; CC-BY-4.0 | **Keep as primary command ASR.** Strong accuracy, already integrated, ~0.5–1.5 GB RSS. |
| **Moonshine Medium Streaming** | 245M | 2.17% LibriSpeech test-clean (quantized); 6.65% Open ASR average; 7.87% FLEURS en | ~269 ms end-of-speech-to-transcript on Linux x86; 11 s audio in 817 ms on Ryzen 7 4750U (~13.5x realtime); i5 estimate sub-second to ~1 s for short commands | Yes (streaming, sliding-window) | Moonshine C++/ONNX, Python/JS/Java/etc.; MIT | **Best low-latency A/B candidate.** English-only; weaker than Parakeet on noise/accents/multilingual. |
| **Moonshine Small Streaming** | 123M | 2.61% LibriSpeech clean; 7.84% Open ASR average | ~165 ms x86; faster than Medium | Yes | same; MIT | Use if speed/size matters more than accuracy; good for short commands. |
| **Moonshine Tiny Streaming** | 34M | 4.83% LibriSpeech clean; 12.00% Open ASR average | ~69 ms x86; fastest | Yes | same; MIT | Draft/first-pass only; not for command execution. |
| **Whisper.cpp small** | ~244M (original) | ~8.59% Open ASR average (Whisper Small); LibriSpeech clean lower | 39.65 s for 11 s audio on i5-460M (2C/4T, no AVX2, Q4_0) = ~0.28x realtime; modern 4C/8T AVX2 likely ~2–4x realtime | No (offline) | whisper.cpp / ggml; MIT (model/runtime) | **Offline meetings/media.** Accurate-ish but too slow for live commands on this CPU. |
| **Whisper.cpp medium** | ~769M (original) | Strong; use Whisper's own evaluation (not in the cited Moonshine table) | 113.85 s for 11 s on i5-460M Q4_0 = ~0.096x realtime; modern CPU maybe ~1–2x realtime | No | whisper.cpp; MIT | **Offline high-quality only.** Not interactive. |
| **NVIDIA Canary-1B / 1.8B** | 1B/1.8B | Strong on some benchmarks; not directly comparable here | GPU/TensorRT-oriented; CPU ONNX exports exist but no clear CPU win over Parakeet in this research | Yes for some Canary variants | NeMo/ONNX; NVIDIA terms | **Not worth switching without an A/B.** Strong but heavier/GPU-oriented; no evidence of a CPU-only advantage. |
| **Parakeet TDT 0.6B v2 / unified EN** | 0.6B | v2 CPU: 2.06% avg / 1.68% corpus WER clean; 3.99% avg / 3.14% corpus other (Riva pack) | Similar to v3; v3 adds 25 European languages | No | sherpa-onnx/ONNX; CC-BY-4.0 | v3 is the better default if multilingual European is needed; current unified EN is fine for English. |

Notes:

- **Parakeet TDT 0.6B v3** is the accuracy/speed anchor. NVIDIA's Riva pack reports
  2.06% avg WER / 1.68% corpus WER on LibriSpeech test-clean for v2 CPU, and 2.52% /
  1.98% for v3 CPU; test-other is 3.99% avg / 3.14% corpus for v2 and 4.62% avg /
  3.74% corpus for v3. The CPU RTF is ~0.022 (46x
  realtime) on an i9-14900K, and third-party profiles show 7–9x realtime on a Ryzen 7
  4750U and 16–20x on a 4-core EPYC with INT8 ONNX. On the i5-8250U, a 4–8x realtime
  estimate is plausible: a 2 s command would take ~250–500 ms, plus VAD/endpoint.
  The model is non-streaming; it decodes after VAD endpoint. That matches the current
  command path. int8 quantization is standard; the current int8 model occasionally
  mishears rare words, and an fp32 unified pack (~2.4 GB) is available if accuracy
  matters more than RAM.
- **Moonshine Medium** is the standout fast local option: 245M, MIT, English-only,
  streaming with sliding-window attention, 2.17% LibriSpeech clean and 6.65% Open ASR
  average, ~269 ms phrase latency on Linux x86, and ~13.5x realtime on a Ryzen 7 4750U
  for 11 s audio. It has a Windows C++ library/headers and ONNX Runtime; the recommended
  Windows interface is the C++ binding. It is not multilingual and is not clearly more
  robust than Parakeet on noisy/accented speech. For JARVIS's short English commands, it
  is a strong A/B candidate: lower latency, smaller/faster, but verify WER on the voice
  corpus and real mic conditions. If it wins, it could replace the Parakeet command decode
  or run as a first-pass/streaming fallback; if it loses, keep Parakeet.
- **Whisper.cpp small/medium** is the safe offline option. The i5-460M report is for a
  2C/4T no-AVX2 chip; small Q4_0 took 39.65 s for 11 s audio (0.28x realtime), medium
  Q4_0 took 113.85 s (0.096x). A modern 4C/8T AVX2 i5-8250U will be faster per core and
  has AVX2, so small may reach ~2–4x realtime and medium ~1–2x, but these are estimates.
  Use Whisper.cpp for meetings/media/file transcription, not live commands. whisper.cpp
  is mature, Windows-friendly (prebuilt binaries), and MIT-licensed; the Whisper model
  weights are MIT/OpenAI-derived.
- **Canary / Parakeet-ML:** Parakeet v3's multilingual coverage is 25 European languages
  (not Hindi/Thai/Vietnamese/etc.), which matters if JARVIS users code-switch. Canary is
  strong but NVIDIA's stack is GPU/TensorRT-oriented; there is no clear CPU-only evidence
  that it beats Parakeet here. Do not replace the working Parakeet path without a corpus
  A/B. "Parakeet-ML" in the task likely refers to the multilingual Parakeet line; v3 is
  the practical CPU option.
- **Streaming:** the current zipformer 20M streaming model is for wake/partials, not
  command text. Moonshine is streaming; Parakeet TDT and Whisper are endpoint/offline.
  If you add Moonshine, you may get partials earlier, but the final transcript still
  needs endpoint handling. Keep the VAD/partial logic and measure latency end-to-end
  (speech end → transcript → plan → execute), not just ASR model latency.

---

## 5. Role 4 — Embeddings / retrieval

Current stack: fastembed 7.8.1 with `AllMiniLML6V2` by default, 384-d, 103 intents /
~800 exemplars, threshold 0.58, 4 intra-op threads. The code has overrides for
`JARVIS_EMBED_MODEL=bge|multilingual|e5`, but the comment says BGE-small produced
spurious matches on the 701-phrase corpus, so MiniLM is the default. The latest fastembed
is 7.8.2 (2026-12-09); upgrading may add model variants, but verify the lockfile/features.

### 5.1 Candidate table (embeddings)

| Model | Dims / params | MTEB (reported) | fastembed 7.8.2 support | RAM / runtime | License | Verdict |
|---|---:|---:|---|---:|---|---|
| **all-MiniLM-L6-v2** (current) | 384 / ~22M | ~56 English (baseline; exact task mix varies) | Yes (`AllMiniLML6V2`) | ~0.1–0.3 GB; ONNX, fast | Apache-2.0 | **Keep for intent.** Already tuned; tiny/fast; 0.58 threshold. |
| **BAAI/bge-small-en-v1.5** | 384 / ~33M | ~56 English (similar to MiniLM) | Yes (`BGESmallENV15`) | ~0.15–0.4 GB; ONNX | MIT | Fastembed default and already cached; current code notes spurious matches. A/B only; do not switch blindly. |
| **intfloat/multilingual-e5-small** | 384 / ~118M | ~55–60 multilingual depending on task mix | Yes (`MultilingualE5Small`) | ~0.3–0.6 GB; ONNX | MIT | Use if Korean/multilingual queries matter; requires `query:`/`passage:` prefixes; re-index. |
| **Alibaba-NLP/gte-base-en-v1.5** | 768 / ~334M? | Strong English retrieval | Yes (`GTEBaseENV15`) | ~1–1.5 GB; ONNX | Apache-2.0 | Better retrieval quality, but 768-d/heavier than needed for 103 intents. |
| **Nomic nomic-embed-text-v1.5** | 768 / ~137M? | Strong for long-context/retrieval; task-dependent | Yes (`NomicEmbedTextV15`) | ~0.5–1 GB; ONNX | Apache-2.0 | Good for hybrid search / long context; pairs with nomic vision. Optional. |
| **google/embeddinggemma-300m** | 768 / 308M | English 69.67 / multilingual 61.15 (768-d); Q4 69.31 / 60.62 | Yes (`EmbeddingGemma300M`, `...Q4`, `...Q`) | ~1.1 GB memory per model card; ONNX Q4/Q8 | Gemma Terms of Use (not Apache; check current terms) | **Best fastembed-native quality/size upgrade** if you need a stronger retrieval encoder; 768-d and Gemma license. |
| **Qwen/Qwen3-Embedding-0.6B** | 1024 / 0.6B | English 70.70 / multilingual 64.33 | Yes, but **candle backend only** (`qwen3` feature), not ONNX | ~1.1 GB memory; candle | Apache-2.0 | Strongest small embedding here; use if you can run candle or export to ONNX. Not a drop-in fastembed/onnx swap. |
| **thenlper/gte-small** | ~768 / ~334M? | Strong English | **Not in fastembed 7.8.2 enum** (only gte-base-en-v1.5/gte-large) | Would need custom ONNX/candle | Apache-2.0 | Skip unless you add runtime support; gte-base is the fastembed-supported GTE option. |

Quant/format: MiniLM/BGE/e5/gte-base/nomic are ONNX transformer encoders (fp32 or
int8; fastembed exposes quantized variants where available); EmbeddingGemma is ONNX
fp32/Q8/Q4; Qwen3-Embedding-0.6B is candle (fp16/ISQ), not ONNX. RAM figures are
approximate weights plus runtime, not just file size. Exact parameter counts for
gte-base/nomic/gte-small are not critical to the recommendation and are marked with
"?" where the fastembed listing does not state them.

Notes:

- **Current decision:** keep MiniLM for intent. The current code's empirical note is
  that BGE-small produced spurious matches on the 701-phrase corpus. That is a strong
  local signal: a model with similar aggregate MTEB can still be worse for your exact
  103-intent boundary. The right experiment is an A/B with `JARVIS_EMBED_MODEL=bge`
  (and `e5`) over the full corpus, measuring executable accuracy and false positives,
  not just similarity. If BGE wins, re-embed the ~800 exemplars and tune the threshold;
  if it loses, keep MiniLM. The 0.58 threshold is a starting point, not a law; consider
  top-1 minus top-2 margin and per-intent thresholds.
- **Retrieval upgrade:** if the intent matcher grows or you add semantic search,
  EmbeddingGemma-300M Q4 via fastembed is the best fastembed-native option: 300M params,
  768-d, 2048 context, English MTEB 69.67 / multilingual 61.15 (Q4: 69.31 / 60.62),
  ~1.1 GB memory. It is trained with query/document differentiation and MRL truncation
  (512/256/128). License is Gemma Terms of Use, not Apache; commercial use is allowed
  under Gemma terms with restrictions, but check the current text. Qwen3-Embedding-0.6B
  is stronger (1024-d, English 70.70 / multilingual 64.33, Apache-2.0), but fastembed
  exposes it through the candle backend (`qwen3` feature), not the ONNX path; candle
  embedding speed on CPU should be benchmarked, and 1024-d vectors cost more memory/CPU.
- **Multilingual:** if JARVIS needs Korean/Hindi/etc. queries, multilingual-e5-small
  (384-d, 118M, `query:`/`passage:` prefixes) or paraphrase-multilingual-MiniLM-L12-v2
  is the practical fastembed option. Do not use an English-only model for multilingual
  queries; the current MiniLM/BGE English models may degrade.
- **gte-small:** the task lists it, but fastembed 7.8.2 supports `GTEBaseENV15`
  (`Alibaba-NLP/gte-base-en-v1.5`) and `GTELargeENV15`, not `gte-small`. If you need
  gte-small, you must add an ONNX/candle path or use a different runtime. Do not assume
  it is a fastembed enum variant.
- **Re-indexing:** embeddings are not interchangeable. Changing model, dims, normalization,
  or query/passage prefixes invalidates existing vectors. Re-embed the 800 exemplars and
  any stored documents; keep a model-version tag in the index. For 103 intents, the
  exemplar set is small; re-embedding is cheap. For document retrieval, re-indexing is
  the main cost.
- **Runtime:** fastembed/ort is the right tool for embeddings/classifiers: ONNX Runtime
  CPU, low overhead, quantized models, in-process. candle is useful for Qwen3-Embedding
  or custom models but is not a tuned serving engine. Do not use an LLM/VLM engine for
  embedding-only work; the overhead is unnecessary.

---

## 6. Role 5 — Intent classification / router

Current cascade: Tier 0 regex fast plan (~1 ms, ~120 ops) → Tier 1 fastembed cosine
(103 intents / ~800 exemplars, threshold 0.58) → Tier 2 Ollama LLM only on low confidence
→ smart fallback / teach prompt. The no-LLM corpus test passes 701/704 rows; the three
misses are story/chat generative fallbacks, not action ops. That is a strong baseline.

### 6.1 Options

| Option | Size | Latency (i5-8250U) | Effort | Accuracy/cost | Verdict |
|---|---:|---:|---:|---|---|
| **Rules + fastembed hybrid (current)** | 22M embedder, no classifier | ~1–5 ms for embedding + cosine; regex ~1 ms | Low; already built | Best precision/recall for known intents; fails on unseen domains | **Keep.** Simplest thing that works. |
| **Linear head on MiniLM embeddings** | <1M params | ~0.1–0.5 ms | Low: label data + train; inference is a dot product | Learns intent boundaries; can beat raw cosine if you have labels; still limited by embedding | **Best first learned upgrade** if coverage fails. Train on the 701 phrases + paraphrases; save weights; load in Rust. |
| **MiniLM-L6 fine-tuned classifier (ONNX)** | ~22M | ~0.5–2 ms | Medium: fine-tune/convert | Strong; more compute than linear head; still small | Good if you need contextual/sequence features; not necessary initially. |
| **DistilBERT / small transformer classifier** | ~66M | ~2–5 ms | Medium | Strong; heavier | Overkill for 103 intents; use only if MiniLM features are insufficient. |
| **Tiny LLM classifier (0.5–1.2B)** | 0.5–1.2B | ~100 ms–1 s+ | High (prompt/schema) | Slower, less precise than embeddings for closed intents; adds JSON/format risk | **Do not use for routing.** Use the LLM for ambiguous multi-step planning, not tier selection. |
| **Embedding threshold + rules only (no learned classifier)** | 22M | ~1–5 ms | Very low | High precision if threshold/margin tuned; unknown intents escalate | **Recommended default.** Add a linear head only if you have labeled data and still see misses. |

Recommendation: keep the rules + embedding hybrid. Tune the threshold and top-2 margin;
log every utterance with score, top-1/top-2, chosen intent, and whether it fell through
to the LLM. Add a linear head on MiniLM embeddings only if a labeled set shows systematic
misses that a higher threshold cannot fix without false negatives. If you add a
classifier, favor high precision: a false positive executes the wrong command, while a
false negative can escalate to clarify/planner. Route "chat" vs "command" with embedding
clusters or a small binary classifier, and route "agent/multi-step" to the LLM; do not
use the planner LLM for every utterance.

---

## 7. Recommended stack and RAM budget

### 7.1 Minimal local stack

| Component | Model | Quant | Weight RAM | Load policy | Notes |
|---|---|---|---:|---|---|
| ASR (primary) | Parakeet TDT 0.6B v3 int8 (sherpa-onnx) | int8 | ~0.7–1.5 GB RSS | Load at startup / keep in memory | Already integrated; 1.95% clean / 4.6% other v3; 4–8x realtime on i5 estimate. |
| Intent embeddings | all-MiniLM-L6-v2 | ONNX/default | ~0.1–0.3 GB | Preload at startup | 103 intents / ~800 exemplars; threshold 0.58; A/B BGE/e5 only. |
| Planner | LFM2.5-1.2B-Instruct QAD Q4_0 (or Qwen3-1.7B fallback) | Q4_0/Q4_K_M | ~0.8–1.2 GB weights + ~0.5–1.5 GB KV/ctx | Lazy-load; `keep_alive` 5–10 min; unload after idle | Schema-constrained JSON; temp 0/0.1; num_predict cap; cloud fallback for complex. |
| Vision (on demand) | Moondream2 Q4 (or SmolVLM-500M) | Q4 | ~1.5–3 GB peak | Lazy-load per screenshot; unload/cache | Accessibility tree first; short structured answers; cache by hash. |
| Embeddings upgrade (optional) | EmbeddingGemma-300M Q4 (or Qwen3-Embedding-0.6B via candle) | Q4 / fp16 | ~1.1–2 GB | Lazy-load only if used | Re-index; do not mix with MiniLM vectors. |
| ASR A/B (optional) | Moonshine Medium 245M | Q8/ONNX | ~0.5–1 GB | Lazy-load; run A/B | English-only; streaming; MIT. |
| Runtime overhead | Ollama or embedded llama.cpp; ONNX Runtime; sherpa-onnx | — | ~0.2–1.5 GB depending on runtime | Persistent | Ollama separate process/HTTP; embedded llama.cpp lower overhead but more build work. |

### 7.2 Total RAM scenarios (16 GB total, ~10–12 GB available)

| Scenario | Approx. resident | Notes |
|---|---:|---|
| Minimal: fast path + MiniLM + Parakeet + TTS/other | 3–5 GB | Most commands never load an LLM. |
| Planner LFM2.5-1.2B + MiniLM + Parakeet + Moondream2 | 6–9 GB | Typical "one heavy LLM + one vision" pattern. |
| Add Qwen2.5-VL-3B instead of Moondream2 | 11–14 GB | 5 GB+ VLM peak; close to the practical ceiling; unload vision before loading another heavy model. |
| MiniCPM-V 4.5 (8B VLM) | 14–16 GB | Risky on 16 GB with OS/apps; batch/offline only. |
| Qwen3-Embedding-0.6B + planner + vision | 12–15 GB | 1024-d embedding + 1.2B LLM + VLM; tight. |

Budget rules:

- Leave 2–4 GB for Windows/desktop/browser/antivirus; target ≤12 GB for JARVIS.
- Run one heavy model at a time. Preload only the embedder; lazy-load planner/vision.
  For Ollama, use short `keep_alive` for vision and 5–10 min for the planner if
  latency matters; for embedded llama.cpp, explicit unload/close.
- Use context 2048–4096 for the planner (current 4096), threads 4 (physical cores),
  batch/microbatch 8–64 for CPU (llama.cpp `-b 8` / `-np 1` guidance), and Q4/Q4_0.
  Avoid hyperthreading for decode (`-t 4`, not 8); it often competes for the same
  execution units. For embeddings/classifiers, 4 threads is fine.
- Model load times are part of first-call latency: a 1.2B Q4 model may take ~1–3 s,
  2.6B ~2–5 s, a 3B VLM ~3–10 s, and an 8B VLM ~10–30 s including image encoding.
  Prewarm the planner after startup if the first command must be fast; prewarming the
  embedder is cheap and already done in `intent.rs::warmup`.
- A/B plan: run the 701/704 phrase corpus and a held-out paraphrase set; measure
  schema validity, executable accuracy, wrong-valid-schema, p50/p95 latency, peak RSS,
  and failed parses. Test multi-step "A and B" rows separately. Then swap one component
  (planner, vision, ASR, embeddings) at a time. Keep the cloud Groq fallback for complex
  or low-confidence cases; the goal is cheapest sufficient local model, not zero cloud.

---

## 8. What does not work locally / honest limitations

- **Anything >7B dense for interactive use.** 8B models are offline/batch only. 13B+/32B
  are not viable on 16 GB/4C/8T CPU. Diffusion/image-generation models are out of scope
  and not viable for this workload.
- **The 50–150 tok/s target for a 1–3B model is optimistic on this CPU.** Published
  i5-8250U numbers are ~2.3 tok/s for a 3B and ~24 tok/s for a 1.5B; 1.7B is likely
  12–18 tok/s. 50–150 tok/s is more like a mobile SoC or a many-core desktop, not a
  15 W 4C/8T laptop. Plan for 15–30 tok/s at 1B, 8–15 at 2.6B, 4–12 at 3B, and
  single-digit for 8B.
- **AVX-512 is absent.** Some kernels/paths are slower or unavailable; AVX2/FMA is the
  practical baseline. The iGPU (UHD 620) is not a meaningful LLM/VLM accelerator;
  partial Vulkan offload may help a small model in some setups but adds complexity and
  is not a reliable win for this workload.
- **16 GB RAM is the other hard constraint.** OS/desktop/apps take 3–5 GB; a 3B VLM +
  1.2B LLM + embeddings + ASR can exceed the practical ceiling. Unload/swap roles; do
  not keep every model resident. OOM/swap causes 5–10x slowdowns and UI freezes.
- **JSON constraints are not free.** Schema-constrained decoding gives valid JSON but
  can reduce answer accuracy and increase wrong-valid-schema outputs; 0.6B/1B models
  can emit schema-valid but semantically incomplete plans (missing calls, empty
  strings, fabricated fields). Hard grammars can also loop/repeat on recursive
  grammars. Validate, repair, and log; do not equate parse success with correctness.
- **Licensing is a real constraint.** EXAONE 4.0 is non-commercial; LFM2.5 is free for
  commercial use under $10M annual revenue, above that a separate license; Gemma terms
  are not Apache; Moonshine is MIT/English-only; Parakeet v3 is 25 European languages;
  some LLaVA checkpoints inherit Llama/LLaVA terms. Check the exact model/repo license,
  not just the family name.
- **Benchmark transferability.** Most public CPU benchmarks are on Ryzen 7/9, EPYC,
  Sapphire Rapids, Jetson, or mobile SoCs — not the i5-8250U. The LFM2 report's 99.7
  tok/s for 1.2B and the 2.32 tok/s for a 3B on the i5 are from different machines;
  my i5 estimates are planning ranges. Always run a 20–30 prompt A/B and measure p50/p95,
  peak RSS, and thermal throttling. Windows laptop thermals and shared memory bandwidth
  can change results by a large factor.
- **VLM image encoding dominates.** A 500M model can be slower to prefill an image than
  a 1.7B text model generates tokens. Resolution, image token count, and the mmproj
  matter as much as LLM size. Do not compare VLM "params" alone.
- **ASR quantization/endpoint effects.** int8 Parakeet is strong but occasionally
  mishears rare words; VAD can split one command into fragments; streaming partials
  are not final transcripts. Measure end-to-end WER and plan success, not model WER
  alone. The current int8 model's fp32 pack (~2.4 GB) is the accuracy-over-RAM option.
- **Embedding/dimension mismatch.** MiniLM/BGE/e5/EmbeddingGemma/Qwen3-Embedding produce
  different dimensions and spaces. Do not mix vectors from different models in one index
  or compare raw distances across models. Re-index and re-tune thresholds.
- **Runtime maturity.** mistral.rs is active and claims strong CPU gains, but its public
  CPU benchmarks are high-end/server/GB10; candle is flexible but not a tuned serving
  engine; Ollama is easiest but adds a process/HTTP layer; llama.cpp is the safest CPU
  baseline but needs DLL/build packaging on Windows. sherpa-onnx is not an LLM engine.
  Choose the runtime after a benchmark, not by feature list.

---

## 9. Sources

Primary/model cards:

- LFM2 technical report (CPU tables, Q4_0, architecture): https://arxiv.org/html/2511.23404
- LFM2 model cards: https://huggingface.co/LiquidAI/LFM2-1.2B , https://huggingface.co/LiquidAI/LFM2-2.6B
- LFM2.5 announcement / 1.2B benchmarks / 2.6B details: https://www.liquid.ai/blog/introducing-lfm2-5-the-next-generation-of-on-device-ai , https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct , https://huggingface.co/LiquidAI/LFM2.5-2.6B
- LFM2.5 QAD Q4_0 checkpoints (~97% BF16 retention): https://www.liquid.ai/blog/qad
- LFM Open License / $10M commercial threshold: https://www.liquid.ai/blog/liquid-foundation-models-v2-our-second-series-of-generative-ai-models , https://iadecider.com/articles/liquid-ai-review
- Qwen3 model cards / Apache-2.0: https://huggingface.co/Qwen/Qwen3-0.6B , https://huggingface.co/Qwen/Qwen3-1.7B , https://huggingface.co/Qwen/Qwen3-4B , https://qwenlm.github.io/blog/qwen3/
- Qwen3-Embedding-0.6B (Apache-2.0, 1024-d, MTEB): https://huggingface.co/Qwen/Qwen3-Embedding-0.6B , https://qwenlm.github.io/blog/qwen3-embedding/
- EXAONE-4.0-1.2B (NC license, 1.28B): https://huggingface.co/LGAI-EXAONE/EXAONE-4.0-1.2B , https://github.com/LG-AI-EXAONE/EXAONE-4.0
- SmolLM3-3B (Apache-2.0, 3.08B, 64K/128K): https://huggingface.co/HuggingFaceTB/SmolLM3-3B , https://huggingface.co/blog/smollm3
- Phi-4-mini-instruct (MIT, 3.8B, 128K): https://huggingface.co/microsoft/Phi-4-mini-instruct
- MiniCPM4-8B / 0.5B (Apache-2.0, 8.2B/0.5B, 32K): https://huggingface.co/openbmb/MiniCPM4-8B , https://openbmb.cn/docs/en/models/minicpm-text/minicpm4.1-and-minicpm4
- MiniCPM-V 4.5 (8B, Apache-2.0, OCR/document, Q4_K_M 5.03 GB): https://huggingface.co/openbmb/MiniCPM-V-4_5 , https://openbmb.cn/docs/en/models/minicpm-v/minicpm-v-4.5/deploy
- Gemma 3 1B/4B (Gemma Terms, sizes, Ollama files): https://ollama.com/library/gemma3:1b , https://ollama.com/library/gemma3:4b , https://gemma.ai/models/gemma-3/
- Moondream2 (Apache-2.0, 1.86B, 2025-06-21, Moondream 3 note): https://huggingface.co/vikhyatk/moondream2
- SmolVLM / SmolVLM2 (Apache-2.0, GGUF/mtmd support): https://github.com/ggml-org/llama.cpp/pull/13050 , https://huggingface.co/HuggingFaceTB/SmolVLM2-2.2B-Instruct
- Qwen2.5-VL-3B (Apache-2.0, GGUF/mtmd): https://huggingface.co/Mungert/Qwen2.5-VL-3B-Instruct-GGUF , https://github.com/ggml-org/llama.cpp
- Moonshine accuracy/latency/platforms (MIT, 245M/123M/34M, WER, 269 ms x86, Windows C++): https://moonshine-voice.readthedocs.io/en/stable/moonshine-vs-whisper/ , https://moonshine-voice.readthedocs.io/en/stable/using/adding-the-library/ , https://arxiv.org/html/2602.12241
- Parakeet TDT 0.6B v3 (CC-BY-4.0, WER/RTF, CPU/GPU): https://docs.nvidia.com/ace-for-games/Riva-asr/2.0/developer-pack.html , https://gitlab.futo.org/keyboard/transcribe.cpp/-/blob/main/docs/models/parakeet-tdt-0.6b-v3.md , https://huggingface.co/lwittich/parakeet-tdt-0.6b-v3-onnx-int8-cpu
- whisper.cpp CPU/quantization benchmark (i5-460M, small/medium times): https://github.com/ggml-org/whisper.cpp/discussions/3752
- fastembed 7.8.2 supported models / EmbeddingGemma / Qwen3-Embedding candle-only: https://docs.rs/fastembed/latest/fastembed/enum.EmbeddingModel.html , https://crates.io/crates/fastembed , https://github.com/Anush008/fastembed-rs/releases
- EmbeddingGemma-300M (300M, 768-d, MTEB, QAT, Gemma terms): https://huggingface.co/google/embeddinggemma-300m , https://leaderboard.mteb.org/models/google/embeddinggemma-300m
- mistral.rs (MIT, v0.9.5, CPU optimizations, structured output, multimodal): https://github.com/EricLBuehler/mistral.rs , https://github.com/EricLBuehler/mistral.rs/releases , https://mistralrs.dev/
- mistral.rs v0.9.0 CPU report / commit (up to ~1.8x vs llama.cpp, AVX2/AVX-512 notes): https://github.com/EricLBuehler/mistral.rs/commit/486ade2d8e8882e39e222a2deaf6989a6a3faef4 , https://bittide.aicompass.dev/article/503be473-fd80-4e3c-a172-028f376c86b9
- Constrained decoding / structured output: https://arxiv.org/abs/2609.23742 , https://arxiv.org/abs/2605.26128 , https://arxiv.org/abs/2605.02363 , https://arxiv.org/html/2501.10868v3
- i5-8250U CPU throughput anchors (Qwen2.5-3B 2.32 tok/s, Qwen2.5-1.5B 24.2 tok/s, Phi-4-mini/SmolLM2 ranges): https://ozkanpakdil.github.io/posts/my_collections/2026/2026-03-22-vulkan-llamacpp-debian-13/ , https://ai-content.tech/en/lightweight-1b-3b-cpu-laptops-guide/ , https://www.promptquorum.com/power-local-llm/best-local-ai-app-low-end-pc
- SmolVLM2-2.2B sizes/mmproj / 4-core prefill latency: https://ainevo.online/guides/llama-cpp-vision-model-mmproj
- SmolVLM-500M Jetson latency/peak: https://aryanlikestocode.com/writings/jetson/19
- Moondream2 CPU/community latency: https://github.com/patty9376/Shield-Desk , https://pristren.com/blog/moondream2-edge-vision-model/ , https://huggingface.co/vikhyatk/moondream2/discussions/13
- Current JARVIS code/intents: `crates/jarvis-core/src/intent.rs`, `llm.rs`, `plan.rs`, `HANDOFF.md` (local, not web).

Caveat: some community blogs and benchmark aggregators are not primary sources; where they
conflict with a model card/paper, the model card/paper wins. The i5-8250U estimates in
this report are explicitly labeled and should be replaced with local measurements before
a production rollout.

---

## 10. Bottom line

The cheapest sufficient local stack for JARVIS is not "one big model." It is:

1. **Parakeet TDT 0.6B int8** for command ASR (keep).
2. **all-MiniLM-L6-v2** for intent routing (keep; tune threshold/margin).
3. **LFM2.5-1.2B-Instruct QAD Q4_0** for the LLM planner, with schema-constrained JSON
   and a Qwen3-1.7B/cloud fallback; use LFM2.5-2.6B offline for complex plans.
4. **Moondream2 Q4 or SmolVLM-500M** for on-demand pixel questions; Qwen2.5-VL-3B only
   for OCR/complex screens; accessibility tree first.
5. **EmbeddingGemma-300M Q4** only if a retrieval upgrade is needed; otherwise keep
   MiniLM and avoid blind embedding swaps.

That fits in roughly 6–9 GB resident in the common case, with 10–12 GB peak if a 3B
VLM is loaded, and leaves headroom for Windows/apps. The biggest wins are replacing the
1B planner, hardening JSON/schema validation, and keeping the fast path off the LLM —
not chasing a larger model.
