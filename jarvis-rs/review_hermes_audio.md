# JARVIS (Rust) — voice/audio pipeline review

Scope: `jarvis-core/src/wake.rs`, `tts.rs`, `tts_sherpa.rs`, and the
`jarvis`/`live` wiring. Read-only: no source files were modified. Method:
static review; `cargo check --all-targets` (clean); ran the release binary on
generated 16k/24k/44.1k/48k and TTS clips; reproduced the `wake_split` panic
and the `clean_remainder` truncation in scratch harnesses using copies of the
exact functions; a scratch VAD harness did **not** give a clean answer on the
min-silence question (marked lower-confidence below). Confidence is labelled:
Confirmed (code + runtime), Likely (code, runtime not exercised), Latent/verify.

The mic pipeline itself is only reachable via `jarvis wake` / `jarvis live`.
`jarvis listen` (main.rs:277-343) is Hex dictation and does not use wake.rs,
VAD/KWS/ASR, or the TTS player — worth knowing before interpreting the wiring.

---

## P1 — confirmed / likely actionable

### F1. `wake_split` slices the original string with lowercased byte offsets → panic (and silent corruption)
`wake.rs:810-837` (slices at 817 strong, 832 ambiguous), helper `find_word`
`wake.rs:860-873` returns offsets into `lower`, where `lower` is
`text.to_lowercase()` (`wake.rs:811`).

Mechanism: `to_lowercase` can change the byte length of a character
(U+0130 `İ` → `i` + U+0307, +1 byte; U+1E9E `ẞ` → `ß`, -1 byte). The offset
from `lower` is then used to index `text`, so the remainder offset is shifted
by the cumulative length delta. When the shift lands inside a multibyte
character, Rust panics: `start byte index N is not a char boundary`.

Reproduced with a scratch binary containing the exact functions:
`wake_split("İstanbul jarvis—open youtube")` panics at the slice
(`start byte index 17 is not a char boundary; it is inside '—' (bytes 16..19)`),
exit 101. A milder variant (`İstanbul jarvis open youtube`) silently shifts the
remainder; depending on the separator it can drop the first letter of the
command or, in one layout I saw, accidentally skip the space and produce the
right command.

Impact: the panic runs on the audio-loop thread inside `handle_utterance`
(`wake.rs:726-801`, called from `drain_transcripts` `wake.rs:328-344` /
`686-693`), unwinds out of `run()` to `main`, and kills the wake daemon
(exit 101). Trigger needs a length-changing char before the wake word plus a
multibyte char immediately after it (or a large enough delta) — rare with
normal ASR output, but names/transliterations/punctuation can produce it. The
same offset bug silently corrupts commands in those cases.

Fix: do matching/slicing on one string only — lowercase both and slice the
lowercase, or search the original with a char-wise case-insensitive compare and
use char boundaries. Never mix offsets between `text` and `lower`.

### F2. JARVIS hears its own TTS; the self-speech guard is marginal and can both fail to suppress and swallow real commands
No AEC/echo cancellation/ducking anywhere in the mic path; the mic is open
continuously (`wake.rs:514`). The only mitigation is `wake.rs:734-749`: if the
phase is Listening and `tts::last_playback_end()` is less than 1 s old, drop
the utterance and extend the window by 5 s.

Problems:
- The VAD segment containing the reply closes ~0.4 s after playback ends (VAD
  `min_silence_duration: 0.4`, `wake.rs:191`), and the transcript arrives only
  after the worker decodes it (`wake.rs:304-326`, `686-693`). Under worker
  backlog or a long segment, the transcript can land >1 s after playback end,
  so the reply is not suppressed and can be planned/executed (e.g. "I opened
  Notepad" re-opening it, "I typed hello" re-typing).
- Conversely, a real command spoken within ~1 s of the last playback end
  (immediate interruption) is dropped as self-speech and only extends the
  window by 5 s (`wake.rs:741-745`), losing the command.
- `LAST_PLAY_END` is updated only by the rodio player after each clip
  (`tts.rs:60-69`). The PowerShell fallback path (`tts.rs:80-109`) never
  updates it, so the guard is inactive when the persistent player is down.
- The guard keys off the last clip's end, not the currently playing clip; with
  a queue/backlog it is not a reliable "TTS is active" signal.

The guard is new in the working tree (`git diff tts.rs`), so this is recent
code. Fix: track an explicit TTS-active window (start/end, or a flag set when
queuing a reply and cleared when the player finishes plus a tail), and/or drop
segments that overlap playback; add echo cancellation/ducking if the mic and
speakers share a device. Update the fallback path too.

### F3. `transcribe_file` resampling is inconsistent and degraded; the live path is fine
`wake.rs:270-287`: for a non-16k WAV it rejects when `ratio.fract() != 0.0`
(277-281) and otherwise decimates with `step_by(r)` (283-284) with no anti-alias
filter. 44.1k (2.75625) and 24k (1.5) are rejected; 48k/32k/96k are accepted by
taking every Nth sample, aliasing content above the new Nyquist.

Empirical (`target/release/jarvis transcribe` on copies of a 16k clip):
- 24k → `unsupported resample 24000 -> 16000`
- 44.1k → `unsupported resample 44100 -> 16000`
- 48k → transcribes (via step-3 decimation)

The live path uses `LinearResampler` for any mic rate (`wake.rs:457-461`,
`536-539`) and handles 44.1k correctly: `wake-test`/`stream-test` on a 44.1k
TTS clip detected `HEY_JARVIS` (both zh-en and gigaspeech keyword packs) and
`stream-test` printed the full endpoint. Note Supertonic's own output is 44.1k
(verified), so the diagnostic fails on TTS-generated/44.1k files.

Also `load(false)` still requires and loads the KWS pack and VAD
(`wake.rs:177`, `218-224`) even though only the offline recognizer is used; the
`transcribe` log prints `kws pack=...` for a plain transcription. Fix: use
`LinearResampler` (+ `flush=true` for a whole file) in `transcribe_file`, or a
proper polyphase resampler, and add a loader that skips KWS/VAD for the
offline diagnostic.

### F4. Mic channel is unbounded, allocates in the audio callback, and the stream is leaked → no backpressure/stale audio and no device-loss detection
`wake.rs:384` `mpsc::channel::<Vec<f32>>()` (unbounded); `wake.rs:396-397` and
`411` `tx.send(data.to_vec())` inside the cpal callback; `wake.rs:421-423`
`Box::leak(Box::new(stream))` keeps the stream and its sender alive forever.

- Unbounded `send` does not block, so this is not a deadlock. But the callback
  allocates/copies every buffer; allocation in the audio thread can cause
  dropouts/latency spikes under memory pressure.
- If the loop stalls, the queue grows without bound and the loop later feeds
  stale audio to VAD/KWS/ASR as if contiguous, splicing words across the gap
  and potentially producing false wake words/commands.
- Because the stream is leaked, the sender is never dropped, so the channel
  never disconnects even if the device dies or the stream stops. The loop stays
  in `recv_timeout(500ms)` (`wake.rs:514-535`) and the daemon appears alive but
  deaf; the error callback (`wake.rs:385`) only logs.
- Related: the segment channel is bounded (`sync_channel(4)`, `wake.rs:449`) and
  drops with a log — the mic channel should be treated the same way.

Fix: bounded channel (8-16) with drop-oldest/newest policy in the callback, or
a preallocated lock-free SPSC ring buffer; track stream/device failure via a
shared flag/`StreamPtr` and exit/restart; drop the leak (own the stream and
stop it on shutdown).

### F5. TTS temp files use PID-only names and are unsynchronized → concurrent synthesis/playback can clash
`tts_sherpa.rs:135` `jarvis_local_tts_{pid}.wav`; `149-157` save → read →
remove. `tts.rs:86` `jarvis_tts_{pid}.wav` fallback; `87-100` write → PowerShell
→ remove. No unique suffix and no locking.

Concurrent writers possible: `prime_ack` spawns a synth thread (`tts.rs:217-226`,
called at `wake.rs:510-511`); `speak_yes` spawns a synth thread when the clip is
not primed (`tts.rs:231-248`, called from `wake.rs:573/611/763/783`);
`speak_async`/the command worker can synthesize a reply at the same time
(`wake.rs:1001/1061-1063`, `tts.rs:318-323`). Two syntheses can both save to the
same path: one reads the other's WAV (wrong text/voice played for a command or
the ack), or gets `wav read: No such file` when the other removes it, and
`JARVIS_TTS_DUMP` can copy the wrong file. Worst when the persistent player is
down, since every fallback can collide.

Impact: wrong/missing audio and occasional failed TTS, mostly in the
startup/first-command window when priming overlaps the first ack/reply.

Fix: unique temp name per call (thread id + atomic counter/UUID), or synthesize
to memory and avoid the temp file; clean up on all paths.

---

## P2 — likely / worth fixing

### F6. Unbounded command queue, no timeout/coalescing; a slow executor replays stale commands
`wake.rs:468` `mpsc::channel::<String>()` (unbounded) for commands; the worker
executes serially (`469-479`); sends at `770/791/793` ignore failures
(`let _ =`). The audio loop keeps sending and VAD transcripts keep arriving
while the worker is blocked in `PcExecutor::execute`/`plan` (which may call
Ollama/agent-desktop), so the queue grows without bound and commands execute
later than spoken. No per-command timeout, no drop-oldest, no "still working"
feedback. If the executor hangs, commands pile up and then all run in order
when it recovers, including stale ones.

Fix: bounded channel with an explicit policy (reject/drop pending with a TTS
"still working", or drop commands older than N seconds), and/or a per-command
timeout; optionally coalesce follow-ups.

### F7. CommandWorker binds a follow-up "type" to the last launched app even when that launch is old and the user is in another app
`wake.rs:1011-1036`: `prev_launch_app` is injected into the first op if it is a
type op and has no app (`1024-1032`) regardless of `fresh_launch`;
`fresh_launch` (last launch <300 s) only gates the 1.5 s wait (`1033`). So after
launching app A minutes ago (or after launching A and then switching to B), a
"type hello" is sent to A. The comment's assumption "if that app is closed the
exec fails" does not hold when A is still open and the user is in B. Also
`is_type` only checks the first op (`1011-1014`), so a plan starting with
`launch_app` then `type` skips the binding/wait.

Fix: gate the app bind on freshness too (e.g. <30-60 s), or require an explicit
app / check focus before binding; handle multi-op launch+type plans.

### F8. `clean_remainder` strips "hi"/"ok"/"hey" everywhere, not just leading fillers
`wake.rs:842-858`, word list at `843-846`. It removes all occurrences of wake
words/greetings from the command remainder. Reproduced:
`wake_split("hey jarvis say hi there")` → `"say there"`; `ok` is likewise
stripped (`"hey jarvis turn ok green"` → `"turn green"`). This can corrupt
commands that legitimately contain those words mid-utterance.

Fix: strip only leading filler tokens (loop from the start) and do not strip
"hi"/"ok" from the body; keep the wake-word dedupe limited to the wake phrase.

### F9. `acked` is not reset when the listen window times out
`wake.rs:695-700` (and the `recv_timeout` branch `517-533`) set `phase = Idle`
but leave `acked` true. The next bare "hey jarvis" in Idle won't say "Yes?"
(`wake.rs:762-768` checks `!acked`), so the ack is missed until the next
command resets it (`771/798`). Minor UX/state bug.

Fix: reset `acked = false` when transitioning to Idle.

### F10. 0.4 s endpoint/min-silence can split commands (streaming mode code-confirmed; default VAD path lower confidence)
- Streaming mode (`JARVIS_WAKE_STREAM_ASR=streaming`): the online endpoint rules
  are `rule2_min_trailing_silence = 0.4`, `rule3_min_utterance_length = 20`
  (`wake.rs:169-171`). An endpoint resets the stream and its text is passed to
  `handle_utterance` (`wake.rs:619-651`), while VAD segments are skipped for
  transcription (`666-670`). A pause >0.4 s mid-command therefore splits it into
  two endpoints, both executed (the first as the command, the second as a
  follow-up) — a split/truncated command.
- Default hybrid mode discards online endpoints (`627-629`) and uses VAD
  segments as the transcription units, with the same 0.4 s
  `min_silence_duration` (`wake.rs:191`). By Silero semantics a pause >0.4 s
  should split a segment, which would split multi-clause commands in the default
  path. My quick scratch VAD test with two TTS phrases and a 0.6 s gap did not
  give a clean reproduction (offset bookkeeping/clip levels made the output
  ambiguous), so treat the default-path claim as likely/verify, not confirmed.
  The streaming-mode logic above is confirmed by reading the endpoint/reset
  flow.

Fix: use 0.6-0.8 s for VAD segmentation and/or only accept the final endpoint
in streaming mode (or require a wake word + enough text before executing),
trading a little latency for fewer split commands.

---

## P3 — minor / robustness

### F11. `speak()` reports success even when every backend fails
`tts.rs:128-173`: after the local/edge attempts it calls `speak_powershell` and
returns `true` unconditionally (`171-172`); the `system` arm also returns `true`
without checking (`151-154`). `jarvis say` exits 0 with no audio. Fix: return
whether any backend produced audio and propagate failure.

### F12. `jarvis live` does not stop the child when the parent exits
`live.rs:62-98` spawns `jarvis wake`, pipes its output, and waits; dropping the
`Child` does not kill it. If the parent is terminated (not via a console Ctrl+C
that reaches the whole group), the child keeps running with the mic open and
writing to pipes with no readers. Fix: kill/wait the child on parent exit
(and consider a process-group/session or a shutdown pipe).

### F13. `LAST_PLAY_END` mutex poisoning via `unwrap()`
`tts.rs:27,31,65`. The only Mutex in `tts.rs`; the critical section is a single
assignment, so I could not trigger poisoning — it is latent. But
`last_playback_end()` unwraps on the audio-loop thread (`wake.rs:738`), so if the
mutex were ever poisoned (a future panic while holding it, or a panic between
lock and unlock), the daemon would panic/exit. Use
`unwrap_or_else(|e| e.into_inner())` or an atomic/lock-free timestamp.

### F14. Stereo files use only the left channel in the file/diagnostic path
`sherpa-onnx` `Wave::read` warns "2 channels are found. We only use the first
channel" (`wake.rs:272`, `891`, `944`); verified with L=R and L=-R test files
(the transcripts were correct because the left channel held the audio). A
right-panned voice would be dropped in `transcribe`/`stream-test`/`wake-test`;
the live path is forced mono, so this is diagnostic-only. If it matters,
downmix (average L/R) before feeding the models.

### F15. Live resampler never flushes
`wake.rs:537` calls `resample(&chunk, false)` on every chunk; the sherpa API
notes to pass `flush=true` on the last chunk. Steady state is continuous (the
resampler holds the tail), but the final samples are dropped when the loop exits
or the stream stops. Pass `true` on shutdown/the final chunk. Low impact.

### F16. Forcing mono on the device default with no fallback
`wake.rs:388-402` sets `base.channels = 1` on the device's default config and
does not retry with the native channel count or downmix in the callback. If the
host rejects a mono shared-mode input, `start_mic` errors and `run()` exits
rather than falling back. Consider querying a supported mono config or falling
back to the native config with an in-callback downmix.

### F17. Latent: temp files left on kill/partial failure
`tts_sherpa.rs:135-157` and `tts.rs:86-100` leave `jarvis_local_tts_{pid}.wav` /
`jarvis_tts_{pid}.wav` behind if the process is killed or a read/save fails
after creation. Minor; the PID name also means stale files from a previous run
with the same PID are overwritten (not a security issue on a single-user box).

---

## Checked and not bugs (so the list is not misleading)

- KWS keyword strings work: `wake-test` on a 44.1k TTS clip hit `HEY_JARVIS`
  with both the zh-en ARPAbet and gigaspeech BPE keyword sets; the streaming
  pack's BPE config and the 2023-06-26 models are wired correctly.
- Streaming ASR endpoints and the final flush work: `stream-test` on the 44.1k
  clip printed `[endpoint] HEY JARVIS OPENED YOU TUBE` and exited; the
  `input_finished`/tail loops terminate on this input.
- The live/file resampler handles 44.1k (the debug/stream/wake tests resampled
  the 44.1k clip successfully); the bug is isolated to `transcribe_file`.
- No per-utterance ONNX session leak: the wake models are loaded once in
  `load()` and the TTS models are cached in `OnceLock`/`Mutex` statics
  (`tts_sherpa.rs:65-128`); the offline recognizer mutex is held only by the
  Parakeet worker during decode, and the audio loop never takes it (the
  diagnostic uses a separate `load(false)` recognizer). No deadlock there.
- The unbounded mic `send` does not block (unbounded channel), so F4 is a
  growth/staleness/leak problem, not a channel deadlock.
- The `test_file`/`stream_file` final drain loops terminated in testing; I did
  not confirm an infinite-loop risk there.
- The worker/command threads being detached is not a practical leak for a
  long-lived daemon (the process owns them for its lifetime), though F12's
  orphaned child is the real process-lifetime issue.

---

## Verdict

The core audio path is sound in the happy case: cpal mono → 16k → Silero/KWS/
streaming ASR works, the resampler handles 44.1k, both KWS packs fire correctly,
and the streaming endpoint/flush logic terminates. The serious problems are
(F1) a real slice panic in wake-word matching that can kill the daemon, (F2)
no echo suppression plus a fragile 1 s self-speech guard that can execute
JARVIS's own reply or drop a real command, (F3) the `transcribe` diagnostic
rejecting 44.1k/24k and aliasing 48k, (F4) the unbounded mic queue plus leaked
stream (silent deafness on device loss, stale audio on stalls), and (F5) PID-only
TTS temp files racing under concurrent synthesis/playback. The command-side
issues (F6-F9: unbounded queue, stale app binding, "say hi" corruption, sticky
`acked`) are lower severity but affect correctness/UX. Fix F1, F2, F3, F4, and
F5 first; they are the ones that can crash, mis-execute, or silently stop the
assistant. The VAD 0.4 s splitting risk (F10) should be verified with a real
microphone and a multi-clause command before changing the tuning.