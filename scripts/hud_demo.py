"""Live HUD demo: starts the real Overlay (WS :9223 + rune-hud) and cycles states."""
import sys, threading, time
sys.path.insert(0, ".")
from ui.overlay import Overlay, State

ov = Overlay()
threading.Thread(target=ov.run, daemon=True).start()
time.sleep(4)  # WS server + HUD window up

seq = [
    (State.LISTENING, "Listening...", False),
    (State.THINKING, "Collecting context...", False),
    (State.EXECUTING, "web_click: Search button (opencli)", False),
    (State.EXECUTING, "desktop_type: hello into Notepad (agent-desktop)", False),
    (State.SPEAKING, "Vocalizing", False),
    (State.SUCCESS, "Done — clicked Search in brave", True),
    (State.ERROR, "web_click failed: element not found", False),
    (State.TEACHING, "Teach step 3/8: click -> Save", False),
    (State.IDLE, "SYSTEM READY", False),
]
for st, msg, fs in seq:
    ov.set_state(st, msg, fs)
    print(f"HUD -> {st.name}: {msg}")
    time.sleep(3)

time.sleep(4)
ov.stop()
print("demo done")
