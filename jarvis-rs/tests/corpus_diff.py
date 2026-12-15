#!/usr/bin/env python3
"""Diff the voice-command corpus against `jarvis --plan-file` output.

Corpus format (tests/voice_commands.txt):
    phrase<TAB>expected_operation
`#` comments/blanks are skipped. expected may be "*" (any non-empty plan)
or a pipe-separated sequence, e.g. "launch_app|wait|type".

Usage:
    python tests/corpus_diff.py                     # LLM disabled (deterministic)
    python tests/corpus_diff.py --llm               # include the Ollama tier (slow)
    python tests/corpus_diff.py --strict             # exit 1 on any mismatch

This is a plan-only test. It does not execute commands, so it is safe to run
over the whole corpus. A pass is not proof of live ASR/wake/execution.
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CORPUS = ROOT / "tests" / "voice_commands.txt"
DEFAULT_BIN = ROOT / "target" / "release" / "jarvis.exe"


def read_corpus(path: Path) -> list[tuple[str, str]]:
    rows: list[tuple[str, str]] = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        phrase = parts[0].strip()
        expected = parts[1].strip() if len(parts) > 1 else "*"
        if phrase:
            rows.append((phrase, expected))
    return rows


def run_planner(binary: Path, corpus: Path, use_llm: bool, timeout: int) -> dict[str, tuple[str, str]]:
    env = os.environ.copy()
    if not use_llm:
        env["JARVIS_NO_LLM"] = "1"
    proc = subprocess.run(
        [str(binary), "--plan-file", str(corpus)],
        capture_output=True,
        text=True,
        env=env,
        timeout=timeout,
    )
    if proc.returncode != 0:
        raise SystemExit(f"planner failed ({proc.returncode}): {proc.stderr[:2000]}")
    actual: dict[str, tuple[str, str]] = {}
    for line in proc.stdout.splitlines():
        if "\t" not in line:
            continue
        phrase, tier, ops = line.split("\t", 2)
        actual[phrase.strip()] = (tier.strip(), ops.strip())
    return actual


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", type=Path, default=DEFAULT_CORPUS)
    ap.add_argument("--binary", type=Path, default=DEFAULT_BIN)
    ap.add_argument("--llm", action="store_true", help="include the Ollama tier (slow)")
    ap.add_argument("--strict", action="store_true", help="exit 1 on any mismatch")
    ap.add_argument("--timeout", type=int, default=600, help="planner subprocess timeout seconds")
    args = ap.parse_args()

    rows = read_corpus(args.corpus)
    actual = run_planner(args.binary, args.corpus, args.llm, args.timeout)
    missing = [phrase for phrase, _ in rows if phrase not in actual]
    failures: list[tuple[str, str, str, str]] = []
    passes = 0
    for phrase, expected in rows:
        if phrase not in actual:
            failures.append((phrase, expected, "(missing)", ""))
            continue
        tier, got = actual[phrase]
        ok = expected == "*" or got == expected
        if ok:
            passes += 1
        else:
            failures.append((phrase, expected, tier, got))

    total = len(rows)
    print(f"corpus: {args.corpus}")
    print(f"planner: {args.binary} ({'LLM' if args.llm else 'no-LLM'} tier)")
    print(f"rows: {total}  pass: {passes}  fail: {len(failures)}  missing output: {len(missing)}")
    if missing:
        print("\nMissing from planner output:")
        for phrase in missing[:50]:
            print(f"  MISSING\t{phrase}")
    if failures:
        print("\nMismatches (phrase / expected / tier / actual):")
        for phrase, expected, tier, got in failures[:100]:
            print(f"  FAIL\t{phrase}\texpected={expected}\ttier={tier}\tactual={got}")
        if len(failures) > 100:
            print(f"  ... and {len(failures) - 100} more")
    if args.strict and (failures or missing):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())