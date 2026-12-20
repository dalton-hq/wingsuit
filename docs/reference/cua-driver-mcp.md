# cua-driver MCP reference for Wingsuit's `Driver` trait

Verified on 2026-12-15 on this Mac (macOS 26.5, build 25F71, Apple Silicon, 1800x1169 pt main display @2x plus a second display) against **cua-driver 0.76.3** (git `c41cbc0c629b`). Every request and response shape below was captured live unless it is marked *documented*. The raw captures are in [`cua-driver-fixtures/`](cua-driver-fixtures/) (index in section 15).

Scope: what the Rust core needs to spawn `cua-driver`, speak MCP to it over stdio, and implement `CuaMcpDriver` (design spec sections 5 and 7.5) without guessing.

---

## 0. Findings that change the design

1. **Plain `cua-driver mcp` gives cua-driver its own permission identity.** On macOS, bare `mcp` is a proxy. It auto-launches `/Applications/CuaDriver.app` (`serve`) through LaunchServices, and macOS then asks the user to grant Accessibility and Screen Recording to **"Cua Driver"**, separately from Wingsuit. Until the user does, every `tools/call` returns `permissions_pending`. This was observed here. The fix is **embedded mode**: the host spawns `cua-driver serve --embedded` directly, so the driver inherits **Wingsuit.app's** grants. There is then one Settings entry and no second prompt (section 2). Section 7.5's "spawns `cua-driver mcp`" should become "spawns `serve --embedded` plus `mcp --embedded --socket`", or `mcp --direct`.
2. **cua-driver's cursor can be removed entirely.** `serve --no-overlay` (or `mcp --direct`) means no agent cursor at all. It also removes the cursor's glide wait. Measured: an AX click took 0.88 s with the overlay cursor visible and 0.48 s without it.
3. **cua-driver sends no Accessibility change events.** There are no MCP notifications, no subscriptions and no AX observer stream. Change detection has to poll: diff reads (`get_window_state` with `since`), `ui_tree_revision`, and `verify_state` / `run_steps` checks. If the eyes cache needs push events, Wingsuit must register its own `AXObserver`, preferably in the Swift app, which already has the AX grant.
4. **Background ⌘Z rollback (spec section 7.6) is unreliable for text the driver typed.**
   - Background key chords never reach a native app's menus. cua-driver instead runs the matching menu item through AX.
   - `type_text` inserts text through AX and then sends a net-zero space+backspace. TextEdit's undo stack holds only that net-zero edit. `Edit > Undo Typing` ran successfully and changed nothing.
   - `press_key {key:"z", modifiers:["cmd"]}` looked for a literal `Undo` item and was refused (`menu_path_unavailable`). `hotkey ["cmd","z"]` resolved the real `Undo Typing` item.
   - Consequence: roll back typed text by restoring the value you recorded before typing (`set_value`, or select plus delete), not with ⌘Z. Use `hotkey`, not `press_key` with modifiers, for menu chords.
5. **The default action latency is mostly a 300 ms wait for new windows.** Pass `post_action_wait:"none"` on actions; Wingsuit verifies with its own AX diff anyway. Measured: token click 0.15 s instead of 0.49 s, `press_key` 0.095 s. Launch-time env knobs exist (section 12).
6. **Action results can contain other apps' window titles.** The post-action window watch attributes any window that opens during the watch to the action, including windows the user opened. Observed: `"Action opened new window(s): <browser> (\"<tab title>\")"`. Never forward `summary`/`content` text to an LLM unfiltered; the blackout rules must apply to it.
7. **Telemetry is on by default**, as are a background GitHub update check and an install event. Set `CUA_DRIVER_RS_TELEMETRY_ENABLED=0` and `CUA_DRIVER_RS_UPDATE_CHECK=0` in the environment of **every** cua-driver process: `serve`, each `mcp` proxy, `mcp --direct` and `stop` (section 7, "Keeping the driver off the network"). Neither env var reaches a standalone daemon that LaunchServices auto-launched; that is one more reason to use embedded mode.
8. **Releases are very fast.** 0.73.7 shipped on 2026-12-08 and 0.76.3 on 2026-12-15. The officially "published" version (installer default, Homebrew cask, update check) is still **0.73.7**; 0.76.1 to 0.76.3 are small fixes (KWin, `launch_app` from an SDK host, keys to Open/Save sheets). Pin one exact version and keep the fixtures as contract tests (section 1).

---

## 1. Version, install, paths

| Item | Value |
|---|---|
| Installed version | `cua-driver 0.76.3` (`cua-driver --version`), tag `cua-driver-rs-v0.76.3`, published 2026-12-15 |
| Promoted "published" version | `0.73.7` (`.github/release-state/cua-driver-rs-published-version`, the installer's baked default, `brew info --cask cuadriver`, and the daemon's own update check) |
| App bundle | `/Applications/CuaDriver.app`, bundle id `com.trycua.driver`, Team ID `YCK386LBJ7`, universal (arm64 + x86_64), hardened runtime |
| Binary | `/Applications/CuaDriver.app/Contents/MacOS/cua-driver` |
| CLI symlink | `~/.local/bin/cua-driver` → the binary above (already on `PATH` here) |
| State | `~/.cua-driver/` (`config.json` when settings are saved, telemetry id, `version_check.json`); default daemon socket `~/Library/Caches/cua-driver/cua-driver.sock` |
| Licence | MIT (driver). The optional `perception` extension is separate; the research plan flags cua perception add-ons as AGPL, so do not install it. |

**Install command used.** No sudo was needed: `/Applications` is admin-group writable. I read `install.sh`, `_install-rust.sh` and `_install-common.sh` first; they are byte-identical between `https://cua.ai/driver/` and the repo.

```bash
curl -fsSL https://cua.ai/driver/install.sh -o install.sh
CUA_DRIVER_RS_VERSION=0.76.3 CUA_DRIVER_RS_TELEMETRY_ENABLED=0 \
  /bin/bash install.sh --no-connect --no-modify-path --no-test
```

What the installer does:
- Verifies the tarball against `SHA256SUMS`. It also checks the Sigstore bundle when `cosign` is installed; it was not installed here.
- Checks `codesign` and the bundle id.
- Copies the app to `/Applications/CuaDriver.app`, registers it with LaunchServices, and symlinks `~/.local/bin/cua-driver`.
- Never uses sudo and installs no LaunchAgent.

By default it would also do three things that the flags above skip:
- `--no-connect` skips `cua-driver connect`, which edits Claude Code, Codex and Cursor MCP configs and installs a skill pack. It also skips `cua-driver permissions grant`, the guide window.
- `--no-test` skips `cua-driver test`.
- `--no-modify-path` skips appending a `PATH` line to the shell rc file.

Alternative: `brew install --cask cuadriver` (0.73.7 today). Uninstall: `/bin/bash -c "$(curl -fsSL https://cua.ai/driver/uninstall.sh)"`.

**Pinning for Wingsuit.** Bundle or require one exact version. Check `serverInfo.version` from `initialize` at startup and refuse to run if it differs. Re-capture `tools_list.json` when bumping, and diff it in a test.

Offline CLI helpers that need no daemon: `cua-driver list-tools`, `cua-driver describe <tool>`, `cua-driver manifest --pretty`, `cua-driver doctor`.

---

## 2. Process models and permissions

cua-driver needs **Accessibility** and **Screen Recording**, both granted to whichever app macOS treats as the *responsible process*. Three ways to run it:

| | Standalone (`cua-driver mcp`) | **Embedded daemon** (recommended) | Direct (`cua-driver mcp --direct`) |
|---|---|---|---|
| Who runs tools | `CuaDriver.app … serve`, auto-launched via LaunchServices (ppid 1) | `cua-driver serve --embedded` spawned by Wingsuit | the `mcp` process itself |
| TCC identity | `com.trycua.driver` ("Cua Driver" in Settings) | the host app (Wingsuit.app) | the host app |
| Prompts | permission gate window; user must grant both to Cua Driver | **never**; the host requests the grants | never |
| Agent cursor overlay | yes | yes, or off with `--no-overlay` | **no** (cursor tools return `facility_unavailable`) |
| Concurrency | one daemon, many clients | one daemon, many proxies; admits one desktop action at a time across clients | one runtime per process |
| Verified here | yes: `permissions_pending` on every call | yes: `source.attribution:"host"` | yes: all core calls |

**What happened on this Mac.**
- Standalone `cua-driver mcp` auto-launched the app daemon. Its stderr said `cua-driver: mcp launched without CuaDriver.app's TCC grants; auto-launching the installed CuaDriver.app daemon and proxying MCP requests through it.`
- Every `tools/call` was then refused with `permissions_pending` ([fixture](cua-driver-fixtures/errors/permissions_pending.json)).
- `cua-driver status` said `tool calls: waiting for permissions`. `cua-driver permissions status --json` said `{"status":"unknown","reason":"Couldn't read Cua Driver's permissions: the app didn't answer."}`.
- **I did not grant anything to Cua Driver.** I stopped that daemon (`cua-driver stop`) and ran all tests in direct and embedded mode. In those modes the driver uses the grants the host app (the terminal app running this session) already had: `AXIsProcessTrusted() == true` and `CGPreflightScreenCaptureAccess() == true` were pre-checked without prompting. No macOS prompt was triggered or bypassed.
- To use standalone mode, the user runs `cua-driver permissions grant` and switches on **Cua Driver** under Privacy & Security → Accessibility and → Screen Recording.

**Embedded launch.** Documented in the bundled `skill://cua-driver/EMBEDDING.md` and verified here:

```bash
# 1. daemon (spawn directly from Wingsuit's process tree, never via `open`/NSWorkspace)
export CUA_DRIVER_RS_TELEMETRY_ENABLED=0 CUA_DRIVER_RS_UPDATE_CHECK=0   # all three steps
CUA_DRIVER_EMBEDDED=1 CUA_DRIVER_HOST_BUNDLE_ID=<wingsuit bundle id> \
  cua-driver serve --embedded --no-overlay --socket "$HOME/Library/Application Support/Wingsuit/cua.sock"
# 2. wait until the socket file exists, then one MCP proxy per agent:
CUA_DRIVER_EMBEDDED=1 cua-driver mcp --embedded --socket "$HOME/Library/Application Support/Wingsuit/cua.sock"
# 3. shutdown
cua-driver stop --socket "$HOME/Library/Application Support/Wingsuit/cua.sock"
```

Embedded-mode rules:
- Only `CUA_DRIVER_EMBEDDED=1` exactly enables embedded mode.
- The socket path must fit `sun_path`, which is **104 bytes**. A 100-byte path worked.
- Launching through `open`/LaunchServices breaks the inheritance of TCC grants.
- TCC answers are cached per process. Restart the daemon after the user changes a grant.
- `health_report {include:["bundle_identity"]}` checks that the daemon's **direct parent** is an identifiable app. It failed here because the parent was a shell. With the Rust core inside `Wingsuit.app/Contents/MacOS/` spawning the daemon, check this at build time; TCC attribution follows the responsible app either way.
- `check_permissions {}` (read-only by default) returns `source.attribution`: `host` (embedded/direct), `driver-daemon` (standalone) or `caller`.

**Wingsuit.app requests the grants itself**, using `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])` and `CGRequestScreenCaptureAccess()`.

Other consents that can appear, *documented*:
- **Automation** (Apple Events) per target app, when a background ⌘S hits a Save item that is disabled in the background, for Finder rename, and for Safari select. `serve --no-automation-prompts` refuses these with `automation_consent_required` instead of prompting. The flag is serve-only.
- macOS 26's one-time "direct capture" consent for ScreenCaptureKit, for recording/video.
  Window captures can meet it too. Read from the strings bundled in 0.76.3 (*not reproduced here*): when macOS has not confirmed it, a capture is skipped with `direct_capture_consent_required`, or `direct_capture_consent_unreadable` when the approvals file cannot be read in time (`CUA_DRIVER_ALLOW_CAPTURE_CONSENT_ALERT` turns that check off; Wingsuit does not set it). In embedded mode `check_permissions` never raises a dialog, ignores `prompt`, and answers `screen_recording_capturable: null`, `direct_capture_status: "not_checked"`, so it cannot tell whether captures are confirmed.

**Mode recommendation.**
- Use one embedded daemon with `--no-overlay`, and one `mcp --embedded --socket` proxy per agent.
- The daemon serialises desktop actions across agents, so synthetic input never interleaves. It keeps per-session snapshots, and it is the only mode with `--no-automation-prompts`.
- Use `mcp --direct` for headless runs and integration tests. It needs no socket management.

---

## 3. Wire protocol

- **Framing:** one JSON-RPC 2.0 object per line on stdin and stdout, `\n`-terminated. stderr carries `tracing` logs with ANSI colour codes, for example `WARN cua_driver_core::server: unknown method method="no/such/method"`. Drain it; never parse it.
- **Handshake.** The legacy flow is simplest. The modern `2026-07-28` per-request `_meta` flow (`server/discover`) also works, but is not needed.

  ```json
  → {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"wingsuit","version":"0.1.0"}}}
  ← {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"cua-driver","version":"0.76.3"},
       "capabilities":{"tools":{},"resources":{},"extensions":{"io.modelcontextprotocol/skills":{}}},
       "instructions":"cua-driver: background GUI automation. … 1. `list_windows({app:\"Name\"})` or `launch_app` for `pid` and `window_id`. 2. Read narrowly: `get_window_state` with `query`… 3. Act by `element_token`… 4. … `run_steps`… 5. Verify at checkpoints…"}}
  → {"jsonrpc":"2.0","method":"notifications/initialized"}
  ```

  Measured `initialize` time: 0.05–0.09 s direct, 0.03 s embedded proxy, and 2.6 s when standalone `mcp` had to auto-launch the app daemon.
- **`tools/list`** → `{"tools":[…63…],"capability_version":"1","schema_version":"1"}`. The response is about 420 KB, mostly `outputSchema`s, with no pagination cursor. It is identical in direct and daemon modes. Each tool has:
  - `name`, `description`, `inputSchema`, and `outputSchema` on some tools;
  - `annotations{readOnlyHint, destructiveHint, idempotentHint, openWorldHint}`;
  - `capabilities` (a string array such as `input.delivery_mode`);
  - `risk{class:"r0".."r3", enforcement, operation_sensitive, version}`;
  - optionally `deprecated{removal_after, replacement}`.
- **`tools/call`** → `{"content":[{"type":"text","text":…} | {"type":"image","data":"<base64>","mimeType":"image/png"|"image/jpeg"}], "structuredContent":{…}, "isError"?:true}`. Parse **`structuredContent`**. Treat `content` text as diagnostic only. Upstream says so: "Text is diagnostic, not a stable parsing API".
- **Also served:**
  - `resources/list` and `resources/read` for 11 bundled markdown guides (`skill://cua-driver/SKILL.md`, `MACOS.md`, `EMBEDDING.md`, `RUNTIME.md`, `WORKFLOW.md`, …);
  - `skills/list` and `skills/get`;
  - `get_guide {topic}` for `overview|drag|browser|permissions|batching|menus`.
- **Never seen:** server-to-client notifications (0 in every session), `resources/subscribe`, or `listChanged`.
- **Pipelining:** responses on one connection come back **in request order**. Three pipelined calls finished at 0.246 s, 0.265 s and 0.266 s; the two fast ones waited behind the screenshot read. Use one connection (proxy process) per agent for parallelism. Every in-flight call needs a caller-side timeout.
- **Unknown tool:** this is *not* a JSON-RPC error. It comes back as a result: `{"isError":true,"structuredContent":{"code":"permission_denied"}}` with the text `Permission denied: tool 'no_such_tool' has no reviewed risk classification`.
- **Unknown method:** `{"error":{"code":-32601,"message":"Unknown method: no/such/method"}}`.

---

## 4. Records

### WindowRecord (`list_windows.windows[]`, `launch_app.windows[]`)

```json
{"window_id":94013,"pid":58107,"app_name":"TextEdit","title":"wingsuit-probe.txt",
 "bounds":{"x":195.0,"y":92.0,"width":656.0,"height":422.0},
 "layer":0,"z_index":0,"is_on_screen":true,"on_current_space":true,"current_space_id":5,"space_ids":[5]}
```

The envelope is `{"current_space_id":3496,"windows":[…]}`.

- Always present: `window_id`, `pid`, `app_name`, `title` (may be `""`), `bounds`, `is_on_screen`, `z_index`.
- Optional: `layer`, `minimized`, `kind` (`"window_sharing_indicator"`: skip it), `space_ids`, `current_space_id`, `on_current_space`.
- **`window_id` is `integer | digit-string`** in the schema (`"type":["integer","string"],"pattern":"^[0-9]+$"`). Deserialize both.
- `z_index`: higher is closer to the front. `null` means unknown. Do not infer order from array position.
- `bounds` are desktop points with a top-left origin, spanning all displays. A Calculator window on the second display reported `x:2364`, and off-screen helper windows reported `y:-124`.
- `launch_app` on a running Calculator also listed eight untitled, off-screen helper windows. Pick windows by title and `is_on_screen`, never by index.
- Right after closing a window, it is still listed with `is_on_screen:false, z_index:null` for a moment.

### WindowState (`get_window_state.structuredContent`)

Keys seen:
- `app_name`, `pid`, `window_id`, `window_title`, `window_bounds{x,y,width,height}` (points);
- `snapshot_id` (`"s0000000c"`), `ui_tree_revision` (a large integer that only increases);
- `tree_format`, `tree_markdown` (markdown or both), `elements[]` and `observations[]` (elements or both);
- `tree_diff`, `since`, `since_status` (`diff|no_change|…`), `diff_counts{added,changed,removed}` (on `since` reads);
- `focused_element` (on no-change diffs);
- `invalidated_snapshot_ids[]`;
- `element_count`, `total_element_count`, `returned_element_count`, `filtered_element_count` (with `query`);
- `elements_complete` (it was `false` even for tiny trees, because closed menus are never read);
- `truncated`, `truncation_reason`, `truncation_hint`, `timeout_ms`;
- `degraded`, `degraded_reason` (`ax_window_unresolved`, `ax_app_launching`, `app_unresponsive`, `screen_locked`, `px_frame_mismatch`, `px_capture_unavailable`);
- screenshot fields: `capture_id`, `screenshot_width`, `screenshot_height` (pixels), `screenshot_scale` (2.0), `screenshot_mime_type`, `screenshot_frame_valid`, `screenshot_file_path` (only with `screenshot_out_file`).

Defaults: at most 250 nodes, depth 25, and a 1000 ms walk budget. The response says when it was cut.

### Element (`elements[]`)

```json
{"element_index":7,"element_token":"s0000000c:7","role":"AXButton","label":"7","description":"7",
 "automation_id":"Seven","actions":["AXPress"],"enabled":true,"depth":2,"parent_index":0,
 "frame":{"x":2374.0,"y":280.0,"w":48.0,"h":48.0}}
```

- Schema fields: `element_index`, `role` and `depth` are always present. Optional: `element_token`, `label`, `value`, `value_description`, `enabled`, `selected`, `is_password`, `in_web_content`, `url`, `min`, `max`, `actions[]` (e.g. `AXPress`, `AXShowMenu`, `AXRaise`, `AXScrollDownByPage`), `custom_actions[{name,raw}]`, `automation_id` (AXIdentifier), `frame`, `parent_index`.
- **Undeclared fields also arrive**: `subrole` (`AXCloseButton`, `AXMinimizeButton`, `AXFullScreenButton`, `AXStandardWindow`), `title`, `description`, `help`, and `screenshot_frame{x,y,w,h}`. `screenshot_frame` appears only when the same read captured a screenshot. Do not use `deny_unknown_fields`.
- **Coordinate spaces:**
  - `frame` is in **screen points**.
  - `screenshot_frame` is in **window-screenshot pixels**: 2x points, origin at the window's top-left.
  - Action `x,y` arguments are window-screenshot pixels. The driver translates them.
- `label` is derived. The TextEdit text area showed `label:"First Text View"` (its AXIdentifier) in one read and `label:"abc"` (its value) in `verify_state`. Calculator buttons have `label` and `description`, but an empty `title`, so action summaries print `AXButton ""`. Match on `role`, `label`, `description` and `automation_id` together.

### Observation (`observations[]`)

These are display-only rows with no token: `{role, depth, label, value?, frame, parent_index}`. Calculator's display looked like `{"role":"AXStaticText","value":"‎15,372",…}`; note the U+200E mark. Rows in markdown without an `[N]` index are observations.

### Element tokens and revisions

- Token format: `^s[0-9a-f]{8}:[0-9]+$`, which is `<snapshot_id>:<element_index>`. A token carries its pid and window, so `pid`/`window_id` may be omitted on actions.
- A new tree read of the same (pid, window) **in the same session** stales the previous snapshot's tokens; they are listed in `invalidated_snapshot_ids`. Another session's read leaves them valid. A screenshot-only read (`include_accessibility_tree:false`) keeps them valid.
- Pass `ui_tree_revision` from the read you planned from. The action is refused **before any input** with `stale_revision` if a later read saw the tree change.

### ActionResult

This is the `structuredContent` of `click`, `double_click`, `right_click`, `drag`, `type_text`, `press_key`, `hotkey`, `set_value`, `scroll`, `move_cursor`, `invoke_menu`, `set_window_frame`, `browser_click`, `browser_type` and `browser_pointer`. It is a closed object:

```json
// every field at once, combined from several captures; a real result carries a subset
{"effect":"confirmed","route":"accessibility","delivery":{"mode":"background","delivered_count":30},
 "evidence":[{"kind":"value_readback","detail":"…"}],"committed":"unproven",
 "summary":"✅ Inserted 30 char(s) into [1] AXTextArea …","hint":"…",
 "next_call":{"tool":"get_window_state","arguments":{"pid":58107,"window_id":94013,"since":"latest","session":"A"}},
 "escalation":{"target":"foreground","reason":"effect_unconfirmed"}}
```

| Field | Values |
|---|---|
| `effect` (required) | `confirmed` \| `partial` \| `unverifiable` \| `suspected_noop` \| `refused` |
| `route` (required) | `accessibility` \| `synthetic_events` \| `global_input` \| `system_api` \| `dom` \| `trusted_input` |
| `delivery.mode` | `background` \| `foreground` \| `not_applicable` \| `unknown` |
| `evidence[].kind` | `value_readback` \| `window_change` |
| `committed` | `committed` \| `not_committed` \| `unproven` |
| `escalation.target` / `.reason` | `pixel\|foreground\|page\|session` / `route_unavailable\|delivery_failed\|effect_unconfirmed\|suspected_noop\|permission_required` |
| `error{code,hint}` | only with `effect:"refused"` |

`unverifiable` is not a failure, and it is not a success either. AXPress clicks, scrolls, menu invocations and chords came back `unverifiable`. AX focus, `type_text`, and `press_key` with a value readback came back `confirmed`. `next_call` is always safe (a read). A foreground retry is never offered as `next_call`; it appears only in `hint`/`escalation`.

---

## 5. Complete tool table (63 tools, cua-driver 0.76.3)

The args column is generated from the captured `tools/list` (`cua-driver-fixtures/tools_list.json`). **Bold** marks tools Wingsuit uses. Every tool except `list_sessions` also takes `session?: string`. In the `set_agent_cursor_*` and `get_agent_cursor_state` tools, `session` is required. Risk classes are cua's own (`r0` read-only … `r3` sensitive).

<!-- generated from tools/list of cua-driver 0.76.3; tools without a `session` arg: list_sessions -->
| # | Tool | Risk | Purpose | Exact args (`?` = optional; `session?: string` omitted) | Result (`structuredContent`) |
|---|---|---|---|---|---|
| 1 | **`list_apps`** | r2 | Running and installed apps with state flags. | (none) | `{apps:[{name, bundle_id?, pid (0 if not running), running, active, launch_path?, kind:"desktop", last_used?}]}` |
| 2 | **`list_windows`** | r2 | Top-level windows (incl. off-screen/minimized/other Space). Filter by `app` or `pid`. | `app?: string`, `on_screen_only?: boolean`, `pid?: integer` | `{current_space_id, windows:[WindowRecord]}` |
| 3 | **`get_window_state`** | r3 | Snapshot one window: AX tree (markdown and/or elements) + screenshot. Mints `snapshot_id` and element tokens. Diff reads with `since`. | `capture_mode?: "ax"\|"vision"`, `display_only?: boolean`, `full_output?: boolean`, `include_accessibility_tree?: boolean`, `include_screenshot?: boolean`, `max_depth?: integer`, `max_dimension?: integer`, `max_elements?: integer`, `max_image_dimension?: integer`, `pid: integer`, `query?: string`, `screenshot_format?: "png"\|"jpeg"`, `screenshot_out_file?: string`, `screenshot_quality?: integer`, `since?: string`, `timeout_ms?: integer`, `tree_format?: "markdown"\|"elements"\|"both"`, `verbose?: boolean`, `window_id: integer` | `WindowState` (see below); image content block unless `include_screenshot:false` or `screenshot_out_file` |
| 4 | **`verify_state`** | r2 | Poll 1-8 predicates on one window until stable or timeout. | `expect: [{element, window}]`, `include_screenshot?: boolean`, `pid: integer`, `stable_samples?: integer`, `timeout_ms?: integer`, `window_id: integer` | `{status: satisfied\|unsatisfied\|unknown, predicates:[{index, status, observed_json, unknown_reason}], samples, stable, elapsed_ms}` |
| 5 | **`launch_app`** | r1 | Launch (or resolve, if running) an app in the background without activating it. | `additional_arguments?: [string]`, `bundle_id?: string`, `creates_new_application_instance?: boolean`, `name?: string`, `urls?: [string]`, `webkit_inspector_port?: integer` | `{pid, bundle_id, name, windows:[WindowRecord], launch_state:{requested, process_running, window_ready}, self_activation_suppressed?, hint?, next_call?}` |
| 6 | `kill_app` | r3 | SIGKILL a pid. Last resort; unsaved work is lost. | `pid: integer` | typed result |
| 7 | `agent_display` | r2 | Create/list/remove a virtual display for parking agent windows off the user's screen. | `action: "create"\|"list"\|"remove"`, `display_id?: integer`, `height?: integer`, `name?: string`, `width?: integer` | typed result |
| 8 | `bring_to_front` | r1 | Persistently activate an app/window. STEALS FOCUS, does not restore. | `pid: integer`, `window_id?: integer` | typed result with `exact_window_effect` |
| 9 | `set_window_frame` | r1 | Set a window's frame (list_windows coordinates) with readback. | `height: number`, `pid: integer`, `width: number`, `window_id: integer`, `x: number`, `y: number` | ActionResult |
| 10 | **`invoke_menu`** | r1 | Run a menu path (`["Edit","Undo Typing"]`) through AX, binding to `window_id`. | `delivery_mode?: "background"\|"foreground"`, `path: [string]`, `pid: integer`, `window_id: integer` | ActionResult |
| 11 | **`click`** | r1 | Click by `element_token` (AX action, preferred) or window-screenshot `x,y` (pixel). | `action?: string`, `button?: "left"\|"right"\|"middle"`, `capture_id?: string`, `count?: integer`, `debug_image_out?: string`, `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `from_zoom?: boolean`, `modifier?: [string]`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 12 | `double_click` | r1 | AXOpen by token, else pixel double-click. | `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 13 | `right_click` | r1 | AXShowMenu by token, or pixel right-click. | `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `modifier?: [string]`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 14 | `drag` | r1 | Press-drag-release in window screenshot pixels. | `button?: "left"\|"right"\|"middle"`, `delivery_mode?: "background"\|"foreground"`, `duration_ms?: integer`, `from_x: number`, `from_y: number`, `from_zoom?: boolean`, `modifier?: [string]`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `steps?: integer`, `target?: {display_id, kind, pid, window_id}`, `to_x: number`, `to_y: number`, `ui_tree_revision?: integer`, `window_id?: integer` | ActionResult |
| 15 | **`type_text`** | r1 | Insert text into a token or the focused element (AX insert, CGEvent fallback). No Return/Escape. | `delay_ms?: integer`, `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `literal?: boolean`, `locked_input?: boolean`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `text: string`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult (`committed:"unproven"` on native) |
| 16 | **`press_key`** | r1 | Press one key (with optional `modifiers`). Menu key-equivalents are routed to the menu via AX. | `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `key: string`, `locked_input?: boolean`, `modifiers?: [string]`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 17 | **`hotkey`** | r1 | Press a chord, modifiers first then one key. Menu key-equivalents are routed to the menu via AX. | `delivery_mode?: "background"\|"foreground"`, `element_token?: string`, `keys: [string]`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 18 | **`set_value`** | r1 | Set an element's value (fields, popups, sliders). Native single-line fields are retyped and committed. | `element_token?: string`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `ui_tree_revision?: integer`, `value: string`, `window_id?: integer` | ActionResult with `committed` |
| 19 | **`scroll`** | r1 | Wheel at a token/point, or PageUp/PageDown/arrows on the focused scroller. | `amount?: integer`, `by?: "line"\|"page"`, `delivery_mode?: "background"\|"foreground"`, `direction: "up"\|"down"\|"left"\|"right"`, `element_token?: string`, `pid?: integer`, `post_action_wait?: "default"\|"none"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `ui_tree_revision?: integer`, `window_id?: integer`, `x?: number`, `y?: number` | ActionResult |
| 20 | `clipboard_read` | r2 | List clipboard types; text only with `include_text:true`. | `include_text?: boolean` | typed result |
| 21 | `clipboard_write` | r1 | Replace clipboard with one text, image path or file URL. | `file_path?: string`, `image_path?: string`, `text?: string` | typed result |
| 22 | `get_screen_size` | r0 | Main display size in points + scale. | (none) | `{width, height, scale_factor}` |
| 23 | `get_desktop_state` | r3 | Full-display screenshot (no AX). Whole-screen capture: Wingsuit should not use it. | `max_image_dimension?: integer`, `screenshot_out_file?: string` | screenshot + metadata |
| 24 | `get_cursor_position` | r0 | Real pointer position in screen points. | (none) | `{x, y}` |
| 25 | `move_cursor` | r1 | Move the agent overlay cursor (default) or, with `scope:"desktop"`, the REAL pointer. | `cursor_id?: string`, `delivery_mode?: "background"\|"foreground"`, `scope?: "window"\|"desktop"`, `target?: {display_id, kind, pid, window_id}`, `x: number`, `y: number` | ActionResult |
| 26 | **`set_agent_cursor_enabled`** | r1 | Show/hide one session's overlay cursor. | `enabled: boolean`, `session: string` | `{session, enabled}` |
| 27 | `set_agent_cursor_motion` | r1 | Cursor glide style/timing/effects for one session. | `arc_flow?: number`, `arc_size?: number`, `dwell_after_click_ms?: number`, `effects?: {glow, magnet, ripple, squish, trail}`, `end_handle?: number`, `glide_duration_ms?: number`, `idle_hide_ms?: number`, `session: string`, `spring?: number`, `start_handle?: number`, `style?: "signature_arc"\|"spring_settle"\|"magnetic"\|"comet_swoop"\|"adaptive"\|"classic"`, `timing?: "native"\|"fitts"\|"fixed"\|"relaxed"\|"steady"\|"calm"\|"deliberate"`, `turn_radius?: number` | echo of settings |
| 28 | `set_agent_cursor_theme` | r1 | Pick an installed cursor theme for one session. | `reduced_motion?: "auto"\|"on"\|"off"`, `session: string`, `theme_id: string` | echo of settings |
| 29 | `set_agent_cursor_badge` | r1 | Show/hide the session name under the cursor. | `session: string`, `show_session_label: boolean` | `{session, badge:{show_session_label}}` |
| 30 | `get_agent_cursor_state` | r0 | Read one session's cursor theme, motion, badge, position, visibility. | `session: string` | `{session, enabled, position, badge, motion, theme, visual_state}` |
| 31 | **`check_permissions`** | r2 | TCC status for Accessibility + Screen Recording, and which identity it reflects. | `probe_direct_capture?: boolean`, `prompt?: boolean` | `{accessibility, screen_recording, screen_recording_capturable, direct_capture_status, source:{attribution, ...}}` |
| 32 | **`health_report`** | r0 | One-call diagnostics (schema_version 1). | `include?: [string]`, `skip?: [string]` | `{schema_version, platform, driver_version, overall: ok\|degraded\|failed, checks:[{name, status, message, hint?, data?}]}` |
| 33 | `get_config` | r0 | Read driver config. | (none) | `{agent_cursor, cursor, fast_path, get_window_state:{max_depth, max_elements, timeout_ms, saved}, max_image_dimension, platform, version}` |
| 34 | `set_config` | r2 | Write driver config. Most keys PERSIST to `~/.cua-driver/config.json` for every client. | `cursor.badges?: "minimal"\|"verbose"\|"off"\|"default"`, `cursor.float?: "on"\|"off"\|"default"`, `cursor.halo?: "on"\|"off"\|"default"`, `cursor.marks?: "on"\|"off"\|"default"`, `cursor.motion?: "default"`, `cursor.motion.effects.glow?: "on"\|"off"\|"default"`, `cursor.motion.effects.magnet?: "on"\|"off"\|"default"`, `cursor.motion.effects.ripple?: "on"\|"off"\|"default"`, `cursor.motion.effects.squish?: "on"\|"off"\|"default"`, `cursor.motion.effects.trail?: "on"\|"off"\|"default"`, `cursor.motion.style?: "signature_arc"\|"spring_settle"\|"magnetic"\|"comet_swoop"\|"adaptive"\|"classic"`, `cursor.motion.timing?: "native"\|"fitts"\|"fixed"\|"relaxed"\|"steady"\|"calm"\|"deliberate"`, `cursor.rotate?: "off"\|"lean"\|"heading"\|"on"\|"default"`, `fast_path?: "off"\|"shadow"\|"guard"\|"on"`, `get_window_state.max_depth?: integer`, `get_window_state.max_elements?: integer`, `get_window_state.timeout_ms?: integer`, `max_image_dimension?: integer` | typed result |
| 35 | `get_accessibility_tree` | r2 | DEPRECATED (removal after 2026-11-26). Use list_windows/get_window_state. | (none) | - |
| 36 | `zoom` | r2 | Cropped JPEG of a window region (<=500 px wide); then `from_zoom:true` on click. | `pid?: integer`, `window_id: integer`, `x1: number`, `x2: number`, `y1: number`, `y2: number` | JPEG image + `{format, width, height, mime_type}` |
| 37 | `page` | r3 | Read-only page text / CSS query (incl. Safari via AppleScript). | `action: "get_text"\|"query_dom"`, `attributes?: [string]`, `css_selector?: string`, `pid?: integer`, `window_id?: integer` | typed result |
| 38 | `get_browser_state` | r2 | Bind a Chromium window/tab and read its DOM snapshot with refs. | `continuation?: string`, `include_screenshot?: boolean`, `include_snapshot?: boolean`, `max_image_dimension?: integer`, `pid?: integer`, `query?: string`, `scope_ref?: string`, `screenshot_clip?: {height, width, x, y}`, `screenshot_format?: "png"\|"jpeg"`, `screenshot_quality?: integer`, `snapshot_format?: "dom_refs_v1"\|"semantic_v2"`, `tab_id?: string`, `target_id?: string`, `window_id?: integer` | typed result |
| 39 | `browser_prepare` | r2 | Make a browser controllable (driver-owned CDP profile). | `allow_launch?: boolean`, `delivery_mode?: "background"\|"foreground"`, `pid?: integer`, `profile?: {mode, name}`, `strategy?: {kind}`, `window_id?: integer` | typed result |
| 40 | `browser_navigate` | r2 | Navigate a bound tab. | `tab_id: string`, `target_id: string`, `url: string` | typed result |
| 41 | `browser_motion_policy` | r2 | Reduce page motion for a bound tab. | `mode: "reduce"\|"default"`, `tab_id: string`, `target_id: string` | typed result |
| 42 | `browser_click` | r2 | Click a page ref/point via CDP (trusted or DOM event). | `delivery_mode?: "background"\|"foreground"`, `input_route?: "trusted"\|"dom_event"`, `ref?: string`, `tab_id: string`, `target_id: string`, `x?: number`, `y?: number` | ActionResult |
| 43 | `browser_type` | r2 | Type into a page ref. | `mode?: "insert_text"\|"keystrokes"`, `ref: string`, `replace?: boolean`, `tab_id: string`, `target_id: string`, `text: string` | ActionResult |
| 44 | `browser_select` | r2 | Choose a `<select>` option. | `label?: string`, `ref: string`, `tab_id: string`, `target_id: string`, `value?: string` | typed result |
| 45 | `browser_dialog` | r3 | Inspect/accept/dismiss a JS dialog. | `action: "inspect"\|"accept"\|"dismiss"`, `delivery_mode?: "background"\|"foreground"`, `dialog_id?: string`, `prompt_text?: string`, `tab_id: string`, `target_id: string` | typed result |
| 46 | `browser_set_input_files` | r3 | Set files on a file input. | `files: [string]`, `ref: string`, `tab_id: string`, `target_id: string` | typed result |
| 47 | `browser_download` | r3 | Download a link/ref into a directory. | `destination_root: string`, `ref: string`, `session: string`, `tab_id: string`, `target_id: string`, `timeout_ms?: integer` | typed result |
| 48 | `browser_pointer` | r2 | Hover/right/double click/scroll/drag on a page. | `action: "hover"\|"right_click"\|"double_click"\|"scroll"\|"drag"`, `delivery_mode?: "background"\|"foreground"`, `delta_x?: number`, `delta_y?: number`, `destination_ref?: string`, `input_route?: "trusted"\|"dom_event"`, `ref?: string`, `session: string`, `tab_id: string`, `target_id: string`, `to_x?: number`, `to_y?: number`, `x?: number`, `y?: number` | ActionResult |
| 49 | `start_recording` | r2 | Per-action trajectory recording (before/after state + PNGs), optional video. | `include_accessibility_tree?: boolean`, `output_dir: string`, `record_video?: boolean`, `redact_values?: [string]`, `state_timeout_ms?: integer` | typed result |
| 50 | `stop_recording` | r3 | Stop recording (unconditional). | (none) | typed result |
| 51 | `get_recording_state` | r0 | Recorder state. | (none) | typed result |
| 52 | `replay_trajectory` | r3 | DEPRECATED. Replay a recording. | `delay_ms?: integer`, `dir: string`, `stop_on_error?: boolean` | - |
| 53 | `install_ffmpeg` | r3 | DEPRECATED. Install ffmpeg. | `confirm?: boolean` | - |
| 54 | **`start_session`** | r1 | Create/revive a named session, optionally with initial cursor theme/motion/badge. | `capture_scope?: "auto"\|"window"\|"desktop"`, `cursor_badge?: {show_session_label}`, `cursor_motion?: {arc_flow, arc_size, dwell_after_click_ms, effects, end_handle, glide_duration_ms, idle_hide_ms, spring, start_handle, style, timing, turn_radius}`, `cursor_theme?: {reduced_motion, theme_id}` | `{session, active, revived, capture_scope, effective_scope, cursor_badge?, ...}` |
| 55 | `get_session` | r0 | Content-free lifecycle state of one session. | (none) | `{session, state, implicit, cursor_visible, idle_seconds, expires_in_seconds, recording_active, client_kind, transport}` |
| 56 | `list_sessions` | r0 | Sessions on this transport lease. | `cursor?: string`, `limit?: integer` | `{sessions:[...same as get_session], next_cursor}` |
| 57 | **`end_session`** | r1 | End a session; label then refuses with `session_ended` until `start_session`. | (none) | `{session, active:false}` |
| 58 | `get_guide` | r0 | Bundled guidance by topic: overview, drag, browser, permissions, batching, menus. | `topic?: string` | text |
| 59 | **`run_steps`** | r1 | Batch up to 64 action steps (by token or by role/name), stop on first failure, optional `observe` diff. | `app?: string`, `delay_ms?: integer`, `delivery_mode?: "background"\|"foreground"`, `foreground_fallback?: boolean`, `observe?: object`, `pid?: integer`, `steps: [{args, expect, timeout_ms, tool, wait_for}]`, `window?: string`, `window_id?: integer` | `{ok, executed, total, failed_step, steps:[{index, tool, ok, message, target, expect?}], observation?}` |
| 60 | `run_script` | r1 | Sandboxed JS (`cua.*` API) for loops/branches in one call. | `max_calls?: integer`, `script: string`, `timeout_ms?: integer` | `{return value, console, call log}` |
| 61 | `check_for_update` | r0 | Ask GitHub for a newer release (network). | (none) | typed result |
| 62 | `install_extension` | r3 | Preview/install the optional `perception` extension. Do not use (see licence note). | `confirm?: boolean`, `name: "perception"` | typed result |
| 63 | `parse_visual_regions` | r2 | OCR/icon regions from a `capture_id` (needs perception extension). | `capture_id: string`, `options?: {kinds, max_regions, min_confidence}` | typed result |

Notes on args that matter:
- **`delivery_mode`** defaults to `"background"` everywhere. `"foreground"` fronts the window, acts, and restores the previous app; it needs `window_id`. Wingsuit only sends it after a "borrow the screen" yes from the user.
- **`post_action_wait:"none"`** is available on `click`, `double_click`, `right_click`, `drag`, `scroll`, `type_text`, `press_key`, `hotkey` and `set_value`. It skips the 300 ms new-window wait. A late window is reported on the next result.
- **`target`** is `{kind:"window",pid,window_id}` or `{kind:"desktop",display_id:"primary"}`, an alternative to `pid`/`window_id`. `scope:"desktop"` acts on the frontmost app or the real pointer; **never use it**.
- **Key names** for `press_key.key` and the last `hotkey.keys` entry: `return, tab, escape, up, down, left, right, space, delete, home, end, pageup, pagedown, f1–f12`, letters and digits. Modifiers: `cmd|command, shift, option|alt, ctrl|control, fn`. In `hotkey.keys`, modifiers come first and exactly one non-modifier comes last (`minItems: 2`).
- **`type_text`** does not press Return, Tab or Escape. Use `press_key`. `literal:true` keeps trailing text that looks like closing agent-protocol tags; by default those are dropped.
- **`verify_state.expect[]`** items are `{"element":{"selector":{"role"?,"label_contains"?},"exists"?:true,"value_equals"?,"enabled"?,"selected"?}}` or `{"window":{"exists"?,"bounds"?:{x,y,width,height,tolerance_px?}}}`. `exists:false` is rejected. Defaults: `timeout_ms` 5000 (max 10000), `stable_samples` 2.
- **`run_steps.steps[]`** items are `{tool,args}`, `{tool, …args inline}` or `{"<tool>":{args}}`, plus optional `wait_for`, `expect` (up to 4) and `timeout_ms`. Args may name the target by `role`/`name`/`nth`/`app`/`window` instead of a token. Allowed tools: `click, double_click, right_click, set_value, type_text, press_key, hotkey, scroll, drag, move_cursor`. At most 64 steps and 60 s.

---

## 6. Captured examples (trimmed; full JSON in the fixtures)

**`list_windows {pid}`**: [`list_windows_pid.json`](cua-driver-fixtures/list_windows_pid.json)
```json
→ {"name":"list_windows","arguments":{"pid":58107,"session":"A"}}
← structuredContent {"current_space_id":3787,"windows":[{"window_id":94013,"pid":58107,"app_name":"TextEdit","title":"wingsuit-probe.txt","bounds":{"x":195.0,"y":92.0,"width":656.0,"height":422.0},"layer":0,"z_index":0,"is_on_screen":true,"on_current_space":true,"current_space_id":5,"space_ids":[5]}]}
   content[0].text "Found 1 window(s).\n- TextEdit (pid 58107) \"wingsuit-probe.txt\" [window_id: 94013]"
```

**`get_window_state` (default markdown, no screenshot)**: [`get_window_state_markdown.json`](cua-driver-fixtures/get_window_state_markdown.json)
```text
window_id=94013 pid=58107 elements=15 snapshot_id=s00000002 ui_tree_revision=1797352020870833
element_token for row [N] = s00000002:N (row [1] is "s00000002:1")

- [0] AXWindow "wingsuit-probe.txt" [id=_NS:34 actions=[raise]]
  - [1] AXTextArea [id=First Text View]
  - [2] AXButton [actions=[press]]
  - [3] AXButton [help="this button also has an action to zoom the window" actions=[press,zoomwindow]]
  - [4] AXButton [actions=[press]]
  - [5] AXMenuButton (document actions) [enabled=false actions=[press]]
  - AXImage "wingsuit-probe.txt"
- [6] AXMenuBar [id=_NS:833 actions=[cancel]] (menus collapsed: closed menus are not read; …)
  - [7] AXMenuBarItem "Apple" … - [14] AXMenuBarItem "Help"
```

**`get_window_state {tree_format:"elements", include_screenshot:false}`**: [`get_window_state_elements.json`](cua-driver-fixtures/get_window_state_elements.json). The text area element:
```json
{"element_index":1,"element_token":"s00000003:1","role":"AXTextArea","label":"First Text View","automation_id":"First Text View",
 "actions":["AXShowMenu"],"depth":1,"parent_index":0,"frame":{"x":195.0,"y":124.0,"w":656.0,"h":384.0}}
```
The same element from a read that also captured a screenshot ([`get_window_state_both.json`](cua-driver-fixtures/get_window_state_both.json)) adds `"screenshot_frame":{"x":0,"y":64,"w":1312,"h":768}`, in window pixels at 2x.

**Diff read after typing (`since:"latest"`)**: [`get_window_state_diff.json`](cua-driver-fixtures/get_window_state_diff.json)
```text
since s00000003: 2 added, 1 changed, 1 removed. Use element_tokens s00000004:N for + and ~ rows and unchanged rows; - ids are from s00000003.
+ [5] AXMenuButton "Edited" (document actions) [enabled=false actions=[press]]
+ AXStaticText = "—"
~ [1] AXTextArea = "Hello from the Wingsuit probe." [id=First Text View]
- [5] AXMenuButton (document actions) [enabled=false actions=[press]]
```

**`click {element_token}` on a text area**: [`click_text_area_focus_confirmed.json`](cua-driver-fixtures/click_text_area_focus_confirmed.json). The frontmost app was unchanged.
```json
→ {"element_token":"s00000003:1","delivery_mode":"background","session":"A"}
← {"effect":"confirmed","route":"accessibility","delivery":{"mode":"background"},"evidence":[{"kind":"value_readback"}],
   "summary":"✅ Focused [1] AXTextArea \"\": a text control has no AXPress, so the click set keyboard focus, confirmed by AX read-back."}
```

**`click {element_token}` on a button (Calculator "7")**: `{"effect":"unverifiable","route":"accessibility","delivery":{"mode":"background"},"hint":"The click was sent but nothing confirmed it. …","summary":"Sent, effect not verified: Performed AXPress on [7] AXButton \"\"."}`

**`type_text`**: [`type_text_confirmed.json`](cua-driver-fixtures/type_text_confirmed.json). The frontmost app was the same before and after.
```json
→ {"element_token":"s00000003:1","text":"Hello from the Wingsuit probe.","delivery_mode":"background","session":"A"}
← {"effect":"confirmed","route":"accessibility","delivery":{"mode":"background","delivered_count":30},"evidence":[{"kind":"value_readback"}],
   "summary":"✅ Inserted 30 char(s) into [1] AXTextArea \"\" A net-zero key edit (space, backspace) was sent so the document registers the change and saves it; an accessibility write alone does not.",
   "hint":"Send known next actions in one run_steps call with observe:{} …"}
```

**`press_key {key:"return"}`**: [`press_key_return_confirmed.json`](cua-driver-fixtures/press_key_return_confirmed.json)
`{"effect":"confirmed","route":"synthetic_events","delivery":{"mode":"background"},"evidence":[{"kind":"value_readback","detail":"the same native AX element changed value or selection after the key post"}]}`

**`hotkey ["cmd","z"]`, routed to the menu**: [`hotkey_cmd_z_routed_to_menu.json`](cua-driver-fixtures/hotkey_cmd_z_routed_to_menu.json)
`{"effect":"unverifiable","route":"accessibility","summary":"cmd+z is the key equivalent of Edit > Undo Typing. Key events do not reach a background app's menus, so no keys were sent. Invoked Edit > Undo Typing through accessibility with the app in the background (not activated); verify the command's semantic effect from fresh state."}`

**`press_key {key:"z",modifiers:["cmd"]}`, refused**: [`press_key_cmd_z_menu_path_unavailable.json`](cua-driver-fixtures/press_key_cmd_z_menu_path_unavailable.json)
`{"status":"refused","refusal":{"code":"menu_path_unavailable","message":"invoke_menu: path segment 1 \"Undo\" was not found under \"Edit\". Items there: \"Undo Typing\", \"Redo\", …"},"hint":"…","next_call":{"tool":"get_window_state",…}}`

**`scroll {element_token, direction:"down", amount:3}`**: [`scroll_unverifiable.json`](cua-driver-fixtures/scroll_unverifiable.json)
`{"effect":"unverifiable","route":"synthetic_events","delivery":{"mode":"background"},"summary":"Sent, effect not verified: Sent down scroll by line × 3 via pixel wheel at (523, 316) (background CGEvent; not driver-verified — confirm via screenshot)."}`

**Window PNG to a file**: [`get_window_state_capture_file.json`](cua-driver-fixtures/get_window_state_capture_file.json) and [`window_capture.png`](cua-driver-fixtures/window_capture.png). The window was covered by other windows at the time and still captured cleanly.
```json
→ {"pid":58107,"window_id":94013,"include_accessibility_tree":false,"screenshot_out_file":"out/04_direct_actions/window_capture.png","session":"A"}
← {"screenshot_file_path":"/tmp/wingsuit-probe/window_capture.png","screenshot_width":1312,"screenshot_height":844,"screenshot_scale":2.0,
   "screenshot_mime_type":"image/png","screenshot_frame_valid":true,"capture_id":"capture_…_0000000000000001","snapshot_id":"s00000007",
   "element_count":0,"window_bounds":{"x":195.0,"y":92.0,"width":656.0,"height":422.0},…}
   content: ["window_id=94013 pid=58107 size=1312x844 snapshot_id=s00000007",
             "Screenshot only: snapshot s00000007 keeps its rows, and its element_tokens (s00000007:N) stay valid."]
```
The probe passed a relative `screenshot_out_file`. The direct-mode driver resolved it against its own working directory, and `screenshot_file_path` echoes the absolute path. A daemon has a different working directory, so always pass absolute paths.

For inline base64 instead of a file, omit `screenshot_out_file`. With `max_image_dimension:400`, `content[0]` was `{"type":"image","mimeType":"image/png","data":"…"}` at 400x257. See [`get_window_state_capture_inline.json`](cua-driver-fixtures/get_window_state_capture_inline.json).

**`launch_app` on a running app**: [`launch_app_already_running.json`](cua-driver-fixtures/launch_app_already_running.json)
`{"pid":59129,"bundle_id":"com.apple.calculator","name":"Calculator","self_activation_suppressed":true,"launch_state":{"requested":true,"process_running":true,"window_ready":true},"windows":[{…"title":"Calculator","window_id":94084,"is_on_screen":true…}, …off-screen helpers…]}`

**`launch_app` cold, before a window exists**: `{"pid":…,"windows":[],"launch_state":{"requested":true,"process_running":true,"window_ready":false},"hint":"Process running; no window ready. Call list_windows for its pid. …","next_call":{"tool":"list_windows","arguments":{"pid":…}}}`

**`run_steps` with `observe:{}`**: [`run_steps_with_observe.json`](cua-driver-fixtures/run_steps_with_observe.json). Three steps ran in 1.23 s and returned `{"ok":true,"executed":3,"total":3,"failed_step":null,"steps":[…],"observation":{"ok":true,"state":{…tree_diff…}}}`.

---

## 7. Recommended call sequences

All calls pass `"session":"<agent>"` (see section 9). On an embedded daemon each agent also has its own proxy process.

1. **List windows**
   ```json
   {"name":"list_windows","arguments":{"app":"TextEdit","session":"A"}}
   ```
   Pick by `title` + `is_on_screen` (+ max `z_index` for "front"). An unfiltered call lists every window on the host; avoid it. If you have no pid yet, `launch_app` returns pid + windows in one call.
2. **Snapshot one window.** Eyes reads the tree only, as structured elements:
   ```json
   {"name":"get_window_state","arguments":{"pid":58107,"window_id":94013,"tree_format":"elements","include_screenshot":false,"session":"A"}}
   ```
   Keep `snapshot_id` and `ui_tree_revision`. After each action, re-read with `"since":"latest"`; the cost is a diff and you get new tokens. Use `query:"send|reply"` to narrow, `max_elements` / `timeout_ms` for big trees, and `tree_format:"both"` only when debugging.
3. **Click an element**
   ```json
   {"name":"click","arguments":{"element_token":"s00000003:7","delivery_mode":"background","post_action_wait":"none","ui_tree_revision":1797352020870833,"session":"A"}}
   ```
   - `effect` is `confirmed`, or `unverifiable` → verify with the next diff read.
   - `stale_element_token` / `stale_revision` → re-read and re-pick. Never rewrite a token.
   - `background_unavailable` → this becomes Wingsuit's "borrow the screen" request. Do not retry in the foreground automatically.
4. **Type text**
   ```json
   {"name":"type_text","arguments":{"element_token":"s00000004:1","text":"hello","delivery_mode":"background","post_action_wait":"none","session":"A"}}
   ```
   - First record the field's prior `value` from the snapshot, for rollback.
   - For replace-all semantics on single-line native fields, prefer `set_value`; it selects, retypes, ends editing and reports `committed`.
5. **Press a key or chord**
   ```json
   {"name":"press_key","arguments":{"element_token":"s00000004:1","key":"return","delivery_mode":"background","session":"A"}}
   {"name":"hotkey","arguments":{"pid":58107,"window_id":94013,"keys":["cmd","z"],"session":"A"}}
   ```
   - Use `hotkey` for chords. A chord that is a menu key-equivalent runs that menu item through AX, bound to `window_id`; no keys are sent. It returns `unverifiable`, so diff afterwards.
   - Do not rely on ⌘Z to undo `type_text` (section 0, finding 4).
6. **Scroll**
   ```json
   {"name":"scroll","arguments":{"element_token":"s00000004:1","direction":"down","amount":3,"by":"line","session":"A"}}
   ```
   - Without a token or `x,y`, this sends PageDown/arrow keys to the focused scroller.
   - Electron/Chromium windows drop background wheel events; there the driver reveals content via AX instead.
   - Returns `unverifiable`; diff afterwards.
7. **Capture the window as PNG**
   ```json
   {"name":"get_window_state","arguments":{"pid":58107,"window_id":94013,"include_accessibility_tree":false,"screenshot_out_file":"/path/w.png","session":"A"}}
   ```
   - Pixels only; the tokens from the last tree read stay valid. The capture works on covered windows.
   - Add `"max_image_dimension":N` (`0` = native) or `"screenshot_format":"jpeg"`.
   - `display_only:true` gives pixels that cannot ground actions and do not replace the snapshot.
   - Writing to a file avoids pushing large base64 strings through the pipe.
8. **Launch or activate an app without stealing focus**
   ```json
   {"name":"launch_app","arguments":{"bundle_id":"com.apple.TextEdit","urls":["/path/doc.txt"],"session":"A"}}
   ```
   - Idempotent: on a running app it just returns pid + windows. The response reports `self_activation_suppressed:true`. The frontmost app was unchanged in every launch here.
   - If `windows` is empty, poll `list_windows {pid}`.
   - Multi-agent on a single-instance app: `creates_new_application_instance:true`, with optional `additional_arguments` (e.g. `["-ApplePersistenceIgnoreState","YES"]`), gives a separate process.
   - **Never** use `open -a`, `osascript … activate`, or `bring_to_front`: they activate the app. `bring_to_front` is only for an approved "borrow the screen".
9. **Batch known steps.** One `run_steps` call with `observe:{}` replaces N actions plus a re-read. The driver nudges toward this in `hint` after two direct actions in a row. Inside a batch, cursor and window waits are shortened (120 ms / 100 ms).

### Keeping the driver off the network

Local-only mode promises that nothing leaves the Mac, and cua-driver is part of the core's process tree. `crates/hands/src/cua.rs` sets both variables in `EMBEDDED_ENV` (the daemon, the proxies, `stop`) and `DIRECT_ENV`.

| Variable | Turns off | Accepted "off" values |
|---|---|---|
| `CUA_DRIVER_RS_TELEMETRY_ENABLED` | product telemetry, including the first-run registration any command (`stop` too) can start | `0`, `false`, `no`, `off` |
| `CUA_DRIVER_RS_UPDATE_CHECK` | the background "is there a newer release?" lookup that `serve`, `mcp` and `doctor` start | `0`, `false`, `no`, `off` |

Read from the source at tag `cua-driver-rs-v0.76.3` (`cua-driver/src/version_check.rs`, `telemetry.rs`, `main.rs`). The saved setting `update_check_enabled = false` in `~/.cua-driver/config.json` also works, but it is the user's own file, so Wingsuit does not write it.

Checked on 2026-12-16 with a private embedded daemon and one proxy, a throwaway `HOME` (so no cached answer) and telemetry off, for 30 s each:

- Without `CUA_DRIVER_RS_UPDATE_CHECK`, with `HTTPS_PROXY` pointing at a local listener that hangs up: the driver asked to `CONNECT` to `cua.ai`, `api.github.com` and `github.com`.
- With it, same setup: no request at all.
- With it and no proxy: `lsof -i` saw no internet socket. `lsof` alone can miss a short connection, so the proxy run is the stronger one.

Frontmost check, from the task: `osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'` was the same before and after every background `launch_app`, `click`, `type_text`, `press_key`, `hotkey`, `invoke_menu`, `set_value`, `scroll` and `run_steps` here. One reading changed: Claude → Notion Calendar around an AXPress on the probe window's close button. The target was a background TextEdit window and the user was switching apps during the run, so I attribute that change to the user.

---

## 8. Turning off cua-driver's cursor

| Way | Effect | Verified |
|---|---|---|
| `cua-driver serve --no-overlay` (daemon flag; not listed in `manifest`, but accepted) | No overlay for the whole daemon. Every cursor tool (`get_agent_cursor_state`, `set_agent_cursor_*`, overlay `move_cursor`) returns `isError` + `{"status":"refused","refusal":{"code":"facility_unavailable","facility":"macos_cursor_overlay",…}}`. Actions are unaffected. | yes |
| `cua-driver mcp --direct` | No overlay can exist (same `facility_unavailable`) | yes |
| `set_agent_cursor_enabled {"session":"A","enabled":false}` | Hides one session's cursor. **It stayed hidden** after a later token click and after `move_cursor` (`enabled:false`, `list_sessions…cursor_visible:false`). | yes |
| `set_config {"cursor.badges":"off"}` / `cursor.halo` / `cursor.float` | Cosmetic. **Persists to `~/.cua-driver/config.json` for every client.** Do not use from Wingsuit. | documented |
| Custom invisible theme | Only `cua.default` is installed. Themes are built and installed with the trusted local `cua-driver cursor-theme build/install` (dotLottie); no agent tool installs one. | listed only |

Recommendation: `serve --embedded --no-overlay`. Besides removing the second cursor, it removes the cursor-glide wait from every action. Under the default `steady` timing each move has a 600 ms floor; the action waits until the native-timing arrival. Measured on an AX click: 0.88 s with the cursor visible and 0.48–0.50 s without it.

---

## 9. Sessions and naming

- A session is a **public label string** passed as `session` on every call. `start_session` is optional: the first call with a new label creates it, and omitting `session` uses the connection's implicit session.
- Repeat the label on every call. "Passing it once is not sticky."
- Verified: `start_session {"session":"A"}` → `{"session":"A","active":true,"revived":false,"capture_scope":"auto","effective_scope":"window",…}`. Two sessions on one connection are listed by `list_sessions` (`[{session:"A",…},{session:"B",…}]`). `list_sessions` only lists this transport lease's sessions.
- What a session holds: its snapshots/tokens (a read in session A does not stale B's tokens), its cursor (colour, badge, motion), recordings, and its idle TTL. The **TTL is 5 minutes**. After an idle expiry the same label auto-restarts, but old tokens are retired.
- `end_session {"session":"A"}` → `{"active":false}`. The label then **refuses** further calls with `session_ended` until `start_session` revives it ([fixture](cua-driver-fixtures/errors/session_ended.json)).
- **Cursor badge:** with the overlay on, the label is drawn under the cursor:
  - Default `cursor.badges:"minimal"` shows it only on hover, or when two or more agent cursors are on screen.
  - `start_session {"cursor_badge":{"show_session_label":false}}` or `set_agent_cursor_badge` hides the name.
  - Named sessions get a stable palette colour.
  - Labels are sanitised and cut to 28 characters.
  - With `--no-overlay` the label is only lifecycle metadata, which suits Wingsuit's own overlay.
- A session is **not** isolation. It does not isolate keyboard focus, the real pointer, or single-instance apps. A label is never an auth token. Wingsuit's window leases remain the source of truth.

---

## 10. Accessibility change notifications

**cua-driver does not expose them.** I checked:
- MCP capabilities: only `tools`, `resources` and the skills extension; no `subscribe` or `listChanged`.
- No notifications arrived in any session.
- No tool streams events.
- The deprecated Computer History preview "records metadata for actions performed through Cua Driver. It does not watch unrelated desktop activity" (`docs/computer-history-preview.md`).
- The only event hook is for direct SDK hosts (UniFFI, not MCP): `DriverActivityObserver`, "for content-free action events" (`EMBEDDING.md`). It reports the driver's own actions, not UI changes.

Polling options:
- `get_window_state {since:"latest"}` returns `no change since …; focused element is …` cheaply: 0.02–0.06 s for a small window.
- Compare `ui_tree_revision`.
- `verify_state` (polls up to 10 s).
- `run_steps` `wait_for` / `expect`.
- The post-action window watch reports new windows, menus or dialogs, or a foreground change, in the next action's result.

For push updates, register an `AXObserver` in the Swift app (`kAXValueChangedNotification`, `kAXFocusedUIElementChangedNotification`, `kAXWindowCreatedNotification`, …) for leased windows only. Use it only to invalidate the eyes cache, then re-read via the driver.

---

## 11. Error shapes

A Rust parser needs four shapes:

1. **JSON-RPC error** (protocol): `{"error":{"code":-32601,"message":"Unknown method: …"}}`.
2. **Refusal**, `isError:true`: `structuredContent = {"status":"refused","refusal":{"code":"<code>","message":"…", …extra}, "hint"?, "next_call"?, …}`.
3. **Flat error**, `isError:true`: `structuredContent = {"code":"<code>", "hint"?, "next_call"?, …extra}`. Some carry both shapes, plus `effect:"refused"` and `escalation`.
4. **ActionResult with `effect:"refused"`** and `error{code,hint}`. This is *documented*; I saw it only as shape 3 + `effect:"refused"`.

Error code = `refusal.code ?? code ?? error.code`.

| code | shape | when (captured unless noted) | handling |
|---|---|---|---|
| `permissions_pending` | refusal | standalone daemon before TCC grants | host must get grants; restart daemon |
| `facility_unavailable` | refusal (+`facility`) | cursor tools with no overlay | expected with `--no-overlay` |
| `window_id_not_found` | flat (+`pid`, `stale_pid_alive`, `next_call:list_windows`) | bad/closed window id | refresh windows |
| `window_target_not_found` | flat (+`candidates:[]`) | pid has no eligible window (e.g. `hotkey` to a windowless app) | list windows |
| `ambiguous_window_target` | flat (+`candidates`) | *documented*: pid with several windows and no `window_id` | always pass `window_id` |
| `stale_element_token` | refusal (+`current_snapshots`) | token from an older read, or never minted (`"bogus"`) | re-read, re-pick |
| `stale_revision` | refusal (`expected`, `current`, `reason:"changed"`) | `ui_tree_revision` mismatch; no input sent | re-read, re-plan |
| `invalid_arguments` | flat (`detail`, `tool`) | schema violation (e.g. unknown field in `verify_state`) | bug |
| `tool_invocation_failed` | flat | missing required field: text `Missing required string field: text` | bug |
| `permission_denied` | flat | unknown tool name | bug / version mismatch |
| `menu_path_unavailable` | refusal | menu item not found (lists siblings) | use exact title |
| `background_unavailable` | flat + refusal + `effect:"refused"` + `escalation{recommended:"foreground",requires:["window_id"]}` | no background route (disabled menu item, drag-and-drop session, popup over covered window, Electron) | ask to borrow the screen |
| `session_ended` | refusal | call after `end_session` | `start_session` or a new label |
| `target_focus_unconfirmed`, `user_busy`, `select_menu_would_raise_window`, `automation_consent_required`, `window_not_key`, `save_indeterminate` | *documented* | see the tool descriptions | treat as refused / retry later |

Do not branch on message text; it changes between releases. Branch on `code`, `effect`, `escalation`.

---

## 12. Latency measured here (direct or embedded `--no-overlay`; TextEdit/Calculator)

| Call | Time |
|---|---|
| `list_windows {pid}` | 0.02–0.13 s |
| `get_window_state`, no screenshot (15-node TextEdit window) | 0.01–0.05 s; `query` 0.02 s on TextEdit, 0.16–0.22 s on Calculator |
| `get_window_state` + screenshot to file | 0.37 s (`tree_format:"both"`); 0.15 s capture-only; inline 400 px PNG 0.065 s |
| diff read `since:"latest"` | 0.02–0.17 s |
| `click` by token (AXPress / focus) | 0.48–0.50 s default; **0.15–0.16 s with `post_action_wait:"none"`**; 0.88 s with overlay cursor visible |
| `type_text` (3 / 30 chars, AX insert) | 0.52 / 0.63 s |
| `press_key return` (`post_action_wait:"none"`) | 0.095 s; `delete` default 0.42–0.45 s |
| `hotkey` routed through a menu | 0.05 s (⌘Z), 0.08 s (⌘Q on Calculator), 1.08 s (⌘A); 1.77 s for the refused ⌘⇧Z |
| `invoke_menu` | 1.05 s; `press_key` ⌘Z refused with `menu_path_unavailable` 1.26 s |
| `scroll` 3 lines | 0.55 s |
| `set_value` | 0.43 s |
| `verify_state` (satisfied, 2 samples) | 0.27 s |
| `run_steps` (3 steps + observe) | 1.23 s |
| `launch_app` | Calculator cold 1.2 s, running 0.57 s, new TextEdit instance with a doc 3.4 s (window not ready yet at return) |

Launch-time knobs (*documented*; set them in the daemon's env, no tool can change them):

| Variable | Default | Effect |
|---|---|---|
| `CUA_DRIVER_WINDOW_CHANGE_TIMEOUT_MS` | 1000 (macOS) | Window-watch length. **This also limits the focus-steal guard** that re-fronts the user's app if a target self-activates. Upstream measured 1153 ms → 325 ms (`200`) → 78 ms (`0`). |
| `CUA_DRIVER_WINDOW_CHANGE_POLL_MS` | 50 | Window-watch poll interval |
| `CUA_DRIVER_KEY_GAP_MS` | 8 (range 2–100) | Gap between synthetic key events for the CGEvent typing path: a 185-character string took about 3.65 s at 8 and about 0.98 s at 2 |
| `CUA_DRIVER_BATCH_PACING` | (unset) | `full` keeps full waits inside batches |
| `CUA_DRIVER_DISABLE_SCREENCAPTURE` | off for embedded | Fallback to `/usr/sbin/screencapture` |
| `CUA_DRIVER_FAST_PATH` | `off` | Seeds `fast_path` (`shadow`, `guard`, `on`) |

Prefer `post_action_wait:"none"` per call over shortening the global watch, so the focus guard stays.

### Pixel clicks without `capture_id` (measured 2026-12-18, embedded driver, Dia window 1800×1072 pt on a 2× display)

- `get_window_state` with a screenshot: 0.15 s capped at `max_image_dimension:1000`, 0.12 s full size (3600 px).
- A background pixel `click` with `post_action_wait:"none"`: 0.31–0.36 s, with or without `capture_id`.
- `run_steps` with 6 pixel clicks: 1.96 s, so 0.33 s a click. A batch saves nothing per click.
- A `click` with `x,y` and no `capture_id` is mapped against **this session's last screenshot of the window**, in that screenshot's own pixels: after a capped 1000 px capture, `x,y` read off the capped image hit the right control.
- That still holds after a click consumed that capture's id: the next click without an id, in the same pixels, landed.
- It is per session. Session A took a full-size capture, session B then took a capped one, and A's click in full-size pixels with no id landed where A meant.
- With no screenshot of the window in the session, the driver refuses with `screenshot_context_missing` and sends nothing (its guide). Other refusals before dispatch: `px_frame_mismatch` and `px_capture_unavailable`.
- Wingsuit's `click_point` relies on this: the next click within 2 s of a capture of the window goes with no capture and no window list.

---

## 13. Known limits and gotchas

- **Never front the user's app by accident.**
  - Every form of `open` activates the target.
  - `bring_to_front` steals focus and does not restore it.
  - `move_cursor {scope:"desktop"}` moves the real pointer.
  - `scroll {scope:"desktop"}` uses the real pointer.
  - `get_desktop_state` captures the whole display, against the "only the target window" rule.
  - Wingsuit's `Driver` trait should not expose these except behind the borrow-the-screen flow.
- **Background menus.**
  - Key events never reach a background app's menus; chords become AX menu invocations bound to `window_id`.
  - macOS keeps some items disabled while an app is inactive. The driver then briefly opens the menu so AppKit re-validates the item, and **the menu is visible for a moment**. Some items stay unavailable → `background_unavailable`. For example, Redo was refused here (it was also empty).
  - A disabled Save goes through Apple Events and may prompt for **Automation** consent.
- **Popups, context menus and SwiftUI `Menu`s in a background window covered by another app** are refused (`popup_menu_would_raise_window`, `context_menu_would_raise_window`), because opening them would raise the window. A SwiftUI `Menu` button waits until the user has been idle for 3 s (keyboard) or 0.5 s (pointer), and gives up with `user_busy` after 8 s. Wingsuit's user is often typing, so expect `user_busy`.
- **Electron/Chromium.**
  - Background wheel events and many background keystrokes are dropped.
  - `type_text` into web content is always `unverifiable`.
  - Web `<select>` clicks are refused; use `set_value`.
  - Elements carry `in_web_content`.
  - **Dia (Chromium 159) gives no checked state for page checkboxes, radios or switches** (measured 2026-12-18 on a local page with a ticked and an empty box, a chosen radio and `aria-checked`). The driver's rows have no `value` and `selected:false` for every one. A native AX read gives `AXValue = ""` for both states, also after setting `AXManualAccessibility`, and no other attribute differs. `page` `query_dom` fails (`tool_invocation_failed`) and `get_text` falls back to AX. Dia's own sidebar tabs (native radios) do report `value` `"0"`/`"1"`. Only the pixels show whether a page box is ticked.
  - **`set_value` replaces a page's text field in a background Dia window**, and the page sees it: on a local page an `<input>` holding `jane@example.com1930` read `jane@example.com` after `set_value`, and its `oninput` handler ran with the new value (0.5 s, `effect:"unverifiable"`, `committed:"unproven"`, measured 2026-12-18). ⌘A sent to the page in the background did not select the field's text in a live run.
  - **A page's date or time is filled part by part, with a pause between keys.** It reads as `AXDateField`/`AXTimeField` (Chromium) or `AXDateTimeArea` (Safari) with one `AXIncrementor` per part ("Day Date", "Hours …"; Safari says only "day"). `type_text` into a part's token with `delay_ms` 40 or more sets it in the background in both (measured 2026-12-20 on a local form, about 0.5 s a part, `effect:"unverifiable"`, the new value reads back). Without a delay only the first key lands, which is why an earlier measurement called these fields unreachable. `set_value` on the field or a part changes nothing, and `type_text` into the whole field is `refused` (`target_focus_unconfirmed`).
  - **A Safari `<select>` takes its option typed.** `set_value` goes through Apple Events and fails with `tool_invocation_failed` whose text names `automation_consent_required` when Safari may not be scripted. `type_text` of the option's name into the closed control's token picks it in the background (0.7 s, reads back). In Chromium `set_value` works (0.6 s).
  - Chrome pages have a separate typed browser toolset (`get_browser_state`, `browser_*`) that drives a driver-owned profile over CDP. Attaching to the user's own logged-in profile is a gated "residual boundary".
- **Canvas or custom-drawn apps** have empty or useless trees. Use pixel `x,y` from the window screenshot. Some need a foreground moment.
- **`elements_complete` is usually `false`**, because closed menus are never walked. The absence of an element is never proof.
- **Coordinates:** element `frame` is in screen points, `screenshot_frame` and action `x,y` are window-screenshot pixels (2x here), and `zoom` uses its own image space (`from_zoom:true`). Re-capture after any window move or resize.
- **The window watch attributes unrelated windows to actions.** This was observed with the user's browser and the Dock. It is noise for verification and a privacy leak for LLM prompts (section 0, finding 6). `verify_state.observed_json` and tree reads contain field **values**; apply blackout before anything leaves the eyes component.
- **`hotkey`/`press_key` need a window.** A windowless app gets `window_target_not_found`, so you cannot ⌘Q an app with no windows; `kill_app` is SIGKILL.
- **Closing a window by AXPress on its close button** returned `unverifiable`. The window stayed listed off-screen for a moment, then disappeared.
- **Undo semantics:** see section 0, finding 4. AX insertions bypass the app's undo stack in TextEdit.
- **Private APIs** (SkyLight event posting, `_AXUIElementGetWindow`, no-raise activation) may break on macOS updates. Releases ship about daily. Pin a version and run the fixture tests on every bump.
- **Two standalone-mode gotchas:** an auto-launched `CuaDriver.app` daemon stays running after the MCP client exits (stop it with `cua-driver stop`), and it does not inherit the spawning process's env (telemetry, knobs).
- **The driver's own guidance pushes toward the foreground.** The `initialize` `instructions` say: Stay in the background; `delivery_mode:"foreground"` only if refused/unverifiable. `hint` texts suggest the same. `run_steps` has `foreground_fallback` (default `false`), which retries a refused step in the foreground and may move the pointer. Wingsuit must never set `foreground_fallback`, and must not pass the server's `instructions` or `hint` text to its LLM unedited: both conflict with the zero-stolen-focus rule.
- **Deprecated, due for removal after 2026-11-26 and still present in 0.76.3:** `get_accessibility_tree`, `replay_trajectory`, `install_ffmpeg`. Do not use them.

---

## 14. cua-bench and OSWorld on macOS

`cua-bench` (`libs/cua-bench`, MIT, CLI `cb`) runs benchmark tasks in sandboxes that it starts itself: gVisor/runc containers or QEMU/Lume VMs. It drives each sandbox through `cua-spacesd` and cua-driver inside the guest. Cua Cloud has ended, so `--on local` is the only target.

Its OSWorld adapter (`libs/cua-bench/tasks/osworld`) runs OSWorld-Verified: 369 tasks from a pinned upstream commit, Apache-2.0. It runs only on the `ghcr.io/trycua/bench-osworld` image, which is Ubuntu 22.04 GNOME and **linux/amd64 only**. That image runs as a container (supervisord; the `os`-domain tasks are marked degraded) or as a QEMU VM. On this Apple-Silicon Mac the image would run under amd64 emulation; the repo ships "parity-emulated" evidence for that. The tasks exercise Linux apps, not macOS ones.

macOS guests exist: `--kind vm`, `--image macos:tahoe` via Lume, local only, for custom tasks with `os_type:"macos"`. I found no OSWorld-style macOS task set in the repo; the bundled datasets are `cua-bench-basic`, `cua-bench-kicad` and `cua-bench-workflows`. cua-bench also never drives the host desktop, so it cannot measure Wingsuit's core promise: background actions on the user's own screen while they keep working.

**Conclusion:** cua-bench can run OSWorld, but as Linux tasks, not macOS. For macOS evals Wingsuit needs its own host-side fixtures, or custom cua-bench tasks in a Lume macOS VM.

---

## 15. Fixture index (`docs/reference/cua-driver-fixtures/`)

Each `*.json` is `{"_note"?, "request", "response", "elapsed_s", "frontmost_unchanged"?}`, where `request`/`response` are the exact JSON-RPC objects.

Redactions:
- home and temp paths → `/Users/USER`, `/tmp/wingsuit-probe`;
- the host app's identity → `com.example.host`;
- other apps' window titles → `User document` / `Browser ("Some page")`;
- `list_apps` trimmed to five apps;
- base64 image data elided (`<base64 N chars elided>`), except `get_window_state_capture_inline.json`, which holds a real driver PNG of the probe window.

| Area | Files |
|---|---|
| Protocol | `initialize.json`, `tools_list.json` (all 63 tools, verbatim), `resources_list.json` |
| Discovery | `list_apps.json`, `list_windows_pid.json`, `list_windows_after_close_offscreen.json`, `launch_app_new_instance.json`, `launch_app_cold.json`, `launch_app_already_running.json`, `get_screen_size.json`, `get_config.json` |
| Observation | `get_window_state_both.json`, `get_window_state_markdown.json`, `get_window_state_elements.json`, `get_window_state_diff.json`, `get_window_state_no_change.json`, `get_window_state_query.json`, `get_window_state_capture_file.json`, `get_window_state_capture_inline.json`, `zoom.json`, `verify_state_satisfied.json`, `verify_state_unsatisfied.json`, `window_capture.png` |
| Actions | `click_text_area_focus_confirmed.json`, `click_axpress_unverifiable.json`, `click_post_action_wait_none.json`, `type_text_confirmed.json`, `type_text_with_window_noise.json`, `press_key_return_confirmed.json`, `press_key_delete_unverifiable.json`, `press_key_cmd_z_menu_path_unavailable.json`, `hotkey_cmd_z_routed_to_menu.json`, `hotkey_redo_background_unavailable.json`, `hotkey_select_all_menu_route.json`, `hotkey_quit_menu_route.json`, `invoke_menu_undo_typing.json`, `set_value_text_area_not_committed.json`, `scroll_unverifiable.json`, `run_steps_with_observe.json`, `move_cursor_overlay.json` |
| Sessions / cursor | `start_session.json`, `start_session_hidden_label.json`, `get_session.json`, `list_sessions_two.json`, `end_session.json`, `get_agent_cursor_state.json`, `get_agent_cursor_state_disabled_after_click.json`, `set_agent_cursor_enabled_false.json`, `set_agent_cursor_badge_hide.json` |
| Permissions / health | `check_permissions_direct.json`, `check_permissions_embedded.json`, `health_report_direct.json`, `health_report_embedded_bundle_identity.json` |
| Errors (`errors/`) | `permissions_pending`, `window_id_not_found`, `window_target_not_found`, `stale_element_token`, `stale_element_token_unattributed`, `stale_revision`, `missing_required_field`, `invalid_arguments`, `unknown_tool_permission_denied`, `jsonrpc_unknown_method`, `session_ended`, `facility_unavailable_cursor`, `background_unavailable`, `menu_path_unavailable` |

How the probes were run:
- All writes went to a scratch file opened in a **separate TextEdit instance**: `launch_app` with `creates_new_application_instance:true` and `-ApplePersistenceIgnoreState YES`. The probe checked that this instance's pid and window set were its own before any keystroke, so menu-routed chords could not touch the user's open TextEdit document.
- That instance and a background Calculator were closed afterwards. The scratch file ended empty.

## Sources

- Live captures (this Mac).
- `skill://cua-driver/{SKILL,MACOS,EMBEDDING,RUNTIME,WORKFLOW}.md`, served by the binary.
- `libs/cua-driver/docs/` at `trycua/cua@main` on 2026-12-15: `mcp-protocol-and-skills.md`, `tool-output-format.md`, `action-result-contract.md`, `native-window-sdk-migration.md`, `cursor-themes.md`, `why-cua-driver-uses-mcp-instead-of-uniffi.md`, `macos-background-input-v1-plan.md`, `action-support.md`.
- `libs/cua-driver/scripts/{install.sh,_install-rust.sh,_install-common.sh}`.
- `libs/cua-driver/examples/jev-use/README.md`: a close precedent for Wingsuit's numbered-candidate loop. It uses at most 24 candidates from one `get_window_state`, role classes, risky labels excluded, and background-first, element-bound actions.
- `libs/cua-bench/README.md`, `libs/cua-bench/tasks/osworld/main.py`, `libs/images/bench/osworld/image.json`.
