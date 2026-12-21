#!/usr/bin/env bash
set -u
cd "/c/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs"
export JARVIS_WEB_BACKEND=cdp JARVIS_CDP_PORT=9444
J=./target/release/jarvis
FIX="file:///C:/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_fixture.html"
run_nl() {
  echo "===== $1"
  "$J" "$1" 2>&1 | head -30
  echo "exit=${PIPESTATUS[0]}"
}
"$J" --op '{"operation":"web_navigate","url":"'"$FIX"'"}' >/dev/null 2>&1
"$J" --op '{"operation":"web_eval","js":"document.getElementById(\"name\").value=\"\"; document.getElementById(\"email\").value=\"\"; document.getElementById(\"country\").value=\"Choose\"; document.getElementById(\"remember\").checked=false; document.getElementById(\"out\").textContent=\"\";"}' >/dev/null 2>&1
run_nl 'type "Hello from JARVIS" in the Name field'
run_nl 'type "me@example.com" in the Email field'
run_nl 'set Country to CA'
run_nl 'check Remember'
run_nl 'click Submit'
run_nl 'read the page'
run_nl 'open a new tab'
run_nl 'switch to the second tab'
"$J" --op '{"operation":"web_eval","js":"document.title"}' 2>&1 | head -5
run_nl 'close the second tab'
run_nl 'switch to the first tab'
"$J" --op '{"operation":"web_navigate","url":"file:///C:/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_second.html"}' >/dev/null 2>&1
run_nl 'go back'
"$J" --op '{"operation":"web_eval","js":"document.title"}' 2>&1 | head -5
run_nl 'go forward'
"$J" --op '{"operation":"web_eval","js":"document.title"}' 2>&1 | head -5
run_nl 'reload the page'
run_nl 'screenshot the page'
run_nl 'search for cats and dogs'
run_nl 'open notepad and type hello from compose'