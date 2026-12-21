@echo off
start "" /b "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --headless=new --remote-debugging-port=9444 --remote-allow-origins=* --user-data-dir="C:\Users\cw_63\AppData\Local\jarvis\edge-cdp-test" "file:///c/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_fixture.html"
exit /b 0