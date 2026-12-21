# JARVIS long-term roadmap (hobby project)

Vision: projector/wall JARVIS — voice + hand gestures + 3D HUD,
continuously learning, local-first Rust core, JS/Three.js face,
WiFi CSI ambient presence. Hobby rules: timebox, ship demos,
trade agent remains the main bet.

## Phase 0 — Reliability (Weeks 1-3, Hermes headless)
- Week 1: one Rust voice path, endpointing, captions on HUD,
  short commands, wake-prefix only, composition fixes.
- Week 2: anti-poisoning reflexes, one op schema, FunctionGemma
  fine-tune seed, real confirmation UX, context state.
- Week 3: truthful setup/doctor, pinned backends, web routing,
  verified execution, MCP hardening, tests/CI, LICENSE/README.
- Exit: voice commands ~75% end-to-end, p50 feedback <800ms.

## Phase 1 — Learning loop (Months 1-3)
- Log transcript+context+op+verified outcome; auto-labels;
  BYOK teacher relabel + prompt optimisation weekly, eval-gated.
- Exit: ~90% at 5k commands, ~95% at 10k.

## Phase 2 — Projector + gestures (Months 2-4)
- MediaPipe Hands in Rust pipeline, pinch/drag/rotate/flick,
  Three.js HUD over local WebSocket, corner projection mapping.
- Soft light facing user; calibration homography.
- Exit: 89% gesture success, <100ms hand-to-pixel, demo Reel.

## Phase 3 — Ambient (Months 4-6)
- 3x ESP32-S3 WiFi CSI presence/wake, walk-in greeting,
  Pepper's ghost desk orb, smart plugs (lights/fan).
- Exit: JARVIS wakes before you speak.

## Phase 4 — Polish toward ceiling (Months 6-12)
- Floor-lowering: mic, hotwords, richer context, clarify=success.
- Voice commands toward 97% (~30k commands), gestures ~94%.
- Optional: mesh scrim hologram layer, 2-projector wrap.

## Gap vs movie JARVIS (simulation 2026-12-19)
Overall capability parity ~59%; visitor-experience parity ~85%;
hard physical ceiling ~88-92% experience with projector+camera+WiFi.

Engineering gaps (closable): voice personality 85%, wake 95%,
hand-drag 90%, PC actions 90%, memory 75%, wit 80%.
Physical gaps (hard): mid-air walk-around hologram 15% (light
needs a surface/medium), hologram haptics 5% (no force in air),
never-mishears 70% (acoustics floor), big-reasoning speed 45%
(inference+network), sees-everywhere 40% (your sensors only),
controls house/suit 30% (actuators you install).
Fictional gaps (movie cheats): instant perfect knowledge 60%,
anticipates everything 50% — no real system, including frontier
models, does this; the film edits out latency and errors.

Maximum physically achievable: dark room, corner-mapped wall +
Pepper's ghost orb + WiFi wake + learned voice/gestures at
94-97% — a visitor feels ~90% of the movie. The last 10% is
physics, not effort. Stop there; spend remaining effort on
reliability and content, not chasing holograms.
