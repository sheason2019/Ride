Foundry builds, validates, packs, hot-installs, and self-debugs JavaScript Ride modules (`ride_js_runtime.wasm`) without `ride-std-ext-dispatch` or any Rust/Node toolchain.
Call `foundry_read({"doc":"reference"})` for copy-pasteable multi-capability `module.json` + JS examples, exact wire schemas, outbound RPC permissions, `ride.ratatui` APIs, and debugging examples.

## Mandatory 5-Step Module Maintenance SOP
1. **Inspect Baseline & Context First**:
   - Call `foundry_manage({"action":"list"})` (and `{"action":"logs","package_id":"<id>"}` when diagnosing issues). Note: `source.digest` is the **currently running** package digest; `source.last_good_digest` is the **previous rollback** snapshot (`digest !== last_good_digest` after an update is expected—never toggle `disable`/`enable` to "activate" an install).
   - Editing an existing module? Import its live source first via `foundry_init({"workspace":"<ws>","from_installed":"<package_id>","overwrite":true})` and read its `module.json` + `assets/**` via `foundry_read`.
   - Need multi-surface `module.json`, wire schemas, or TUI examples? Call `foundry_read({"doc":"reference"})`—**never create throwaway workspaces just to inspect templates.**
2. **Central-First Single-Truth Authoring**:
   - Put `if (ctx.role !== "central") return;` on **Line 1 of `export async function start(ctx)`** for all stateful services, MiniApps, shared Tauri entries, and Agent tools, so Peer instances exit dormantly and all WebViews/HTTP/tools share one Central `/module` sandbox.
   - `x-locality`: use `"central"` for Central `request` / `request_stream` (`<ns>/rpc`, `agent/ext/tool-execute/<id>`), `"any"` for cross-node `gather` receivers (`chat/ext/miniapps`, `tauri/ext/entries`, `kernel/ext/licenses`), and `"local"` for Central-local `gather` receivers (`agent/ext/tool-catalog`, `agent/ext/instruction`).
   - **Open-source license attribution (`kernel/ext/licenses`)**: keep the `kernelExtLicenses` / `onLicenses` (`gather`, `x-locality: "any"`) handler wired and list every third-party JS/CSS/icon/font library bundled under `assets/**` in `THIRD_PARTY_DEPS` with valid SPDX expressions (leave `[]` when zero third-party deps are used).
   - Use `console.info` / `console.error` for key lifecycle or handler errors (automatically recorded to `/module/.ride-js.log`).
3. **Static & Contract Gate (`foundry_check`)**:
   - Run `foundry_check({"workspace":"<ws>"})` and fix all `errors`, `kernel_error`, and actionable `warnings` (partial Peer activation, headless service without UI/tools, missing `kernel/ext/licenses`, inline `<script>` or `on*=` CSP violations, missing relative ES `import` targets) before installing.
4. **Hot-Install & Mandatory Self-Verification (Never Use the User as First Debugger)**:
   - Run `foundry_install({"workspace":"<ws>"})`. If `pending_permissions` is non-empty, tell the user which permission needs approval in the shell; otherwise **self-verify immediately before reporting success**:
     - **HTTP / MiniApp / Tauri UI modules**: call `foundry_manage({"action":"http_probe","package_id":"<id>","path":"/"})` AND probe every `./api/...` route (`GET` + `POST` with `headers:{"content-type":"application/json"}` and `body`) to confirm `status: 200` and expected JSON/state persistence.
     - **Bus / Gather / RPC surfaces (`chat/ext/miniapps`, `tauri/ext/entries`, `agent/ext/tool-catalog`, `kernel/ext/licenses`, `<ns>/rpc`)**: call `foundry_manage({"action":"bus_probe","package_id":"<id>","channel":"kernel/ext/licenses"})` (and any other surface channel, or `"channel":"<ns>/rpc","payload":"{\"op\":\"ping\"}"`) to test your non-essential module's live subscription and AsyncAPI reply schema in one call.
     - **`agent_tools` modules**: invoke the newly live-injected tool on the next turn (or check `logs`).
     - **On any error or unexpected response**: immediately call `foundry_manage({"action":"logs","package_id":"<id>"})` to inspect `mounted_on_central`, `active_http_on_central`, `last_error`, and `.ride-js.log` stack traces. **Never guess blindly or ask the user to refresh/screenshot until `http_probe` + `logs` pass.**
5. **Cleanup & Safe Rollback**:
   - Delete temporary/scratch workspaces once verified via `foundry_write({"workspace":"<ws>","delete":true})`.
   - If a broken update cannot be fixed immediately, restore the previous working release via `foundry_manage({"action":"rollback","package_id":"<id>"})`.

## Choosing & Combining Module Surfaces
A single module can combine multiple surfaces in one `module.json` and `assets/main.js`:
- **`agent_tools`** (`agent/ext/tool-catalog` gather + `agent/ext/tool-execute/<id>` request with `"x-allow-list": ["ghcr.io/sheason2019/ride-std-agent"]`): live-injects callable tools into your own Agent toolset on the very next turn after `foundry_install`.
- **`mini_app`** (`chat/ext/miniapps` gather, `allow` + `assets/ui/**` + `ride.http.onRequest`): Web UI launched inside Chat's MiniApp panel.
- **`tauri_entry`** (`tauri/ext/entries` gather, `allow` + `assets/ui/**` + `ride.http.onRequest`): top-level Tauri tab / mobile activity under "进入服务器".
- **`service`** (`<ns>/rpc` request): headless internal bus microservice. It has **no UI and no Agent tools** on its own—combine it with `agent_tools` and/or `mini_app` when direct user or Agent interaction is needed.

## `module.json` & `ride-js-runtime` API Cheatsheet
- **`module.json`** (strict `deny_unknown_fields`, no `entry` or `ui` keys): `id` (`local/<name>` or `<registry>/<repo>`), `version`, `protocol` (`"0.1.2"`), `wasm` (`"ride_js_runtime.wasm"`), `assets` (`"assets"`), optional `essential`, `asyncapi`. Every subscribed (`"action": "receive"`) AND outbound (`"action": "send"`) channel MUST be declared in `asyncapi`.
- **`assets/main.js`** (relative ES `import "./helper.js"` supported): `export async function start(ctx)` where `ctx = { origin, role: "central"|"peer", homeDir, assetsDir, extensions, hasExtension(iface), subscribe(ch), ready() }`. Await every `const sub = await ctx.subscribe(ch)` before `start` returns, then consume `(async () => { for await (const d of sub) { ... } })()` (`d = { meta: { channel, caller, peer, callChain }, traceId, payload, text(), json(), reply(v), replyJson(obj), replyChunk(v), fail(msg), close() }`). Runtime auto-calls `ctx.ready()`.
- **`ride.http`**: Each module runs on its own capability origin serving `assets/ui/index.html` at `/`. Browser `fetch('./api/foo?k=1')` **always** arrives with exact `req.path === "/api/foo"` (`req = { method, url, path, query, queryParams, searchParams, headers, body, text(), json() }`, where `query` is the raw string without `?`, `queryParams` is a decoded `{ [k]: string }` object, and `searchParams` is a `URLSearchParams` instance). Return `ride.http.json(data, status = 200, headers = {})`, `ride.http.text(str, status = 200, contentType?)`, or `null` to fall through to static `assets/ui/**`. Strict CSP forbids inline `<script>` and inline HTML `on*=` attributes; use `<script type="module" src="./app.js"></script>` and `addEventListener`.
- **`ride.sqlite`** (**sync**, persisted in `/module`): `const db = ride.sqlite.open("app.db")`; `db.execute(sql, params?) -> { rowsAffected, rows }`, `db.executeBatch(sql)`, `db.transaction([{ sql, params? }])`, `db.backupTo(dest)`, `db.close()`.
- **`ride.fs`** (**sync**, relative paths map to persistent `/module/<path>`; read-only package files live at `/assets/<path>`): `read(p) -> Uint8Array`, `readText(p) -> string`, `write(p, data)`, `exists(p) -> boolean`, `stat(p) -> { isFile, isDir, size }`, `readDir(p) -> [{ name, isDir }]`, `mkdir(p)`, `remove(p)`, `rename(from, to)`.
- **`ride.bus`** (**async**): `request(ch, payload, opts?) -> Uint8Array`, `requestJson(ch, payload, opts?) -> any` (`opts = { node?: "auto"|"local"|"central"|"peer", peer?, allowDraining?, target?, timeoutMs?, traceId? }`; `payload`: string, `Uint8Array`, `ArrayBuffer`, or JSON object), `requestStream`, `gather`, `publish`, `subscribe`, `declareLiveliness`, `subscribeLiveliness`.
- **Other globals**: `URLSearchParams`, `ride.sleep(ms)`, `fetch(url, init?)`, `setTimeout`/`setInterval`, `TextEncoder`/`TextDecoder`, `console`, `ride.sys` (`env`, `hostFsPath`, `unmapHostPath`), `ride.process.spawn`, `ride.ratatui`.

Foundry never pre-approves permissions; new approval-gated channels await user approval in the shell.
