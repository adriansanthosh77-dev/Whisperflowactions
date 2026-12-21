# Browser-control backend research for JARVIS (Rust)

Date: 2026-12-16
Scope: read-only research. No source files were modified. The working tree contains uncommitted changes from parallel work (`web.rs` adds a DuckDuckGo search URL; `cdp.rs` adds zero-target page creation). Findings reflect that snapshot plus the current `target/release/jarvis.exe` (built 01:23).

> Status note: the opencli fallback was removed from the strict JARVIS build.
> The current default/only browser backend is the Rust CDP client. This file
> remains historical research on the CDP-vs-opencli trade-off.

---

## 0. Bottom line

**Use a persistent CDP connection to a dedicated browser as the default for automation, with opencli as the fallback/adjacent path for the user's real logged-in browser and for opencli-only features (upload/download/network/console/frames/dialogs/site adapters).**

Measured on this machine (Windows 11, Brave 158 / Edge 159, Node 24.12, opencli 1.8.8, extension 1.0.27):

- **opencli via the Rust code path (`node main.js`, no npm `.cmd` shim): ~1.1–1.9 s per command warm**, with cold/after-daemon-restart outliers of ~2–8 s and one observed 16.3 s cold call through the npm shim. The task assumption of 300–800 ms is too low for this machine. Through the npm `.cmd` shim, add roughly 0.3–1.4 s (the shim alone made `--version` take 1.73 s vs 0.36 s for `node main.js --version`).
- **CDP over a persistent WebSocket: ~1–2 ms per simple `Runtime.evaluate`/DOM query**, ~100 ms for a data-URL navigation plus readyState poll, ~98 ms for "new tab via `/json/new` + attach + eval", and ~1.5 ms for `/json/list` HTTP. Cold WebSocket connect: ~5–40 ms. Browser launch is a separate ~1–3 s one-time cost (the code allows 30 s).
- Therefore opencli's ~1 s is mostly fixed per-call process/daemon/extension overhead, not command execution. CDP is roughly 3 orders of magnitude faster per read/action after connection.

**Current code gaps found (not fixed in the snapshot):**

1. `Web::new()` in `auto` mode tries CDP and, on failure, stores an error but never switches to `Kind::OpenCli` (`crates/jarvis-core/src/exec/web.rs:304-346`). This is the bug being fixed in parallel; the diff does not yet contain it.
2. `Web::cmd()` always uses CDP, even when the backend is `OpenCli` (`web.rs:470-488`). The common `web_state`/`web_extract`/`web_eval`/`web_keys`/`web_scroll`/`web_back`/`web_forward`/`web_reload`/`web_screenshot`/`web_wait`/`web_find`/`web_tab` operations in `mod.rs:390-470` therefore bypass opencli when `JARVIS_WEB_BACKEND=opencli`. Only `open_url`, `status`, and `element` dispatch to opencli. This must be fixed together with the fallback, otherwise the fallback is partial.
3. The CDP collector is installed with `Runtime.evaluate(collector.js)` (`cdp.rs:253-255`) and `navigate()` does not re-install it (`cdp.rs:330-360`). In the current source, a navigation can leave `window.__jarvisCollect` undefined, breaking the next `state`/`element`. The release binary nevertheless passes a navigate→`web_state` test on Brave 158, so the binary and source are not aligned (or the binary has a re-injection path not visible in the tree). Add a regression test and prefer `Page.addScriptToEvaluateOnNewDocument` (or explicit re-install after load) so this cannot regress.
4. `browser_open()` launches headless with a PID-based throwaway profile (`LOCALAPPDATA\jarvis\cdp-profile-{port}-{pid}`, `web.rs:716-718`), so logins do not persist across restarts. It also hardcodes `--headless=new` and `--remote-allow-origins=*`, and does not reuse a stable profile or cleanly clean up orphan browsers.

**Recommended default order**

1. **CDP on a dedicated, persistent browser** (stable non-default `--user-data-dir`, headed by default so the user can see it, headless optional; reuse a live browser on `JARVIS_CDP_PORT`, launch one if absent and the operation allows it).
2. **opencli on the user's real browser** when CDP is unavailable or the task needs the live profile/logins/extensions/2FA/passkeys, uploads/downloads, network/console/frames/dialogs, or opencli-only site adapters. Expect ~1–4 s per call; do not use it for tight per-keystroke loops.
3. **Actionable failure/launch guidance** if both are unavailable. Do not silently dual-control one page, and do not fall back after a mutating click/type has already been sent.

If the product requirement is strictly "always act in the user's actual browser and tabs", flip the default to opencli and accept the latency/dependency; for everything else, CDP default is the better voice-assistant design. A single browser cannot have both CDP speed and live default-profile logins on current Chrome/Edge/Brave (see §5).

---

## 1. Environment and method

- Windows 11, user `cw_63`, repo `C:\Users\cw_63\Desktop\Projects\Whisperflowactions\jarvis-rs`.
- Installed browsers: Brave 158.1.100.62, Microsoft Edge 159.0.4402.55. No Google Chrome install found.
- Node v24.12.0; `npx playwright` reported 1.66.0 (omniroute also bundles playwright 1.62.0). No Playwright/Puppeteer in the JARVIS dependencies.
- Rust: `tungstenite 0.29` (WebSocket) and `ureq 2` (HTTP) in `crates/jarvis-core/Cargo.toml`; no Playwright/Puppeteer/chromiumoxide dependency.
- opencli: `@jackwener/opencli` 1.8.8 at `%APPDATA%\npm\node_modules\@jackwener\opencli`; Browser Bridge extension 1.0.27; opencli daemon on port 19825 (PID 6568, ~193 h uptime at test time); profile `fx3bwnpq` connected. CLI 2.1.0 / extension 1.0.28 updates were available.
- CDP benchmarks: Brave 158 headless with a dedicated `--user-data-dir` on port 9223, and Edge 159 headless with a dedicated profile on port 9224. Both answered `/json/version`. Loopback, warm, Node 24 global WebSocket benchmark (`bench_ws.js`); medians/p95 are more stable than means because of scheduler outliers.
- opencli timings: warm repeated runs after daemon restart, then a second warm block; cold first calls and after `opencli daemon restart`; direct `node main.js` (the Rust path) vs the npm `opencli` shim.
- Code references are to the working tree at the time of writing.

Caveats: timings are machine-specific and include process spawn, Node/CLI startup, daemon handshake, extension round trip, and command work. No login/2FA/passkey flows were exercised. The default-profile restriction was not empirically tested by launching the user's live browser (that would be intrusive); it is documented by Google/Microsoft/Brave sources and multiple reports. CDP benchmarks used data/local pages; real-page navigation is longer.

---

## 2. Current implementation audit

### 2.1 `web.rs` — opencli wrapper and `Web` selection

`OpenCli` resolves `OPENCLI_BIN` or `opencli`/`opencli.cmd`/`opencli.exe` (`cli.rs:resolve`), then converts a `.cmd`/`.bat` shim into `node .../node_modules/@jackwener/opencli/dist/src/main.js` (`web.rs:14-52`). That is the right call: the npm shim costs ~1.4 s on `--version`. The session name is hardcoded to `"jarvis"` (`web.rs:12`); there is no env override.

`Web::new()` (`web.rs:304-346`):

- `JARVIS_WEB_BACKEND=opencli` → `Kind::OpenCli` with no CDP.
- `JARVIS_WEB_BACKEND=cdp` → try CDP; on failure, a `Kind::Cdp` with `cdp: None` and an error.
- `auto` (default) → try CDP; on failure, **also** `Kind::Cdp` with `cdp: None` and an error. It never sets `Kind::OpenCli`. This is the reported bug. The `backend_name()` string `"opencli (fallback)"` (`web.rs:361`) suggests a fallback was intended but is not wired.
- `Web::new` does not launch a browser. If no CDP browser is running, `auto` fails fast and leaves the object in an error state; operations return the error. `browser_open` is a separate CLI command (`crates/jarvis/src/main.rs:223`) that can launch one.

Dispatch is inconsistent:

- `open_url`, `status`, `state`, `extract`, and `element` dispatch on `Kind` (`web.rs:420-468`).
- `cmd`/`cmd_owned` **ignore** `Kind` and always call `ensure_cdp()` + `cdp.cmd()` (`web.rs:470-508`). `tab_command` is CDP-only (`web.rs:490-607`).
- `mod.rs` implements `web_state`, `web_extract`/`web_read`, `web_eval`, `web_keys`, `web_scroll`, `web_back`, `web_forward`, `web_reload`, `web_screenshot`, `web_wait`, `web_find`, and `web_tab` by calling `self.web.cmd(...)` / `cmd_owned(...)` (`mod.rs:390-470`). Thus with `JARVIS_WEB_BACKEND=opencli`, most web operations still use CDP. `web_task`/navigation use `open_url`, which does dispatch to opencli.
- Text formatting (`text_strikethrough`, etc.) uses `self.web.cmd(&["eval", js])` (`mod.rs:288-310`), so it is CDP-only too.

`browser_open` (`web.rs:682-821`):

- If `Cdp::targets(port)` is non-empty, attach and open the URL.
- Else find Chrome/Brave/Edge (`JARVIS_BROWSER` override or Program Files paths; `web.rs:640-680`), create a PID-based throwaway profile under `%LOCALAPPDATA%\jarvis\cdp-profile-{port}-{pid}`, launch with `--remote-debugging-port`, `--remote-allow-origins=*`, `--headless=new`, `--user-data-dir`, `--no-first-run`, `--no-default-browser-check`, `CREATE_NO_WINDOW`.
- It deliberately passes no URL at launch (avoids Edge's "Multiple targets are not supported in headless mode") and opens over CDP after the port is ready (up to 120 × 250 ms ≈ 30 s). On failure it kills the child and removes the profile.
- It does not set a stable profile, headed mode, profile directory, browser reuse across restarts, or a clean shutdown/orphan policy. The child is not tracked after the command returns, so a crash/leftover browser can persist.

`parse_output` (`web.rs:837-865`) filters only stdout lines starting with `Update available` / `Run: npm`. The update notices are actually written to **stderr** (verified: stdout is clean JSON/text; stderr carries both notices), so they do not break parsing. It unwraps a `{result: ...}` envelope for eval. It is tolerant but not a schema validator.

### 2.2 `cdp.rs` — persistent CDP

- `Cdp` holds one `tungstenite` WebSocket per page target, a monotonically increasing request id, and cached URL/title (`cdp.rs:117-124`). `request` sends a JSON message and reads until the matching id or a 20 s timeout (`cdp.rs:257-291`; `CMD_TIMEOUT = 20 s` at line 15). Events are ignored.
- `targets(port)` does an HTTP `GET /json/list` and parses `id/url/title/type/webSocketDebuggerUrl`, reversing newest-first so the leftmost tab is ordinal 1 (`cdp.rs:127-176`).
- `connect` gets targets, selects a hint by number/URL/title/id, or creates a page with `PUT /json/new?about:blank` if there are zero pages (the new `new_page` helper in the working diff), then attaches (`cdp.rs:178-251`).
- `attach` opens the target WebSocket and calls `install()`, which evaluates `collector.js` with `Runtime.evaluate` (`cdp.rs:235-255`). The collector defines `window.__jarvisCollect`, `__jarvisNodes`, `__jarvisIndex`, `__jarvisDescribe`; it queries a fixed selector list (`a[href],button,input,textarea,select,[contenteditable],[role=...]`) and returns plain JSON descriptors; DOM nodes stay in the page (`collector.js:1-139`).
- `eval` sends `Runtime.evaluate` with `returnByValue`, `awaitPromise`, `userGesture` (`cdp.rs:293-323`).
- `navigate` sends `Page.navigate`, then polls `document.readyState` every 100 ms until `complete` or 20 s, updating URL/title (`cdp.rs:330-360`). It does not re-run `install()`.
- `state` calls `window.__jarvisCollect()` and formats entries (`cdp.rs:362-370`). `extract` evaluates `document.body.innerText` capped at 12,000 chars (`cdp.rs:372-390`). `screenshot` uses `Page.captureScreenshot` and writes base64 PNG (`cdp.rs:392-412`). `wait` polls a selector with 100 ms sleeps (`cdp.rs:414-436`). `keys` dispatches keyDown/keyUp; `scroll` evaluates scroll JS; back/forward/reload use history/reload plus `wait_ready` (2 s, 100 ms polling) (`cdp.rs:438-563`).
- Element operations (`cdp.rs:787-1115`): parse locators, resolve an index via `__jarvisIndex`/collector, then click via coordinates (`mouseMoved`/`mousePressed`/`mouseReleased`) with a DOM `.click()` fallback; type focuses and uses `Input.insertText`; fill uses a prototype value setter plus input/change events (and select/checkbox handling); check clicks; hover dispatches mouseover. Upload is explicitly unsupported (`cdp.rs:866-870, 907-910`).
- `cmd` supports `state`, `extract`, `eval`, `find`, `keys`, `scroll`, `back`, `forward`, `reload`, `screenshot`, `wait`, and click/type/fill/select/check/uncheck/hover/upload (upload errors) (`cdp.rs:919-999`). `find` parses selector/role/name/text/value and filters the collector entries (`cdp.rs:1001+`). `keys` has a small key-name map (`cdp.rs:1197+`).
- Tab commands (`web.rs:490-607`) use HTTP `/json/list`, `PUT /json/new`, attach a new WebSocket, `GET/PUT /json/close/{id}`, and re-attach another page after close. They do not use opencli.

**Collector survival:** source review says `install()` is only called from `attach()`, and `navigate()` does not re-install. In the current release binary, a navigate→`web_state` test on Brave 158 still returned the fixture elements, so either the binary contains a re-injection path not present in the working tree or the test did not exercise the exact sequence. Treat this as a source/binary alignment risk and add a regression test. The robust fix is `Page.addScriptToEvaluateOnNewDocument` at attach (or re-evaluate the collector after every navigation/load and health-check `typeof window.__jarvisCollect`).

**Other CDP limitations:** no upload/download handling, no network/console/frames/dialog support, viewport-only screenshots, no auto browser restart, no auth on the CDP port, and `--remote-allow-origins=*` in `browser_open`.

### 2.3 `reach.rs`, `desktop.rs`, and the rest of the repo

- `reach.rs` wraps `agent-reach` (YouTube info/subtitles, URL reading, Bilibili search) and `hex` (dictation, meeting transcripts/search, transcription). These are media/reading/dictation tools, not browser DOM control. They do not provide click/type/extract.
- `desktop.rs` wraps `agent-desktop` (accessibility-tree UI automation, including `desktop_task` and launch). It can move/click/type in OS windows and handle some browser-level UI, but it does not read the DOM or run page JS; it is not a substitute for CDP/opencli for web tasks. It uses a 60 s browser timeout and per-call processes. The native `agent-desktop-win32-x64.exe` is preferred over the npm shim.
- `mod.rs` also has a bounded agent loop (`web_task`/step loop), but it executes deterministic ops through `execute`; opencli itself is not that loop.

---

## 3. Research question 1 — opencli's command surface and latency

### 3.1 Full command surface (verified with `opencli --help` / `opencli browser --help`)

Top-level commands: `list`, `validate`, `verify`, `skills`, `auth`, `convention-audit`, `browser`, `doctor`, `completion`, `plugin` (create/install/list/uninstall/update), `adapter` (eject/reset/status), `profile` (list/rename/use), `daemon` (restart/status/stop), `external` (install/list/register). The help also advertises 169 site adapters, 13 external CLIs (discord, docker, gh, lark, notion, obsidian, tg, vercel, wecom, etc.), and 10 app adapters (chatgpt, cursor, codex, claude, etc.).

`opencli browser <session> <command>` supports:

- **Session/browser:** `bind` (bind current tab/window to the session), `unbind` (detach without closing), `close` (release the current session tab lease), `tab` (`list`, `new [url]`, `select <targetId>`, `close <targetId>`), `open [options] <url>` (parent `browser` also has `--window foreground|background`), `back`, `scroll <direction>`.
- **Observation:** `state` (URL/title/viewport/interactive elements with `[N]` indices; `--source dom|ax`, `--tab`), `get` (`title`, `url`, `text`, `value`, `html` (`--as json` tree), `attributes`), `extract` (markdown/paragraph chunks; `--selector`, `--chunk-size` default 20000, `--start`, `--tab`), `find` (`--role`, `--name`, `--label`, `--text`, `--testid`, `--css`, `--limit`, `--text-max`, `--tab`; returns `{matches_n, entries[]}`), `frames` (cross-origin iframes), `console` (`--level`, `--since`, `--until`, `--follow`), `network` (shape previews, `--detail <key>`, `--all`, `--raw`, `--filter`, `--since/--until`, `--follow`, `--failed`, `--max-body`, `--ttl`), `screenshot` (`[path]`, `--full-page`, `--annotate`, `--width`, `--height`; base64 if no path), `analyze <url>` (anti-bot vendor/API candidates/pattern/adapter/next step), `verify <name>`, `init <name>`.
- **Actions:** `click`, `type` (click then type; returns autocomplete info), `fill` (set exactly and verify), `select`, `check`/`uncheck`, `hover`, `focus`, `dblclick`, `drag`, `upload` (file inputs; multiple files), `keys <key>`, `dialog` (handle alert/confirm/prompt), `wait <type> <value>` (`selector`, `text`, `time`, `xhr`, `download`; `--timeout` default 10000 ms), `eval <js>` (`--frame`, `--tab`), `scroll`, `back`.
- Most element actions accept semantic locators (`--role`, `--name`, `--label`, `--text`, `--testid`, `--nth`) or numeric/CSS targets, and return JSON envelopes such as `{clicked,target,matches_n}` / `{typed,text,target,matches_n,autocomplete}` / `{filled,verified,text,actual}`.
- `eval` executes JS in the page context and returns the result; `--frame` selects a cross-origin iframe, `--tab` selects a target. It does not expose a separate awaitPromise flag in the help, but page JS can return promises/use async patterns depending on the CLI version.

**Agent/task mode:** there is no `agent`, `run`, `prompt`, or autonomous task command in `opencli --help`. It is a command/adaptation tool. `list` catalogs adapters, `skills` lists/reads skills, `analyze` classifies a site and suggests a next step, and `verify` smoke-tests an adapter — these are agent aids, not a loop. A multi-step task must be decomposed by the assistant (or by a wrapper that calls opencli repeatedly). The 169 site adapters are per-site CLI commands (e.g., a site's search/fetch command), not a general browser-use agent.

**Tab management:** `tab list` returns target IDs/index/URL/title/active; `tab new` creates a tab and prints its target ID; `tab select` makes a target the default; `tab close` closes a target. `bind`/`unbind` manage the session's current tab/window; `close` releases the session lease (distinct from `tab close`). The Rust wrapper never calls bind/unbind and never uses opencli tab commands (its `web_tab` goes to CDP), so opencli's tab model is currently unreachable through `Web`.

### 3.2 Latency measurements (this machine)

Direct `node main.js` (the path the Rust wrapper uses after unshimming the `.cmd`), warm, repeated:

| Command | Warm direct (s) | Notes |
|---|---:|---|
| `get` (title/url) | 1.12–1.33 | stable across rounds |
| `state` | 1.23–1.61 (one 2.46) | text snapshot; ~1.2 s floor |
| `eval 1+1` | 1.20–1.71 (one 2.02) | trivial JS still pays full bridge |
| `tab list` | 1.19–2.02 | JSON array on stdout |
| `screenshot file` | 1.27 | viewport PNG |
| `extract` | 1.88 | about:blank; content pages likely more |
| heavy eval (`querySelectorAll` length) | 1.27 | payload/JS work is negligible |

npm shim (`opencli ...`) warm: state ~1.53 s; the shim adds roughly 0.3–1.4 s depending on command. `opencli --version` 1.73 s vs `node main.js --version` 0.36 s shows the shim's fixed cost; the Rust wrapper avoids it.

Cold / unhealthy-daemon observations:

- First `opencli browser jarvis state` after idle/cold: 16.3 s (one shim run), then 4.5/4.25/6.45/4.27 s in the same block.
- After `opencli daemon restart`: 1.1–2.5 s per command as the extension reconnected; stable warm after that ~1.1–1.7 s.
- An early direct run showed 0.2–0.3 s for `get`/`eval`/`tab list`; those were anomalous (likely a fast/cached path or measurement artifact) and did not reproduce in warm blocks. Treat ~1.2 s as the practical floor on this machine.

Interpretation: `node main.js --version` alone is ~0.36 s (Node + CLI startup, no daemon/extension). The remaining ~0.8–1.2 s per command is the daemon/extension round trip (and, for the shim, `cmd.exe`/npm resolution). Command work itself is small: the CDP equivalent of `state`/a heavy DOM query is ~1–2 ms, and `screenshot`/`extract` add maybe tens of ms. Update checks are explicitly non-blocking (`update-check.js`), so they are not the cause; they print to stderr after output. There is no persistent CLI/repl mode: every invocation spawns Node, does CLI/discovery work, calls the daemon, and waits for the extension.

**Implication:** opencli's 300–800 ms assumption is too optimistic here. It is acceptable for occasional, high-value actions (login flows, downloads, uploads, one-off extractions), not for every planner step or per-candidate polling. If opencli must be the default, use a long-running bridge/client that keeps the daemon/extension connection warm and batches operations; spawning `opencli` per command will keep the ~1 s floor.

---

## 4. Research question 2 — CDP latency and what `cdp.rs` implements

### 4.1 Persistent WebSocket vs per-call HTTP

CDP exposes HTTP management endpoints (`/json/version`, `/json/list`, `/json/new` (PUT), `/json/close`, `/json/activate`) and a WebSocket per target for everything else (`Runtime.evaluate`, `Page.*`, `Input.*`, `DOM.*`, `Network.*`, etc.). HTTP cannot evaluate JS or click/type; it is for discovery/target creation/close. The current `cdp.rs` uses:

- HTTP `GET /json/list` for tab enumeration/status/switch/close target resolution.
- HTTP `PUT /json/new?about:blank` to create a page when there are zero targets (and for `tab new`).
- HTTP `GET/PUT /json/close/{id}` to close a tab.
- A persistent WebSocket per selected target for all operations, installed once with the collector.

That is the right architecture: per-op HTTP would add a handshake/round trip for every eval/click and still could not run JS. Persistent WS on loopback is ~1–2 ms per command; HTTP `/json/list` is ~1.5 ms. The remaining costs are browser work and, for navigation, page load plus the 100 ms polling interval in `navigate`.

Measured (Brave 158 headless, dedicated profile, port 9223, Node 24, loopback, warm):

| Operation | n | Median | p95 | Max |
|---|---:|---:|---:|---:|
| HTTP `GET /json/list` | 100 | 1.45 ms | 3.42 ms | 7.68 ms |
| Cold WS connect + one `Runtime.evaluate` | 20 | 7.61 ms | 38.77 ms | 39.08 ms |
| Persistent WS `1+1` | 100 | 1.70 ms | 10.67 ms | 31.73 ms |
| Persistent WS heavy DOM query (`querySelectorAll('*').length`) | 50 | 1.24 ms | 1.86 ms | 3.09 ms |
| Persistent WS `body.innerText` slice | 50 | 1.44 ms | 2.76 ms | 4.73 ms |
| `Page.navigate` to a data: URL + readyState poll | 15 | 103.62 ms | 148.49 ms | 148.69 ms |
| New tab: `PUT /json/new` + WS attach + eval | 15 | 97.83 ms | 126.60 ms | 153.07 ms |

Notes: the p95/max outliers for simple evals are scheduler/GC noise on the test machine; medians are stable. Cold connect p95 ~39 ms is the first-connect tail. Navigation to a real site includes network/render and will exceed 100 ms; the data-URL number isolates CDP + the 100 ms poll. Edge 159 also answered `/json/version` with a dedicated profile, so the repo's Brave/Edge fallback is viable. Browser launch itself was not timed here; `browser_open` allows 30 s and typical headless start is ~1–3 s.

### 4.2 Per-op cost in `cdp.rs`

- `state`: 1 `Runtime.evaluate` (collector) → ~1–2 ms + collector work.
- `extract`: 1 `Runtime.evaluate` returning ≤12k chars → ~1–2 ms + serialization.
- `click` with an index: resolve index (possibly 1 eval) + coordinate eval + 3 `Input.dispatchMouseEvent` events, or a DOM `.click()` eval → ~2–5 WS messages, still sub-millisecond to low-millisecond on loopback plus browser hit-testing.
- `type`: focus eval + `Input.insertText` → 2 messages. `fill`: 1 eval. `check`: 1 eval. `hover`: coordinate eval + mouseMoved, or DOM mouseover.
- `navigate`: 1 `Page.navigate` + polls every 100 ms until `complete`; ~100 ms minimum plus page load. `back`/`forward`/`reload` use `wait_ready` (2 s cap, 100 ms polling).
- `tab new`: `PUT /json/new` (~100 ms including tab creation) + WS attach + collector install + navigate → ~100–300 ms depending on URL.
- First connect: `GET /json/list` + WS attach + collector install; if the browser is not running, connection is refused immediately and `Web::new`/ops error. `browser_open` launches separately (up to 30 s wait).
- Per command the `Cdp` object is held in a `Mutex` in `Web`; the connection is reused across calls in a process. If the WS drops, `ensure_cdp` reconnects on the next op, but it does not restart the browser or re-inject the collector automatically (source).

### 4.3 CDP reliability/security notes

- The port is unauthenticated and bound to loopback (assuming no firewall/proxy change). Any local process can control the browser and read cookies/sessions. `--remote-allow-origins=*` allows any web origin to connect; remove it or restrict it to localhost origins. A dedicated profile limits blast radius but still contains whatever you sign into.
- If the browser crashes, the WS closes; operations fail until restarted. There is no auto-restart or auto-reattach-with-new-profile logic. A stale profile/target can cause "no target" errors; `connect` now creates a page if there are zero targets (working-tree diff).
- Headless mode may be detected by bot protections; the working-tree `web.rs` diff adds DuckDuckGo as a bot-friendly default search engine for the headless CDP browser. Headed dedicated profile reduces this risk but uses more resources.
- The collector/survival issue above: source lacks re-injection after navigation; the release binary passes a navigate→state test. Rebuild/test from the current tree and use `Page.addScriptToEvaluateOnNewDocument` or explicit re-install.

---

## 5. Research question 3 — alternatives on Windows

### 5.1 Launching the user's real browser with `--remote-debugging-port`

Current status (verified from official/multiple sources, 2026):

- **Chrome 136+** (and Chromium-based Edge/Brave) ignores `--remote-debugging-port`/`--remote-debugging-pipe` when using the default user-data directory. The error is "DevTools remote debugging requires a non-default data directory. Specify this using --user-data-dir." A non-default `--user-data-dir` works, but it is a separate profile with a different encryption key: no live cookies/logins from the default profile. Chrome for Testing is explicitly recommended by Google for automation and retains the old behavior, but it is a separate browser/profile, not the user's real Chrome.
- **Edge 154+** inherits the Chromium restriction; Microsoft's own Q&A (Aug 2026) and a Edge 154 devtools-mcp issue (Oct 2026) confirm `--remote-debugging-port=9222` alone does nothing on the default profile, while a custom `--user-data-dir` works. Edge docs still show the old optional `--user-data-dir`, which is outdated.
- **Brave 158** follows the same Chromium rule for the default profile. Brave 158 also has a newer authorization mode (`brave://inspect/#remote-debugging`, available from Chrome 144 onward): with it enabled, `/json/version` and `/json/list` return 404, and each WebSocket connection opens an authorization prompt; it is not suitable for unattended automation unless the user approves each connection. The normal `--remote-debugging-port` + non-default `--user-data-dir` mode still works (tested with Brave 158 headless on 9223).
- Practical conclusion: you cannot attach CDP to the user's live default-profile browser on current Chrome/Edge/Brave. The sanctioned options are (a) a dedicated non-default profile with its own logins (CDP), or (b) an extension bridge to the real browser (opencli, or a custom `chrome.debugger` + native-messaging extension/host). Copying the default profile into a new directory is not a reliable way to get live sessions (App-Bound Encryption/keys), and a second process on the same profile is blocked by the singleton lock.

### 5.2 Playwright / Puppeteer / Selenium

- **Playwright** (Node): high-level API, auto-waiting, contexts, frames, dialogs, downloads, network interception, tracing; can launch its own browsers or `connectOverCDP` to an existing Chromium/Chrome/Brave/Edge endpoint. Persistent contexts can use a user-data-dir, but that is still a separate profile unless you are connecting to an already-running browser with a debug port (which the 136+ rule blocks on the default profile). It is an excellent choice if the assistant were Node/TypeScript or wanted a long-running browser service; it adds a Node runtime and browser download/management, and a CLI-spawned Playwright call would have its own per-call latency (not measured here). It is not Rust-native.
- **Puppeteer** (Node): Chrome/Chromium-focused, lower-level than Playwright, similar lifecycle/deps; good for CDP-style control, not a Rust replacement.
- **Selenium** (WebDriver/BiDi): language-agnostic, cross-browser, but HTTP/WebDriver overhead and more moving parts; generally not the best fit for sub-second voice interactions.
- **Rust `chromiumoxide` / raw `tungstenite`**: `chromiumoxide` is a higher-level Rust CDP client; raw tungstenite (what the repo uses) is minimal and fast. Either way you own browser launch/profile/reconnect/collector logic. There is no login/cookie sharing with the default profile under the 136+ rule.
- **agent-desktop** (already in the repo): OS accessibility-tree automation; can click/type in browser windows and handle some native dialogs, but not the DOM/page JS. It is useful as a complement for OS-level modals/passkey prompts/legacy apps, not for web extraction or precise DOM actions. Its browser timeout is 60 s and it spawns per call.
- **agent-reach/hex**: media reading/transcription/dictation; not browser control. `agent-reach read <url>` may fetch/parse a page, but it is not an interactive browser.
- **WebSocket vs HTTP**: use WebSocket for per-command RPC after discovery; HTTP for `/json/list`, `/json/new`, `/json/close`. HTTP is not a viable command channel because it lacks `Runtime.evaluate`/`Input.*`. Persistent WS is not inherently slower on loopback; the measured ~1–2 ms per eval confirms it. Add ping/pong, reconnect, and a health check; avoid launching a browser per command.
- **Native messaging + `chrome.debugger`** (the route the Chrome/Brave docs describe for reaching a real profile): an MV3 extension with the `debugger`/native messaging permissions attaches to tabs and forwards commands from a host process. This is essentially what a custom opencli-like bridge would do; opencli already provides a working version (Browser Bridge extension + daemon). Building your own gives control over the protocol/persistence but costs extension/host development and maintenance.

---

## 6. Research question 4 — which backend should be default, and recommended order

### 6.1 Recommendation

**Default: CDP on a dedicated, persistent browser.** Use opencli as the fallback/adjacent path for real-profile/login-dependent work and opencli-only features.

Rationale:

1. **Latency:** CDP ~1–2 ms per op after connect vs opencli ~1.2–1.9 s per call (2.5–4 s via npm shim). For a voice assistant issuing planner steps, state reads, clicks, and types, that difference is the difference between responsive and sluggish.
2. **Reliability/control:** CDP is a stable binary protocol with a persistent connection, explicit target/tab management, and no extension/daemon dependency. The current Rust code already has tungstenite/ureq and a working collector; the main work is lifecycle/recovery fixes (re-inject collector, restart/reconnect, stable profile).
3. **Isolation/security:** a dedicated profile avoids touching the user's live profile and limits cookie/session blast radius. It also lets you run headless for bulk work or headed for visibility.
4. **opencli's unique value:** real browser logins/extensions/passkeys/2FA, downloads/uploads, network/console/frames/dialogs, full-page/annotated screenshots, and 169 site adapters. Those are exactly the cases CDP cannot cover today (upload is explicitly unsupported; downloads/network/console/frames/dialogs are not implemented).

### 6.2 Concrete order and semantics

1. **Ensure the CDP browser.** Reuse a live browser on `JARVIS_CDP_PORT` if it responds; otherwise launch the configured browser (Brave/Edge/Chrome, or `JARVIS_BROWSER`) with a stable non-default profile, headed by default (headless optional), `--remote-debugging-port`, no `--remote-allow-origins=*`, and a 30 s readiness timeout. For simple navigation/launch requests, auto-launch is reasonable; for mutating actions, do not launch and act simultaneously without confirming the target.
2. **CDP for fast generic ops:** state/extract, click/type/fill/select/check/uncheck/hover, keys, scroll, back/forward/reload, screenshot (add full-page if needed), find, tab list/new/switch/close. Add upload via `DOM.setFileInputFiles` if needed; add download behavior/network/console/frames/dialog support if those workflows matter. Re-inject the collector after navigation (`Page.addScriptToEvaluateOnNewDocument` or explicit re-install) and health-check before state/element.
3. **opencli for real-profile/special workflows:** when CDP is unavailable, or the task needs the user's live logins/extensions/2FA/passkeys, file uploads/downloads, network/console/frames/dialogs, or opencli-only adapters. Pre-flight check the opencli daemon/extension; use the existing `jarvis` session (bind it explicitly if needed); budget ~1–4 s; avoid tight loops; do not fall back after a mutating action has already been sent on CDP. Prefer explicit backend selection for ambiguous/high-stakes actions.
4. **Both unavailable:** return an actionable error (start `jarvis browser open`, install/enable the opencli extension, check the daemon) rather than a generic failure. Optionally auto-launch the CDP browser for read-only navigation, but don't silently switch backends mid-task.

Fallback semantics: choose a backend per session at startup or on a pre-flight health check, not per command. Flapping after every failure can duplicate actions (e.g., a click that partially succeeded). Read-only operations are safe to fall back; mutating operations should either use a single confirmed backend or fail with the backend/target in the error. Log the backend and latency per operation.

### 6.3 Headless vs headed, login state, profile

- **Headed dedicated profile** is the best default for a voice assistant the user can see: same CDP speed, less bot detection, and the user can notice/log in. **Headless** is better for background/bulk/isolated work; it may be detected and cannot show progress. The current code is headless; the working-tree DuckDuckGo default is a mitigation, not a fix.
- **Stable profile:** use `%LOCALAPPDATA%\jarvis\browser-profile` (or `JARVIS_CDP_PROFILE`), not a PID-based path. Sign in once inside that profile. Do not use the user's default profile (Chrome 136+/Edge/Brave block CDP; and it is a security/cookie-theft surface). Do not copy the default profile expecting live sessions (different encryption keys/App-Bound Encryption).
- If the user needs their exact real browser/tabs/logins, opencli on the real browser is the practical route; accept ~1–4 s per call and extension/daemon dependence. A custom persistent extension/native-messaging bridge could reduce the CLI/process overhead but not the extension round trip; consider it only if opencli-per-call becomes the bottleneck.
- The current `browser_open` PID profile means logins are lost every launch; this is a functional bug for any CDP workflow that needs sign-in. Fix the profile path and lifecycle before relying on CDP for logged-in tasks.

### 6.4 When opencli should be default instead

Flip the default to opencli if:

- The product requires acting in the user's actual browser/tabs/sessions (same cookies, extensions, 2FA, passkeys), and a dedicated profile is unacceptable.
- The workflows are mostly opencli-only features (downloads/uploads/network/console/frames/dialogs/site adapters) and latency is tolerable.
- You cannot manage a separate browser/profile (e.g., locked-down enterprise environment) and the extension is the only approved route.

In that case, still use CDP for a separate agent browser for bulk/high-frequency read-only work if possible, and build/use a persistent bridge rather than spawning `opencli` per command. Measure the real workflow; 1.2–1.9 s per call may be fine for occasional actions but not for rapid polling.

---

## 7. Research question 5 — can opencli and CDP coexist?

**Yes, in the common configuration: separate browsers/ports/profiles.**

- Run opencli against the user's real browser (extension connected, session `jarvis`) and CDP against a dedicated headless/headed browser on port 9222 (or another free port). They use different transports (extension/daemon vs WebSocket/HTTP) and different browser processes, so they can run concurrently. This is the clean hybrid: real-session work via opencli, fast automation via CDP.
- They can also attach to the same browser if it has both the extension and a debug port (a dedicated profile launched with `--remote-debugging-port`), but that is **dual control of the same pages**. Two clients can navigate/type/click/close tabs concurrently, fight over the "active" target, and produce inconsistent state. If you must, serialize all browser commands behind one lock/queue and assign one control plane per page/target; don't let opencli's session lease and CDP tab IDs interleave blindly. Map opencli target IDs/session leases to CDP target ids and avoid closing the same tab through both.
- opencli's `close` releases the session tab lease; CDP's `tab close` closes a target. They are not the same lifecycle. Do not use both to close/reuse a tab concurrently.
- Ports/services are separate: CDP 9222 (configurable), opencli daemon 19825, extension connection. Keep both loopback-only; avoid port collisions; clean up orphan browsers/profiles. The CDP port is unauthenticated, so it should not be exposed; the opencli daemon/extension are likewise privileged local services.
- Recommended coexistence model: one "agent browser" (CDP, dedicated profile) for automation + one "user browser" (opencli, real profile) for live-session tasks, with an explicit router. If the user wants a single visible browser, use a headed dedicated CDP profile and reserve opencli for cases that require the real default profile; don't run both on the same live profile.

---

## 8. Comparison table

| Backend | Latency (warm / cold) | Reliability | Login / session state | Setup burden | Capabilities / notes |
|---|---|---|---|---|---|
| **opencli on real browser** (current fallback) | ~1.1–1.9 s per command direct; ~2.5–4 s via npm shim; cold 2–8 s, observed 16.3 s | Depends on extension + daemon + browser; version mismatches (CLI 1.8.8 vs 2.1.0, ext 1.0.27 vs 1.0.28); session/rebind handling; high per-call variance; otherwise broad coverage | Real profile: cookies, logins, extensions, passkeys/2FA; live tabs; requires Browser Bridge extension enabled; session lease/rebind | Node 24 + global opencli + extension in real browser + daemon; easy for real browser, heavy per call | Rich primitives: tabs, semantic find, state dom/ax, extract chunks, eval, upload/download/wait/network/console/frames/dialog, full-page screenshots, 169 site adapters; no agent loop |
| **CDP, dedicated headless** (current default) | ~1–2 ms per eval after connect; ~100 ms nav/data URL; ~98 ms new tab; cold connect ~5–40 ms; launch ~1–3 s | Fast/stable; browser/port lifecycle; no auto-restart; collector re-injection risk (source vs binary); unauthenticated loopback port; headless bot detection | Separate profile: sign in once; no live default logins; current PID throwaway profile loses logins on restart | Rust deps already present; launch/manage browser + stable profile + recovery; no extension | Fast, direct; state/collector, extract, click/type/fill/select/check/hover, keys, scroll, nav, tabs, screenshot viewport; no upload/download/network/console/frames/dialog today; addable |
| **CDP, dedicated headed** | Same per-op latency; slightly more resources/burden; same lifecycle issues | Same as headless, plus visible window/user can intervene; less bot detection | Separate persistent profile; sign in once; can be the "JARVIS browser" the user sees | Same as headless, plus UI/display considerations | Best compromise if the user should see/use the JARVIS browser; still not the live default profile |
| **CDP on user's real default profile** | N/A on current Chrome 136+/Edge 154+/Brave 158: port ignored without non-default `--user-data-dir` | Not viable as stated; custom profile works but is not the live profile | Would be live if it worked, but it does not; custom profile is separate; Chrome for Testing is separate/empty | Would be trivial, but blocked by the 136+ rule | Use opencli/extension for live profile; CDP for dedicated profile |
| **Playwright / Puppeteer (Node)** | Per CLI call likely ~1–3 s+ (Node/library/browser); as a long-running library, per command ~ms but context/browser overhead | High-level auto-wait/context isolation; robust; own browser/dependency management; `connectOverCDP` to existing browser | Own contexts/profiles; persistent context can use a dir; not the live default profile unless connecting to a running browser (136+ block) | npm install/browser download; Node service or library; not Rust-native | Rich auto-wait, frames, dialogs, downloads, network, tracing; excellent high-level layer if the assistant were Node/long-running service; overkill for pure Rust |
| **agent-desktop (OS accessibility)** | Per-call process + AX tree; browser timeout 60 s; not measured | Good for OS/window/dialog interactions; not DOM/precise web actions; AX trees can be large | Controls whatever window is focused; real browser login state | Native/npm binary; already partially integrated | OS-level click/type/launch, modals/passkey prompts/legacy apps; not web extraction/DOM |
| **Hybrid CDP + opencli (recommended)** | CDP ~1–2 ms/op; opencli ~1.2–1.9 s when used | Best of both if routed/pre-flighted; risk of dual control if both target the same page | Dedicated CDP profile + real opencli profile; explicit router | Manage two browser/session lifecycles; more code, but clean separation | CDP for speed/generic; opencli for real sessions/opencli-only features; do not dual-control one page |

---

## 9. Concrete env vars / flags to expose

### Current (what exists today)

| Var / flag | Default | Purpose |
|---|---|---|
| `JARVIS_WEB_BACKEND` | `auto` | `cdp`, `opencli`, or `auto`. `auto` currently tries CDP only and does **not** fall back to opencli. |
| `JARVIS_CDP_PORT` | `9222` | CDP port for `Web`, `browser_open`, doctor. |
| `JARVIS_CDP_TARGET` | none | Tab hint for CDP connect: number, URL substring, title, or target id. |
| `JARVIS_BROWSER` | auto-detect | Path to Chrome/Brave/Edge for `browser_open`. |
| `OPENCLI_BIN` | PATH / `opencli.cmd` | Binary override for the opencli wrapper. |
| (hardcoded) session | `jarvis` | opencli session name; no env override. |
| (hardcoded) profile | `%LOCALAPPDATA%\jarvis\cdp-profile-{port}-{pid}` | Throwaway PID-based CDP profile; not stable/persistent. |
| (hardcoded) mode | `--headless=new` | CDP browser is headless; no headed flag. |
| (hardcoded) CDP origin flag | `--remote-allow-origins=*` | Broad origin allowance; remove/restrict. |

### Recommended additions/changes

| Var / flag | Recommended | Purpose |
|---|---|---|
| `JARVIS_WEB_BACKEND` | `auto` (with real fallback) or explicit `cdp`/`opencli` | Keep explicit override; make `auto` try CDP then opencli, or CDP then launch/repair CDP. |
| `JARVIS_WEB_FALLBACK` | `opencli` (or `none`/`cdp`) | Declare fallback policy; prevent per-command flapping. |
| `JARVIS_WEB_LAUNCH_ON_DEMAND` | `1` for simple nav, `0` for mutating/high-stakes | Auto-launch/reuse CDP browser only when safe. |
| `JARVIS_CDP_PORT` | `9222` (keep) | CDP port; check for conflicts. |
| `JARVIS_CDP_TARGET` | optional | Preferred tab/URL/title/id. |
| `JARVIS_CDP_PROFILE` | `%LOCALAPPDATA%\jarvis\browser-profile` | Stable non-default profile; persists logins; not the default profile. |
| `JARVIS_CDP_HEADED` / `JARVIS_CDP_HEADLESS` | headed default (`JARVIS_CDP_HEADED=1`) | User-visible JARVIS browser; headless for bulk/background. |
| `JARVIS_BROWSER` | auto Brave/Edge/Chrome or explicit path | Browser binary; current find order is Chrome, Brave, Edge. |
| `JARVIS_CDP_LAUNCH_TIMEOUT` | `30000` | Readiness wait for a newly launched browser. |
| `JARVIS_CDP_CONNECT_TIMEOUT` | `2000–3000` | Fail fast for fallback/health checks (current per-command CDP timeout is 20 s). |
| `JARVIS_OPENCLI_BIN` | PATH/`node main.js` | Keep the unshimmed node invocation; avoid `.cmd` overhead. |
| `JARVIS_OPENCLI_SESSION` | `jarvis` | Make the hardcoded session configurable; bind explicitly. |
| `JARVIS_WEB_UPLOAD_BACKEND` | `opencli` (or extend CDP with `DOM.setFileInputFiles`) | Upload is unsupported by CDP today. |
| `JARVIS_WEB_RESTART_ON_FAILURE` | `0` by default | Avoid restarting/killing the browser mid-task; explicit opt-in. |

Suggested CLI flags:

- `jarvis browser open <url> [--headed|--headless] [--profile PATH] [--port PORT] [--browser PATH] [--reuse|--no-reuse] [--launch-timeout MS]`
- `jarvis web doctor` — print backend, CDP port/profile/headed state, opencli daemon/extension/profile/status, last error, and a small latency probe (CDP eval vs opencli get/state) so the user can see the actual path.
- `jarvis web backend cdp|opencli|auto` — set/print the effective backend without restarting the assistant (if the process model allows).
- `JARVIS_WEB_CDP_INJECT=new-document|reinstall-on-navigate` — make collector injection explicit; prefer `Page.addScriptToEvaluateOnNewDocument`.

Security notes: keep CDP on loopback, remove `--remote-allow-origins=*` (or restrict to localhost), use a dedicated profile, and treat both CDP and the opencli extension/daemon as privileged local services. Do not expose the port to a network interface. If multi-user/remote use is required, add an authenticated local proxy/token rather than relying on obscurity.

---

## 10. Code changes recommended (research; not applied)

1. **Fix `auto` fallback** in `web.rs:304-346`: after CDP connect fails, check opencli availability/daemon/extension; use `Kind::OpenCli` if available, else return a structured error with launch/install guidance. Consider a pre-flight health check instead of falling back after a command has been sent.
2. **Fix `Web::cmd`/`cmd_owned` dispatch** (`web.rs:470-508`): route `Kind::OpenCli` to `opencli.cmd` and `Kind::Cdp` to `cdp.cmd`; implement `tab_command` for opencli (`tab list/new/select/close`) mapping target IDs, and decide how opencli's session lease relates to CDP tabs. Otherwise `JARVIS_WEB_BACKEND=opencli` only partially works.
3. **Persist the CDP collector**: use `Page.addScriptToEvaluateOnNewDocument` in `attach`, or re-evaluate `collector.js` after every navigation/load and health-check `typeof window.__jarvisCollect`. Add a regression test: navigate → `state` → click/type → assert entries. The current release binary passes a navigate→state test, but the source does not show re-injection; align source/binary and lock it with a test.
4. **Stable profile/headed/reuse/cleanup** in `browser_open` (`web.rs:682-821`): replace the PID profile with `JARVIS_CDP_PROFILE`, add headed/headless, reuse a live browser on the port, track/terminate children, and avoid orphans/duplicate browsers. Add `--reuse`/`--no-reuse`.
5. **Remove/restrict `--remote-allow-origins=*`** and document loopback-only/dedicated-profile security. Consider a random port + local proxy/token if multi-user.
6. **Pre-flight health checks and backend routing**: per-session backend, cooldown after failure, no post-mutation fallback, log backend/latency. Add `web doctor` output.
7. **Timeouts/retries**: distinguish backend-unavailable (fast fail/fallback) from command timeout (20 s CDP / 30 s opencli) and do not blindly retry mutating actions. Add reconnect/health checks for WS drops; optionally restart the browser only when safe.
8. **Feature parity or explicit gaps**: upload (`DOM.setFileInputFiles`), downloads (`Page.setDownloadBehavior`/`Browser.setDownloadBehavior`), network/console/frames/dialog, full-page screenshots. Or document that opencli is required for those and route explicitly.
9. **Version/pinning**: pin/tolerate opencli and extension versions; the wrapper parses loosely. Check `opencli --version`/doctor and fail with a clear message on incompatible output. The CLI 2.1.0/extension 1.0.28 updates are available; upgrading may change flags/schema.
10. **Tests/benchmarks**: auto fallback with CDP port closed; opencli routing; tab commands; navigate→state; upload/download; latency bench (CDP persistent vs HTTP, opencli warm/cold) in a test script; cleanup of test profiles/browsers.

---

## 11. Sources

Official/primary:

- Chrome for Developers, "Changes to remote debugging switches to improve security" (17 Mar 2025; Chrome 136 default-profile restriction, Chrome for Testing recommendation): https://developer.chrome.com/blog/remote-debugging-port
- Brave remote debugging authorization guide (Brave 158.1.100.58 / Chromium 158.0.8127.42, updated 19 Nov 2026; authorization mode from Chrome 144, `/json/version` 404, per-connection prompts, custom `--user-data-dir` works): https://pedrosatin.com/en/blog/brave-remote-debugging-authorization/
- Microsoft Q&A, "Microsoft Edge Remote Debugging is Not Working When Using the Default User Profile" (16 Aug 2026; Edge inherits Chromium; custom dir works): https://learn.microsoft.com/en-us/answers/questions/5976829/microsoft-edge-remote-debugging-is-not-working-whe
- GitHub microsoftdocs/edge-developer issue #3970 (Edge 154, `--remote-debugging-port` on default profile starts no server; docs PR #3971): https://github.com/MicrosoftDocs/edge-developer/issues/3970
- ChromeDevTools/chrome-devtools-mcp issue #3631 (Chrome 158, `--autoConnect` fails on default profile; measured 25 Nov 2026): https://github.com/ChromeDevTools/chrome-devtools-mcp/issues/3631
- Playwright docs (contexts, `connectOverCDP`, persistent contexts): https://playwright.dev/
- opencli project/package: `@jackwener/opencli` 1.8.8 (local `%APPDATA%\npm\node_modules\@jackwener\opencli`); `opencli --help`, `opencli browser --help`, `opencli doctor` outputs; project repo https://github.com/jackwener/opencli

Local code/artifacts:

- `crates/jarvis-core/src/exec/web.rs` (OpenCli, Web::new, dispatch, browser_open, browser_open profile/flags)
- `crates/jarvis-core/src/exec/cdp.rs` (Cdp/WS/HTTP, install/navigate/state/extract/element/cmd; `CMD_TIMEOUT = 20 s`)
- `crates/jarvis-core/src/exec/collector.js`
- `crates/jarvis-core/src/exec/cli.rs` (`DEFAULT_TIMEOUT = 30 s`, `run`, `resolve`, `last_json`)
- `crates/jarvis-core/src/exec/mod.rs` (web ops via `Web::cmd`, text-format evals, agent loop)
- `crates/jarvis-core/src/exec/desktop.rs`, `reach.rs` (agent-desktop/agent-reach/hex scope)
- `scratch_cdp_test.sh`, `cdp_test_run.log` (existing navigate→state fixture test)
- Working-tree diffs: `web.rs` DuckDuckGo default; `cdp.rs` zero-target `new_page`; uncommitted. Release binary `target/release/jarvis.exe` built 2026-12-16 01:23.

Local measurements (this machine, 2026-12-16):

- opencli direct warm: get 1.12–1.33 s, state 1.23–1.61 s (one 2.46), eval 1.20–1.71 s, tab list 1.19–2.02 s, screenshot 1.27 s, extract 1.88 s, heavy eval 1.27 s. Cold/after daemon restart: 1.1–8 s; one observed 16.3 s through the npm shim. `node main.js --version` 0.36 s; `opencli --version` 1.73 s. `opencli doctor`: daemon 19825, extension 1.0.27 connected, profile `fx3bwnpq`, connectivity 0.1 s.
- CDP Brave 158/Edge 159 dedicated profiles: `/json/version` works; HTTP `/json/list` median 1.45 ms; persistent eval median 1.24–1.70 ms; heavy DOM 1.24 ms; data-URL nav 103.62 ms; new tab 97.83 ms; cold connect median 7.61 ms (p95 38.77 ms). Full table in §4.1.
- Current release binary navigate→`web_state` on `cdp_fixture.html` returned all six elements successfully, despite the source not showing re-injection in `navigate()`.

---

## 12. Limitations / what would change the recommendation

- No Google Chrome installed; Brave/Edge were tested. The default-profile restriction was not empirically triggered by launching the user's live browser; it is documented by Google/Microsoft/Brave and multiple reports. If a Chromium build does not enforce it, CDP on the real default profile becomes viable, but the security/cookie-theft rationale and current versions still argue for a dedicated profile or extension.
- Timings are machine- and load-specific; warm/cold, daemon/extension state, Node version, antivirus, and page content matter. Re-run on target hardware. The opencli 0.2–0.3 s observations did not reproduce; ~1.2 s is the practical floor here.
- No login/2FA/passkey/download/upload flows were exercised end-to-end. Those are exactly where opencli's real-profile advantage matters; test them before choosing a default for a specific workflow.
- The working tree has uncommitted changes and the release binary may not match the source exactly (navigate→state works on the binary; source lacks a visible re-injection path). Rebuild and rerun the key tests before relying on either.
- opencli 1.8.8/extension 1.0.27 are older than the available 2.1.0/1.0.28; command output/flags may change. Pin or test upgrades.
- CDP benchmarks used data/local pages and headless mode; real-site navigation, heavy pages, and bot checks will differ. The 100 ms navigation floor includes the code's 100 ms readyState polling.
- The recommendation assumes a single-user desktop with loopback-only CDP and a dedicated profile. For multi-user/remote or enterprise locked-down environments, revisit security/approval requirements and possibly prefer the extension/native-messaging route.