# ASR robustness: same words, different sound

The failure mode this covers: the words are the same, but the acoustics are
not — different mic, distance, background noise, reverberation, sample rate/
codec, clipping, or level. The waveform changes while the transcript goal
does not, so the same command can transcribe as "hi im adrian" on one take
and "hi I am Adrian" / "hi im adrian" / "hi and bye" on another. The planner
then sees a different string and may pick a different op (or chat).

Agent Reach note: `agent-reach transcribe` needs a Groq or OpenAI API key
(`groq_api_key` / `openai_api_key`); none is configured in this environment,
so it could not run here. The research below uses the published talk
abstract/transcript and web sources. Configure a key (or run `agent-reach
setup`) if you want media transcribed end-to-end.

## What the research says

- **Mismatch, not just noise.** Robustness is the gap between the acoustics
  a model trains on and the acoustics it sees at runtime. The SANE 2015
  Ron Weiss talk ("Training neural network acoustic models on waveforms")
  describes multi-condition training: take clean data, simulate reverb/noise/
  far-field, and train on clean + perturbed audio so the same words are
  heard under many conditions. A model trained only on clean mic audio can
  be fine in the lab and fail on a real mic/room.
- **Corruption is broader than noise.** Speech Robust Bench (ICLR 2025)
  uses 114 perturbations: social gatherings, speech variations, environmental
  effects, digital augmentations (codec, sample rate, tempo, clipping, level)
  and adversarial attacks. It introduces Normalized WER Degradation (NWERD)
  and finds that model size / more data / discrete representations /
  self-training are not uniformly robustness-inducing — larger models are
  not automatically better under every corruption.
- **Streaming/codec conditions matter for a live assistant.** Telephony WER
  bench simulates 8 kHz, G.711/Opus, packet loss, echo, noise and clipping,
  and reports WER/latency/partial stability. A local 16 kHz Parakeet path
  can still see codec/level/tempo changes from the OS/mic chain.
- **Augmentation/training is one lever; evaluation is the other.** If you
  fine-tune or swap models, train with augmentation/multi-condition data
  (noise SNR sweeps, reverb, codec, tempo, level). If you do not, at least
  regression-test the existing model on perturbed clips and treat a
  transcript/plan regression as a real bug.

## Repos to add / use

1. **ahmedshah1494/speech_robust_bench** (primary)
   https://github.com/ahmedshah1494/speech_robust_bench
   Robustness benchmark: 114 perturbations, NWERD, model comparisons.
   Use its perturbation taxonomy/conditions to generate degraded versions
   of the same command clips, then run `jarvis transcribe` and the planner
   on each. It is an evaluation harness, not a drop-in replacement for
   Parakeet.

2. **AQIB-NAWAB/telephony-wer-bench** (streaming/codec stress)
   https://github.com/AQIB-NAWAB/telephony-wer-bench
   Seeded telephony conditions (8 kHz, mu-law/Opus, packet loss, echo,
   noise, clipping) with WER/latency/partial-stability reports. Useful for
   the streaming/KWS path and for checking whether a command survives a
   harsh channel before blaming the planner.

3. **xzf-thu/Mega-ASR** (reference for robust foundation ASR)
   https://github.com/xzf-thu/mega-asr
   Trained for 7 atomic / 54 compound real-world acoustic conditions;
   heavy/model-scale, so a reference for what "robust in the wild" means,
   not a quick swap for the local model.

4. **A-SHOJAEI/noise-aware-conformer-asr** (training reference)
   https://github.com/A-SHOJAEI/noise-aware-conformer-asr
   Noise-conditioned Conformer + augmentation/eval plumbing; useful if you
   later fine-tune an acoustic model, not needed for the current runtime.

## How to apply this to Jarvis

1. Build a small robustness set from the command corpus: take clean clips
   (or TTS) for representative commands, then apply:
   - additive noise at 5/10 dB SNR and babble,
   - simulated reverb,
   - 8 kHz + G.711/Opus, MP3/Opus low bitrate,
   - clipping/overdrive, low volume (-25 dB),
   - tempo 0.75x/1.5x.
2. For each clip run the real path: `jarvis transcribe` (ASR), the live
   listener/wake-test if it contains the wake word, and `--plan` on the
   transcript (planner). Record WER and the executed op/plan, not just
   "did it run".
3. Compare the same command across conditions. A plan that passes clean but
   fails under one codec/level is an ASR robustness regression, not a
   planner bug; log the transcript so the two can be told apart.
4. Normalize safe ASR variants in the planner/normalizer ("I am" → "im",
   fillers/repetitions), but do not "fix" a wrong word by guessing — route
   ambiguous text to a clarification/teach path instead of executing a
   guessed action.
5. If fine-tuning or swapping the ASR model, use multi-condition training/
   augmentation (the Weiss/SRB finding); evaluate with the same corruption
   suite, and remember that a bigger model is not automatically more robust.
6. Keep the audio path separate from the planner: a live miss can be VAD
   splitting one command into fragments (the current "Open Notepad" →
   "Can you type..." log) or a slow executor/queue, not necessarily ASR.
   The follow-up window/queue fix addresses the split/queue case; the
   perturbation suite addresses the acoustic case.

## Minimal harness sketch

```bat
:: clean clip -> degraded variants -> transcript + plan
for %%F in (clean\*.wav) do (
  jarvis.exe transcribe "%%~F"
  :: ... apply noise/reverb/codec/tempo/level variants, repeat ...
)
```

The benchmark repos ship their own manifests/perturbation scripts; point
them at the same clips and compare WER/NWERD against the clean baseline.
Do not commit generated audio or model weights into this repo without a
license/size check.