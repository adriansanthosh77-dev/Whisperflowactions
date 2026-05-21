"""
Quick health check: imports, reflexes, event bus, workflow graph.
Run this to verify JARVIS core works without hardware.
"""
import sys, time, os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
os.environ["OLLAMA_BASE_URL"] = "http://localhost:99999"

t0 = time.time()

print(f"[{time.time()-t0:.1f}s] Loading core...")
from core.planner import Planner
from models.intent_schema import Context
from core.event_bus import get_event_bus
from core.workflow_graph import WorkflowGraph, WorkflowNode
print(f"[{time.time()-t0:.1f}s] All imports OK")

# Test reflexes
planner = Planner()
ctx = Context()
reflexes = [
    ("volume up", "pc_action"),
    ("open youtube", "pc_action"),
    ("search python", "browser_action"),
    ("minimize", "pc_action"),
    ("lock pc", "pc_action"),
    ("type hello", "pc_action"),
    ("night light", "pc_action"),
    ("close tab", "pc_action"),
    ("what time is it", "pc_action"),
    ("screenshot", "pc_action"),
    ("mute", "pc_action"),
    ("scroll down", "pc_action"),
    ("check battery", "pc_action"),
    ("switch to discord", "pc_action"),
    ("focus mode", "pc_action"),
]

print(f"[{time.time()-t0:.1f}s] Testing {len(reflexes)} reflexes...")
ok = 0
fail = 0
for cmd, expected in reflexes:
    t1 = time.time()
    results = list(planner.plan(cmd, ctx))
    elapsed = time.time() - t1
    if results and results[0].intent:
        actual = results[0].intent.value
        if actual == expected:
            status = "OK"
            ok += 1
        else:
            status = f"MISMATCH (expected {expected})"
            fail += 1
    else:
        status = "NO MATCH"
        fail += 1
    if status == "OK":
        print(f"  OK {cmd:30} -> {actual:<20} ({elapsed*1000:.2f}ms)")
    else:
        print(f"  FAIL {cmd:30} -> {status}")

# Test event bus
eb = get_event_bus()
events = []
eb.on("ping", lambda: events.append(True))
eb.emit("ping")
assert len(events) == 1, "EventBus didn't fire"
print(f"[{time.time()-t0:.1f}s] EventBus: OK")

# Test workflow graph
g = WorkflowGraph()
g.add_node(WorkflowNode(step_id="a", intent=reflexes[0][0]))
g.add_node(WorkflowNode(step_id="b", intent=reflexes[1][0], depends_on=["a"]))
assert len(g.get_ready_nodes()) == 1
g.mark_completed("a", True)
assert g.get_ready_nodes()[0].step_id == "b"
# Test skipped deps
g2 = WorkflowGraph()
g2.add_node(WorkflowNode(step_id="x", intent="", depends_on=[], on_failure="skip"))
g2.add_node(WorkflowNode(step_id="y", intent="", depends_on=["x"]))
g2.mark_completed("x", False)
assert g2.nodes["x"].status == "skipped"
assert g2.get_ready_nodes()[0].step_id == "y"
print(f"[{time.time()-t0:.1f}s] WorkflowGraph: OK")

print()
ok = len(reflexes) - fail
print(f"RESULTS: {ok}/{len(reflexes)} reflexes pass | {fail} fail | {time.time()-t0:.1f}s total")
print("HEALTH: OK" if fail == 0 else "HEALTH: ISSUES")
