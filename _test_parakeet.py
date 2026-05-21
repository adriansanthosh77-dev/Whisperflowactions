"""
Quick Parakeet diagnostic: record 2s of audio, run through Parakeet.
"""
import sounddevice as sd
import numpy as np
import io
import wave
import time
import os
import sys

os.environ["STT_PROVIDER"] = "parakeet"

sr = 16000

# List devices
devices = sd.query_devices()
for i, d in enumerate(devices):
    if d["max_input_channels"] > 0:
        print(f"  {i}: {d['name']} (ch={d['max_input_channels']}, sr={d['default_samplerate']})")

# Record
print("Recording 2s from default input... SPEAK NOW!")
recording = sd.rec(int(2 * sr), samplerate=sr, channels=1, dtype="int16")
sd.wait()
peak = int(np.max(np.abs(recording)))
print(f"Recorded: {len(recording)} samples, peak={peak}")

if peak < 1000:
    print("Audio too quiet. Trying alternative device...")
    for i, d in enumerate(devices):
        if d["max_input_channels"] > 0 and "microphone" in d["name"].lower():
            print(f"  Trying device {i}: {d['name']}")
            try:
                recording = sd.rec(int(2 * sr), samplerate=int(d["default_samplerate"]), channels=1, dtype="int16", device=i)
                sd.wait()
                peak = int(np.max(np.abs(recording)))
                print(f"  Got: peak={peak}")
                if peak > 1000:
                    break
            except Exception as e:
                print(f"  Failed: {e}")

if peak < 1000:
    print("Could not get loud enough audio. Generate test tone instead.")
    t = np.linspace(0, 2, sr * 2, False)
    recording = (np.sin(2 * np.pi * 300 * t) * 5000 +
                 np.sin(2 * np.pi * 450 * t) * 3000 +
                 np.random.randn(sr * 2) * 200).astype(np.int16)
    recording = np.clip(recording, -32767, 32767)
    peak = int(np.max(np.abs(recording)))
    print(f"Generated test tone: peak={peak}")

# Save WAV
buf = io.BytesIO()
with wave.open(buf, "wb") as wf:
    wf.setnchannels(1)
    wf.setsampwidth(2)
    wf.setframerate(sr)
    wf.writeframes(recording.tobytes())
wav_bytes = buf.getvalue()

# Load Parakeet
sys.path.insert(0, ".")
from core.stt_parakeet import get_parakeet_stt, preprocess_audio, trim_silence

print("Loading Parakeet...")
t0 = time.time()
pk = get_parakeet_stt(lazy=False)
print(f"Loaded in {time.time()-t0:.1f}s, loaded={pk.is_loaded()}")
print(f"Health: {pk.health()}")

if not pk.is_loaded():
    print(f"Load error: {pk._load_error}")
    sys.exit(1)

# Test 1: processed audio (as stt_engine does)
wav_proc = preprocess_audio(wav_bytes)
wav_trim, speech_dur = trim_silence(wav_proc)
print(f"\nProcessed audio: dur={speech_dur:.2f}s, len={len(wav_trim)} bytes")

t0 = time.time()
result = pk.transcribe(wav_trim, audio_duration=speech_dur)
elapsed = time.time() - t0
print(f"Result: {result}, time={elapsed:.2f}s")

# Test 2: raw wav
t0 = time.time()
result = pk.transcribe(wav_bytes, audio_duration=2.0)
elapsed = time.time() - t0
print(f"Raw WAV: {result}, time={elapsed:.2f}s")

# Test 3: raw float32 numpy array directly
audio_float = recording.astype(np.float32) / 32768.0
t0 = time.time()
text = pk._model.recognize(audio_float, sample_rate=sr)
elapsed = time.time() - t0
print(f"Direct float32: {text!r}, time={elapsed:.2f}s")

# Test 4: chunked at different lengths
print("\n--- Duration sweep ---")
for dur_test in [0.3, 0.5, 0.8, 1.0, 1.5, 2.0]:
    end = int(dur_test * sr)
    chunk = recording[:end]
    chunk_int = chunk  # already int16
    buf2 = io.BytesIO()
    with wave.open(buf2, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(chunk_int.tobytes())
    chunk_wav = buf2.getvalue()
    
    wav_proc2 = preprocess_audio(chunk_wav)
    wav_trim2, speech_dur2 = trim_silence(wav_proc2)
    
    t0 = time.time()
    r = pk.transcribe(wav_trim2, audio_duration=speech_dur2)
    elapsed = time.time() - t0
    print(f"  dur={dur_test:.1f}s speech={speech_dur2:.2f}s: {r} ({elapsed:.2f}s)")
