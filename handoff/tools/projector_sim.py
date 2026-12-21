#!/usr/bin/env python3
"""100k projector-JARVIS interactions: camera hands + voice + WiFi presence.
Assumed per-stage failure rates (good light, calibrated) vs bad conditions."""
import random
random.seed(7)
# task, weight, stages fail% [detect, track, gesture-classify, map-to-object, render/verify]
tasks=[
 ("point/select panel",   .22,[.01,.02,.03,.02,.005]),
 ("pinch grab + drag",    .20,[.01,.03,.05,.03,.005]),
 ("two-hand rotate 3D",   .14,[.02,.04,.06,.03,.01]),
 ("pinch zoom/scale",     .10,[.01,.03,.05,.02,.005]),
 ("flick throw/dismiss",  .10,[.01,.02,.04,.02,.005]),
 ("open palm stop/pause", .06,[.01,.02,.02,.01,.005]),
 ("voice+gesture combo",  .12,[.01,.03,.05,.04,.01]),  # +voice context bind
 ("walk-in wake (WiFi)",  .06,[.03,.02,.02,.01,.005]),
]
def run(scale=1.0,label=""):
    ok=0; per={}
    for _ in range(100000):
        t=random.choices(tasks,[x[1] for x in tasks])[0]
        good=all(random.random()>min(f*scale,.95) for f in t[2])
        per.setdefault(t[0],[0,0]); per[t[0]][1]+=1; per[t[0]][0]+=good; ok+=good
    print(f"\n{label}: {ok}/100000 = {ok/1000:.1f}% success")
    for k,(g,n) in sorted(per.items(),key=lambda x:x[1][0]/x[1][1]):
        print(f"  {k:22} {g/n*100:5.1f}%")
    return ok/1000
run(1.0,"GOOD light, calibrated, 1 person, 1.5-3m")
run(2.2,"BAD light / backlit / far / cluttered")
run(0.55,"TUNED: smoothing+prediction+personal gesture training (3mo)")
print("\nLatency budget: camera 33ms frame + MediaPipe ~15-30ms CPU + Rust map <2ms")
print("+ WebSocket <5ms + Three.js render 16ms = ~70-90ms hand-to-pixel (feels instant <100ms)")
print("WiFi wake: ~300-800ms presence, fine for wake, useless for fingers")
print("FPS: MediaPipe Hands ~30-60fps CPU 720p; HUD 60fps; voice 450-900ms parallel")
