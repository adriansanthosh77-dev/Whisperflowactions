#!/usr/bin/env python3
"""Human-usage session simulation for JARVIS.

Replays a realistic voice-assistant session — greetings, disfluencies,
mishears, compound commands, follow-ups, edge cases — through the real
planner (`--plan-file`, deterministic tiers) and flags every place a
normal human phrasing breaks.

Each entry: (utterance, expected_ops_or_"*", note)
expected "*" = any non-empty, non-teach_prompt plan is acceptable.

Writes logs/session_sim_report.txt. Usage: python tools/session_sim.py
"""

from __future__ import annotations

import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / "release" / "jarvis.exe"
REPORT = ROOT / "logs" / "session_sim_report.txt"

SESSION = [
    # ── openers / social ──
    ("hey jarvis", "*", "bare wake — should arm, not plan"),
    ("what can you do", "*", "capability question"),
    ("tell me a joke", "*", "chat"),
    ("thanks", "*", "social"),
    ("who are you", "*", "identity"),
    # ── info queries ──
    ("what time is it", "get_current_time", ""),
    ("can you tell me the time", "get_current_time", "polite phrasing"),
    ("what's the date today", "get_current_date", ""),
    ("how much battery do I have", "get_battery_status", "natural phrasing"),
    ("what's my ip address", "get_ip_address", ""),
    ("screen resolution", "get_screen_resolution", ""),
    ("how's my computer doing", "get_system_health", "natural phrasing"),
    ("who am I logged in as", "get_current_user", ""),
    ("what's the weather", "*", "chat or web"),
    ("check the news", "*", ""),
    # ── apps ──
    ("open notepad", "launch_app", ""),
    ("open note pad", "launch_app", "ASR split spelling"),
    ("open the calculator", "launch_app", ""),
    ("launch spotify", "launch_app", ""),
    ("open youtube", "launch_app", ""),
    ("open gmail", "launch_app", ""),
    ("close notepad", "close_app", ""),
    ("quit chrome", "close_app", "natural phrasing"),
    ("open task manager", "open_task_manager", ""),
    # ── media / system ──
    ("volume up", "volume_up", ""),
    ("turn it up", "*", "context-dependent pronoun"),
    ("mute", "mute", ""),
    ("unmute", "unmute", ""),
    ("next track", "media_next", ""),
    ("pause the music", "media_play_pause", ""),
    ("take a screenshot", "screenshot", ""),
    ("lock my pc", "lock_pc", ""),
    ("empty the recycle bin", "empty_recycle_bin", ""),
    # ── browser ──
    ("new tab", "web_tab", ""),
    ("next tab", "next_tab", ""),
    ("go to the next tab", "next_tab", "misroute regression"),
    ("previous tab", "prev_tab", ""),
    ("close this tab", "close_tab", ""),
    ("go back", "web_back", ""),
    ("reload the page", "web_reload", ""),
    ("scroll down", "scroll_down", ""),
    ("go to the bottom", "go_to_bottom", ""),
    ("search for cheap flights", "web_task", ""),
    ("google rust async", "web_task", ""),
    ("open youtube and search for lofi", "web_task", "site search"),
    ("go to github", "launch_app", "site shortcut"),
    # ── composed ──
    ("open notepad and type hello world", "launch_app|wait|type", "compose"),
    ("open calculator and multiply 12 by 8", "launch_app|wait|web_task", "compose+arith"),
    ("open two tabs", "new_tab", "number words"),
    ("open 3 tabs", "new_tab", "digits"),
    # ── timers / reminders ──
    ("set a timer for 5 minutes", "reminder", ""),
    ("timer for two minutes", "reminder", "number word"),
    ("remind me in 10 minutes to call mom", "reminder", ""),
    ("remind me tomorrow to buy milk", "*", "relative date"),
    # ── dictation / typing ──
    ("type hello world", "type", ""),
    ("dictate this is a test", "*", "dictation"),
    ("write a email to my boss", "*", "was regression"),
    # ── disfluency / noise ──
    ("um", "*", "filler — should not crash"),
    ("uh what time is it", "*", "leading filler"),
    ("like open notepad", "*", "filler mid-phrase"),
    ("yeah", "*", "short ack"),
    ("stop", "*", "stop command"),
    ("cancel", "*", "cancel"),
    ("never mind", "*", "abort"),
    ("asdfghjkl", "*", "gibberish"),
    ("what is 20 percent of 50", "web_task", "math"),
    ("multiply 12 by 8", "web_task", "arith rule"),
    ("what is the meaning of life", "*", "chat/philosophy"),
    ("jarvis", "*", "wake word alone in text"),
    ("hey jarvis open notepad", "launch_app", "wake prefix in text"),
]

TEACH = "teach_prompt"


def main() -> int:
    lines: list[str] = []
    out = lines.append
    out("=" * 74)
    out("JARVIS HUMAN-USAGE SESSION SIMULATION")
    out(f"binary: {BIN}")
    out(f"time:   {time.strftime('%Y-%m-%d %H:%M:%S')}")
    out(f"utterances: {len(SESSION)}")
    out("=" * 74)

    corpus = ROOT / "logs" / "session_corpus.txt"
    corpus.write_text("\n".join(u for u, _, _ in SESSION) + "\n")
    t0 = time.time()
    p = subprocess.run(
        [str(BIN), "--plan-file", str(corpus)],
        capture_output=True, text=True, timeout=600, cwd=ROOT,
        env={**__import__("os").environ, "JARVIS_NO_LLM": "1"},
    )
    total_dt = time.time() - t0
    results = {}
    for line in p.stdout.splitlines():
        parts = line.split("\t")
        if len(parts) >= 3:
            results[parts[0]] = (parts[1], parts[2])

    npass = nfail = nsoft = 0
    tier_count: dict[str, int] = {}
    fails: list[str] = []
    for utterance, expect, note in SESSION:
        tier, ops = results.get(utterance, ("?", "(missing)"))
        tier_count[tier] = tier_count.get(tier, 0) + 1
        op_list = ops.split("|") if ops != "(none)" else []
        teach = TEACH in ops
        empty = ops == "(none)"

        if expect == "*":
            # acceptable unless empty or teach_prompt on a real command
            ok = not empty and not teach
            soft = teach  # teach_prompt on '*' is a soft fail (missed intent)
        else:
            ok = not empty and not teach and any(
                e in op_list for e in expect.split("|")
            )
            soft = False

        if ok:
            npass += 1
        elif soft:
            nsoft += 1
            fails.append(f"SOFT {utterance!r} -> {ops} ({note})")
        else:
            nfail += 1
            fails.append(f"FAIL {utterance!r} -> {ops} expected~{expect} ({note})")

        mark = "ok  " if ok else ("soft" if soft else "FAIL")
        out(f"[{mark}] {utterance!r:52} tier={tier:8} ops={ops}")

    out("")
    out(f"passed {npass}/{len(SESSION)}  soft-miss {nsoft}  hard-fail {nfail}")
    out(f"tier distribution: {tier_count}")
    out(f"total wall time: {total_dt:.1f}s ({total_dt/len(SESSION)*1000:.0f}ms/utterance, incl. cold embedder)")
    out("")
    if fails:
        out("BREAK POINTS:")
        for f in fails:
            out(f"  {f}")
    else:
        out("no break points — every utterance produced a usable plan")

    report = "\n".join(lines)
    REPORT.write_text(report + "\n")
    print(report)
    print(f"\nreport -> {REPORT}")
    return 1 if nfail else 0


if __name__ == "__main__":
    sys.exit(main())
