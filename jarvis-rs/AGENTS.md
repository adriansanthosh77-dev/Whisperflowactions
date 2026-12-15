# AGENTS.md — working rules for AI agents on this repo

Javis is a Rust voice assistant / computer-use agent. Read `HANDOFF.md` for the
pipeline and env vars, `FULL_RUST.md` for architecture, and
`research_local_models.md` for the measured model research behind the tiers
below.

## Golden rule: check hardware before recommending models

**Before suggesting, installing, or defaulting any local model, detect the
user's hardware and pick from the matching tier.** Never recommend a model
bigger than the tier allows — a 4B model on a weak CPU makes the voice path
unusable (multi-second to multi-minute planner calls).

Detect hardware:

```powershell
# Windows (PowerShell)
Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors
(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB
Get-CimInstance Win32_VideoController | Select-Object Name,AdapterRAM
```

```bash
# Linux
lscpu | grep -E "Model name|^CPU\(s\)"; free -g | head -2; lspci | grep -i vga
```

Then classify:

| Tier | CPU | RAM | GPU |
|---|---|---|---|
| **edge** | ≤2 cores / low-power | ≤8 GB | none/iGPU only |
| **standard** | 4 cores / ~4 threads | 8–16 GB | none/iGPU only |
| **performance** | ≥6 cores or desktop | ≥16 GB | any dGPU |
| **accelerated** | any | ≥16 GB | NVIDIA 8GB+ / good ROCm |

## Model picks per role × tier

Env overrides always win: `OLLAMA_MODEL`, `JARVIS_EMBED_MODEL`,
`GROQ_LLM_MODEL`, `GEMINI_API_KEY`/`JARVIS_LIVE_MODEL`, `JARVIS_COMMAND_ASR`.

### Planner LLM (Ollama, `OLLAMA_MODEL`)

| Tier | Model | Why |
|---|---|---|
| edge | `qwen3:0.6b` or `llama3.2:1b` | <1.5 GB, ~30+ tok/s |
| standard | **`qwen3:1.7b`** (repo default) | best JSON/instruction quality that stays interactive; ~20-30 tok/s on 4 cores |
| performance | `qwen3:4b` | ~10-14 tok/s, noticeably smarter |
| accelerated | `qwen3:8b`+ or keep cloud | GPU changes the math |

Rules:
- Keep `"think": false` in the Ollama payload — thinking models burn the
  whole `num_predict` budget before emitting JSON.
- 4B+ models belong on the `agent_task`/offline path, not the interactive
  planner, unless the machine is `performance`+.
- If the configured model isn't pulled, `resolve_model` prefers any `qwen3`
  then the first available — install with `ollama pull <model>`.

### Vision / UI-understanding (on-demand only, never streaming)

| Tier | Model | Notes |
|---|---|---|
| edge/standard | **Moondream2** (~1.9B) or **SmolVLM-500M** | ~1-3 s/image class; SmolVLM-500M is the fast captioner |
| performance | `qwen2.5vl:3b` (Ollama) | OCR/complex UI, ~5 GB peak |
| accelerated | `qwen2.5vl:7b`+ | |

Accessibility tree (`agent-desktop`) answers most UI questions for free —
only call a VLM for pixels-only cases (dialogs, canvas apps, images).

### ASR (command decode)

- **Keep sherpa-onnx Parakeet TDT 0.6B** — it won 2026 CPU benchmarks (best
  WER *and* speed). Do not swap without an A/B on real command audio.
- Cloud escalation when configured: `JARVIS_COMMAND_ASR=auto` → Groq
  whisper-large-v3-turbo → Azure F0 → local Parakeet fallback.
- Moonshine v2 tiny/base is a candidate only for ultra-low-latency partials;
  higher WER, English-only.

### Embeddings / intent (`JARVIS_EMBED_MODEL`)

| Value | Model | When |
|---|---|---|
| `gemma` (default) | EmbeddingGemma-300M | best quality/MB in fastembed |
| `minilm` | all-MiniLM-L6-v2 | proven on the 701-phrase corpus; use if gemma regresses |
| `bge` | bge-small-en-v1.5 | produced spurious matches historically — avoid |
| `e5` | multilingual-e5-small | only if multilingual commands matter |

Embedding changes are **not** drop-in safe for any persisted vectors — the
intent matcher embeds at runtime so it's fine, but reflex fuzzy vectors (if
persisted) must be re-indexed. A/B before committing.

### Intent router

Keep rules + fastembed hybrid. Add a learned <100M classifier only if
semantic coverage measurably fails; a linear head on existing embeddings is
the simplest first step.

## Cloud escalation order (when keys exist)

Planner: compose → fast_plan → intent → **Groq** → Ollama → smart_fallback.
Gemini Live (`jarvis gemini`) is the premium full-duplex session mode — not
a replacement for the wake cascade.

## Build & verify

```powershell
cargo build --release -p jarvis     # release binary: target/release/jarvis.exe
cargo test -p jarvis-core           # unit tests (composition, validate, ...)
.\target\release\jarvis.exe --plan "open notepad"   # inspect planner output
.\target\release\jarvis.exe bench-asr <file.wav>    # ASR A/B
```

`jarvis wake` holds `target/release/jarvis.exe` open on Windows — kill it
before release builds (`taskkill //F //IM jarvis.exe`).
