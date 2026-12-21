#!/usr/bin/env bash
set -u
cd "/c/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs"
export JARVIS_WEB_BACKEND=cdp
export JARVIS_CDP_PORT=9444
J=./target/release/jarvis
FIX="file:///C:/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_fixture.html"
run() {
  echo "--- $1"
  "$J" --op "$1"
  echo "exit=$?"
}
run "{\"operation\":\"web_navigate\",\"url\":\"$FIX\"}"
run '{"operation":"web_state"}'
run '{"operation":"web_type","target":"Name","text":"jarvis cdp"}'
run '{"operation":"web_type","target":"Email","text":"me@example.com"}'
run '{"operation":"web_fill","target":"country","value":"CA"}'
run '{"operation":"web_check","target":"remember"}'
run '{"operation":"web_click","target":"Submit"}'
run '{"operation":"web_extract"}'
run '{"operation":"web_eval","js":"document.getElementById(\"out\").textContent"}'
run '{"operation":"web_eval","js":"document.getElementById(\"country\").value + \"|\" + document.getElementById(\"remember\").checked"}'
run '{"operation":"web_find","query":"Name"}'
run '{"operation":"web_tab","tab_action":"list"}'
run '{"operation":"web_tab","tab_action":"new","url":"file:///C:/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_second.html"}'
run '{"operation":"web_tab","tab_action":"list"}'
run '{"operation":"web_tab","tab_action":"switch","tab_id":"1"}'
run '{"operation":"web_eval","js":"document.title"}'
run '{"operation":"web_tab","tab_action":"close","tab_id":"1"}'
run '{"operation":"web_tab","tab_action":"list"}'
run '{"operation":"web_navigate","url":"file:///C:/Users/cw_63/Desktop/Projects/Whisperflowactions/jarvis-rs/cdp_second.html"}'
run '{"operation":"web_back"}'
run '{"operation":"web_eval","js":"document.title"}'
run '{"operation":"web_forward"}'
run '{"operation":"web_eval","js":"document.title"}'
run '{"operation":"web_reload"}'
run '{"operation":"web_screenshot"}'