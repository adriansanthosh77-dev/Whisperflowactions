#!/usr/bin/env python3
"""End-to-end offline simulation of the JARVIS voice pipeline.

Stages exercised against the real release binary:
  1. PLAN    — `jarvis --plan-file` over a representative phrase set
               (deterministic tiers; JARVIS_NO_LLM=1 for reproducibility)
  2. EXEC    — `jarvis --op` on read-only ops only (no windows, no typing)
  3. TTS     — `jarvis tts supertonic` muted (JARVIS_TTS_MUTE=1) + dumped;
               measures synth latency and WAV size per reply string
  4. ASR/KWS — `jarvis transcribe` / `wake-test` on synthetic speech wavs
               generated via System.Speech (live_segments/syn_*.wav)

Writes logs/e2e_sim_report.txt and prints the same to stdout.
Usage: python tools/e2e_sim.py [--skip-asr]
"""

from __future__ import annotations

import json
import os
import re
import struct
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / "release" / "jarvis.exe"
LOGS = ROOT / "logs"
LOGS.mkdir(exist_ok=True)
REPORT = LOGS / "e2e_sim_report.txt"

# phrase -> expected op substring ("*" = any non-empty plan)
PHRASES = [
    ("what time is it", "get_current_time"),
    ("what day is it", "get_current_date"),
    ("open notepad", "launch_app"),
    ("open note pad", "launch_app"),
    ("open calculator", "launch_app"),
    ("open youtube", "launch_app"),
    ("play some music", "media_play_pause"),
    ("volume up", "volume_up"),
    ("mute", "mute"),
    ("search for rust programming", "web_task"),
    ("set a timer for 5 minutes", "*"),
    ("take a screenshot", "screenshot"),
    ("what is my battery status", "get_battery_status"),
    ("how much storage is left", "*"),
    ("tell me a joke", "*"),
    ("open notepad and type hello world", "launch_app|wait|type"),
    ("close notepad", "close_app"),
    ("go to the next tab", "next_tab"),
    ("scroll down", "scroll_down"),
    ("check the weather", "*"),
    ("open task manager", "open_task_manager"),
    ("empty the recycle bin", "empty_recycle_bin"),
    ("multiply 12 by 8", "web_task"),
    ("asdfqwerty nonsense phrase", "*"),
]

# Read-only executor probes — safe to run unattended.
EXEC_OPS = [
    ("get_current_time", "{}"),
    ("get_current_date", "{}"),
    ("get_battery_status", "{}"),
    ("get_ip_address", "{}"),
    ("get_screen_resolution", "{}"),
    ("get_system_health", "{}"),
    ("get_current_user", "{}"),
]

TTS_LINES = [
    "It's 5:16 PM.",
    "Today is Monday, December 21, 2026.",
    "Battery is at 100%.",
    "Opening notepad.",
    "Done.",
]

ASR_WAVS = ["syn_wake", "syn_cmd", "syn_full"]


def run(cmd: list[str], env: dict | None = None, timeout: int = 120) -> tuple[int, str, str, float]:
    t0 = time.time()
    e = os.environ.copy()
    if env:
        e.update(env)
    p = subprocess.run(
        cmd, capture_output=True, text=True, timeout=timeout, env=e, cwd=ROOT
    )
    return p.returncode, p.stdout, p.stderr, time.time() - t0


def wav_seconds(path: Path) -> float:
    try:
        with open(path, "rb") as f:
            data = f.read()
        # find 'fmt ' chunk for byte rate; fall back to data-size estimate
        i = data.find(b"fmt ")
        if i >= 0:
            byte_rate = struct.unpack("<I", data[i + 12 : i + 16])[0]
            j = data.find(b"data")
            size = struct.unpack("<I", data[j + 4 : j + 8])[0]
            if byte_rate:
                return size / byte_rate
    except Exception:
        pass
    return 0.0


def main() -> int:
    skip_asr = "--skip-asr" in sys.argv
    lines: list[str] = []
    out = lines.append

    out("=" * 72)
    out("JARVIS E2E SIMULATION")
    out(f"binary: {BIN}")
    out(f"time:   {time.strftime('%Y-%m-%d %H:%M:%S')}")
    out("=" * 72)

    # ── Stage 1: PLAN ────────────────────────────────────────────────
    out("\n[1] PLANNER — --plan-file (JARVIS_NO_LLM=1, deterministic tiers)")
    corpus = LOGS / "e2e_corpus.txt"
    corpus.write_text("\n".join(p for p, _ in PHRASES) + "\n")
    rc, so, se, dt = run(
        [str(BIN), "--plan-file", str(corpus)],
        env={"JARVIS_NO_LLM": "1"},
        timeout=600,
    )
    results = {}
    for line in so.splitlines():
        parts = line.split("\t")
        if len(parts) >= 3:
            results[parts[0]] = (parts[1], parts[2])
    npass = nfail = 0
    for phrase, expect in PHRASES:
        tier, ops = results.get(phrase, ("?", "(missing)"))
        ok = ops != "(none)" and (
            expect == "*" or any(e in ops.split("|") for e in expect.split("|"))
        )
        npass += ok
        nfail += not ok
        flag = "ok " if ok else "FAIL"
        out(f"  [{flag}] {phrase!r:55} tier={tier:8} ops={ops}")
    out(f"  plan: {npass}/{len(PHRASES)} pass in {dt:.1f}s")

    # ── Stage 2: EXEC (read-only ops) ────────────────────────────────
    out("\n[2] EXECUTOR — --op read-only probes")
    nexe = nok = 0
    for op, args in EXEC_OPS:
        payload = json.dumps({"operation": op, **json.loads(args)})
        rc, so, se, dt = run([str(BIN), "--op", payload], timeout=60)
        good = rc == 0 and so.strip() and "ERROR" not in so
        nok += good
        nexe += 1
        msg = so.strip().splitlines()[0] if so.strip() else (se.strip()[:80] or "no output")
        out(f"  [{'ok ' if good else 'FAIL'}] {op:24} {dt:5.1f}s  {msg[:90]}")
    out(f"  exec: {nok}/{nexe} pass")

    # ── Stage 3: TTS ─────────────────────────────────────────────────
    out("\n[3] TTS — supertonic synth (muted, dumped)")
    dump_dir = LOGS / "tts_sim"
    dump_dir.mkdir(exist_ok=True)
    ntot = 0
    for i, text in enumerate(TTS_LINES):
        dump = dump_dir / f"line_{i}.wav"
        env = {
            "JARVIS_TTS_MUTE": "1",
            "JARVIS_TTS_DUMP": str(dump),
            "JARVIS_TTS_TIMING": "1",
        }
        rc, so, se, dt = run(
            [str(BIN), "tts", "supertonic", text], env=env, timeout=180
        )
        size = dump.stat().st_size if dump.exists() else 0
        secs = wav_seconds(dump) if dump.exists() else 0.0
        rtf = dt / secs if secs else 0.0
        ntot += rc == 0 and size > 1000
        detail = se.strip().splitlines()[-1] if se.strip() else ""
        out(
            f"  [{'ok ' if rc == 0 and size > 1000 else 'FAIL'}] {text!r:45} "
            f"{secs:4.2f}s audio  gen {dt:5.1f}s  wav {size:>7}B  {detail[:60]}"
        )
    out(f"  tts: {ntot}/{len(TTS_LINES)} synthesized")

    # ── Stage 4: ASR + KWS on synthetic speech ───────────────────────
    if not skip_asr:
        out("\n[4] ASR/KWS — transcribe + wake-test on System.Speech wavs")
        for name in ASR_WAVS:
            wav = ROOT / "live_segments" / f"{name}.wav"
            if not wav.exists():
                out(f"  [skip] {name}.wav missing")
                continue
            rc1, so1, _, dt1 = run([str(BIN), "transcribe", str(wav)], timeout=120)
            rc2, so2, _, dt2 = run([str(BIN), "wake-test", str(wav)], timeout=120)
            hits = re.search(r"(\d+) detection", so2 + "")
            hit_n = hits.group(1) if hits else "?"
            # wake-test prints detections to stderr
            _, _, se2, _ = run([str(BIN), "wake-test", str(wav)], timeout=120)
            m = re.search(r"(\d+) detection", se2)
            hit_n = m.group(1) if m else hit_n
            out(
                f"  {name:9} asr[{dt1:4.1f}s]={so1.strip()[:60]!r:64} "
                f"kws detections={hit_n}"
            )
    else:
        out("\n[4] ASR/KWS — skipped (--skip-asr)")

    out("\n" + "=" * 72)
    out("SIMULATION COMPLETE")
    out("=" * 72)
    report = "\n".join(lines)
    REPORT.write_text(report + "\n")
    print(report)
    print(f"\nreport -> {REPORT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
