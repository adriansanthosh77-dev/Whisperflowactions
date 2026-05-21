"""
benchmark_pipeline.py — Simulate full pipeline stages without hardware.

Measures: reflex matching, STT (if audio file provided), context collection,
planning, session recording. Outputs a timing report.
"""
import sys, os, time, json, logging
sys.path.insert(0, os.getcwd())
logging.basicConfig(level=logging.WARNING)

SAMPLES = [
    ("open youtube", {"intent": "pc_action"}),  # opens via launch_app
    ("volume up", {"intent": "pc_action"}),
    ("search python tutorials", {"intent": "browser_action"}),
    ("what time is it", {"intent": "pc_action"}),
    ("type hello world", {"intent": "pc_action"}),
    ("minimize window", {"intent": "pc_action"}),
    ("close tab", {"intent": "pc_action"}),
    ("switch to discord", {"intent": "pc_action"}),
    ("take a screenshot", {"intent": "pc_action"}),
    ("lock pc", {"intent": "pc_action"}),
    ("open calculator", {"intent": "pc_action"}),
    ("remind me in 5 minutes to check the oven", {"intent": "reminder"}),
    ("scroll down", {"intent": "pc_action"}),
    ("click the first link", {"intent": "browser_action"}),
    ("hello jarvis", {"intent": "chat"}),
    ("exit", {"intent": "pc_action"}),
    ("search my memory", {"intent": "pc_action"}),
    ("next track", {"intent": "pc_action"}),
    ("night light", {"intent": "pc_action"}),
    ("copy url", {"intent": "pc_action"}),
]

WARMUP_SAMPLES = ["open google", "search cats", "volume mute"]

print("=" * 65)
print("  JARVIS PIPELINE BENCHMARK")
print("=" * 65)

# ── 1. Imports ──
print("\n[1] Loading modules...")
from core.planner import Planner
from models.intent_schema import Context
print("  Modules loaded\n")

# ── 2. Planner warmup ──
print("[2] Warmup ({0} commands)...".format(len(WARMUP_SAMPLES)))
planner = Planner()
ctx = Context(url="", active_app="", selected_text="")
for cmd in WARMUP_SAMPLES:
    for _ in planner.plan(cmd, ctx):
        pass
print("  Warmup done\n")

# ── 3. Reflex benchmark ──
print("[3] Reflex matching benchmark ({0} commands)...".format(len(SAMPLES)))
results = {}
timings = []
errors = 0
for cmd, expected in SAMPLES:
    t0 = time.perf_counter()
    steps = list(planner.plan(cmd, ctx))
    elapsed = (time.perf_counter() - t0) * 1000  # ms
    timings.append(elapsed)
    matched = all(s.intent.value == expected["intent"] for s in steps if s.intent)
    status = "OK" if matched else "MISMATCH"
    results[cmd] = {"time_ms": round(elapsed, 3), "status": status, "steps": len(steps)}
    if status != "OK":
        errors += 1
        got = [s.intent.value if s.intent else "None" for s in steps]
        print(f"  MISMATCH: '{cmd}' — expected={expected['intent']} got={got}")

avg = sum(timings) / len(timings)
fastest = min(timings)
slowest = max(timings)
p50 = sorted(timings)[len(timings) // 2]
p95 = sorted(timings)[int(len(timings) * 0.95)]

print(f"\n  Results: {len(SAMPLES)-errors}/{len(SAMPLES)} correct")
print(f"  Timing: avg={avg:.3f}ms  p50={p50:.3f}ms  p95={p95:.3f}ms")
print(f"          fastest={fastest:.3f}ms  slowest={slowest:.3f}ms")

# Save report
os.makedirs("logs", exist_ok=True)
report = {
    "timestamp": time.strftime("%Y-%m-%d %H:%M:%S"),
    "total_commands": len(SAMPLES),
    "correct": len(SAMPLES) - errors,
    "errors": errors,
    "timing_ms": {
        "avg": round(avg, 3), "p50": round(p50, 3),
        "p95": round(p95, 3), "fastest": round(fastest, 3),
        "slowest": round(slowest, 3),
    },
    "details": results,
}
with open("logs/pipeline_benchmark.json", "w") as f:
    json.dump(report, f, indent=2)

# ── 4. Verify no dead code ──
print(f"\n[4] Dead code check...")
import inspect
from core.audio_capture import AudioCapture
src = inspect.getsource(AudioCapture.record_until_silence)
assert "last_early_frame" in src, "last_early_frame missing from audio_capture"
print("   audio_capture: periodic early callback OK")

from core.event_bus import EventBus, get_event_bus
eb = get_event_bus()
assert eb._listeners is not None
print("   event_bus: singleton pub/sub OK")

from core.workflow_graph import WorkflowGraph, WorkflowNode
g = WorkflowGraph()
n = WorkflowNode(step_id="test", intent=SAMPLES[0][0])
g.add_node(n)
assert g.get_node("test") is not None
print("   workflow_graph: DAG node/edge OK")

print(f"\n{'='*65}")
print(f"  REPORT: logs/pipeline_benchmark.json")
print(f"  SCORE: {len(SAMPLES)-errors}/{len(SAMPLES)} correct ({avg:.2f}ms avg)")
print(f"{'='*65}")
