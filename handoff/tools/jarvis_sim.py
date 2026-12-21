#!/usr/bin/env python3
"""Full JARVIS lifecycle simulation: current -> proposed -> learning
-> prompt optimisation -> floor lowering. 100k commands, 12 categories,
7 architecture sections. Failure probs are dissection-based assumptions,
NOT measurements; replace with real logs to calibrate."""
import random, math, statistics
random.seed(42)
cats=[("open/close app/site",.22,621),("tabs/windows",.10,650),("volume/media",.10,451),
("search/web",.10,900),("pronoun/context",.08,780),("composed multi-step",.08,1130),
("type/dictate",.06,800),("question/info",.08,680),("chat negative",.06,600),
("big coding/install",.05,900),("big general/research",.03,1230),("risky/destructive",.02,730)]
secs=["endpoint","asr","planner","context","exec","verify","tts"]
current=[.12,.09,.18,.30,.08,.09,.03]
proposed=[.03,.05,.04,.08,.04,.02,.02]
floor=[.003,.006,.004,.008,.004,.0015,.002]
def run100k(fails):
    ok=0; lat=[]; secfail=[0]*7
    weights=[c[1] for c in cats]
    for _ in range(100000):
        c=random.choices(cats,weights)[0]
        bad=False
        for i,f in enumerate(fails):
            if random.random()<f: secfail[i]+=1; bad=True
        if not bad: ok+=1
        lat.append(c[2]*random.uniform(.8,1.4))
    lat.sort()
    return ok,lat[50000],lat[95000],secfail
for name,f in [("CURRENT",current),("PROPOSED FIXES",proposed)]:
    ok,p50,p95,sf=run100k(f)
    print(f"{name}: {ok}/100000 = {ok/1000:.1f}%  p50 {p50:.0f}ms p95 {p95:.0f}ms")
    for s,n in sorted(zip(secs,sf),key=lambda x:-x[1]): print(f"  {s:9} {n:6} ({n/1000:.1f}%)")
def succ(fs):
    s=1
    for f in fs: s*=1-f
    return s*100
print("\nLIFECYCLE (150 cmds/day, teacher relabel + prompt optimisation):")
start=[.03,.05,.04,.08,.04,.02,.02]
for cmds in [0,1000,5000,10000,20000,30000,50000,100000]:
    wk=cmds/1050; ks=[.20,.20,.36,.36,.20,.20,.20]
    fs=[fl+(s-fl)*math.exp(-k*wk) for s,fl,k in zip(start,floor,ks)]
    print(f"  after {cmds:6} cmds (~{wk:5.1f} wks): {succ(fs):5.2f}%")
print(f"\nCeiling (lowered floors): {succ(floor):.2f}%")
print("Latency (proposed budgets; current serial pipeline p50 ~2746ms p95 ~3862ms from earlier run): reflex ~450ms, SLM ~700-900ms, big-task ack ~900ms async")
print("Reply policy: 10 speech events vs 27 chatty (9 scenarios)")
print("RAM resident ~2.0GB / 8GB. Skydive simple-action floor ~1.5-3s + allowance")
