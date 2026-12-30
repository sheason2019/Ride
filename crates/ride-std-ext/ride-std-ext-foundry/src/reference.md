# Foundry & `ride-js-runtime` Reference

## 1. Multi-Capability Module Example (`agent_tools` + `mini_app` + `service`)

A single module can expose Agent tools (live-available on the next turn for self-testing), a Chat MiniApp UI, and an internal RPC service—all backed by **one** Central `/module` sandbox.

### `module.json`
```json
{
  "id": "local/counter",
  "version": "0.1.0",
  "protocol": "0.1.2",
  "wasm": "ride_js_runtime.wasm",
  "assets": "assets",
  "asyncapi": {
    "asyncapi": "3.0.0",
    "info": { "title": "Counter", "version": "0.1.0", "description": "Counter service + MiniApp + Agent tool" },
    "channels": {
      "serviceRpc": {
        "address": "counter/rpc",
        "description": "Counter RPC endpoint",
        "x-default-permissions": "approve"
      },
      "chatExtMiniapps": { "address": "chat/ext/miniapps" },
      "agentExtToolCatalog": { "address": "agent/ext/tool-catalog" },
      "agentExtToolExecuteSelf": {
        "address": "agent/ext/tool-execute/local/counter",
        "description": "Execute counter tools for the agent",
        "x-default-permissions": "approve",
        "x-allow-list": ["ghcr.io/sheason2019/ride-std-agent"]
      }
    },
    "operations": {
      "serveRpc": { "action": "receive", "channel": { "$ref": "#/channels/serviceRpc" }, "x-mode": "request", "x-locality": "central" },
      "onMiniapps": { "action": "receive", "channel": { "$ref": "#/channels/chatExtMiniapps" }, "x-mode": "gather", "x-locality": "any" },
      "onToolCatalog": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolCatalog" }, "x-mode": "gather", "x-locality": "local" },
      "serveToolExecuteSelf": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolExecuteSelf" }, "x-mode": "request", "x-locality": "central" }
    }
  }
}
```

### `assets/main.js`
```js
const EXEC_CHANNEL = "agent/ext/tool-execute/local/counter";
const TOOL_SPEC = {
  name: "counter_op",
  description: "Increment, decrement, get, or list counters.",
  input_schema_json: JSON.stringify({
    type: "object",
    required: ["op"],
    properties: { op: { type: "string", enum: ["inc", "dec", "get", "reset", "list"] }, key: { type: "string" }, by: { type: "number" } },
  }),
};

export async function start(ctx) {
  // Always guard line 1 for Central-owned state/HTTP/tools so Peers stay dormant.
  if (ctx.role !== "central") return;

  const db = ride.sqlite.open("counter.db");
  db.executeBatch("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v INTEGER NOT NULL)");
  const runOp = (op, key = "default", by = 1) => {
    if (op === "list") return Object.fromEntries(db.execute("SELECT k, v FROM kv").rows);
    const cur = db.execute("SELECT v FROM kv WHERE k = ?", [key]).rows[0]?.[0] ?? 0;
    const next = op === "inc" ? cur + by : op === "dec" ? cur - by : op === "reset" ? 0 : cur;
    if (op !== "get") db.execute("INSERT INTO kv (k, v) VALUES (?, ?) ON CONFLICT(k) DO UPDATE SET v = excluded.v", [key, next]);
    return { key, value: next };
  };

  ride.http.onRequest(async (req) => {
    if (req.path === "/api/counter" && req.method === "GET") {
      return ride.http.json({
        ok: true,
        result: req.queryParams.key ? runOp("get", req.queryParams.key) : runOp("list"),
      });
    }
    if (req.path === "/api/counter" && req.method === "POST") {
      const b = req.json() || {};
      return ride.http.json({ ok: true, result: runOp(b.op || "inc", b.key, b.by) });
    }
    return null; // fall through to static assets/ui/**
  });

  const rpcSub = await ctx.subscribe("counter/rpc");
  const miniSub = await ctx.subscribe("chat/ext/miniapps");
  const catSub = await ctx.subscribe("agent/ext/tool-catalog");
  const execSub = await ctx.subscribe(EXEC_CHANNEL);

  (async () => { for await (const d of rpcSub) { const b = d.json() || {}; d.replyJson(runOp(b.op || "list", b.key, b.by)); } })();
  (async () => { for await (const d of miniSub) d.replyJson({ miniapps: [{ id: "counter", title: "Counter", path: "/", order: 20 }] }); })();
  (async () => { for await (const d of catSub) d.replyJson({ specs: [TOOL_SPEC] }); })();
  (async () => {
    for await (const d of execSub) {
      const req = d.json();
      const args = JSON.parse(req.arguments_json || "{}");
      d.replyJson({ content_json: JSON.stringify([{ Text: JSON.stringify(runOp(args.op, args.key, args.by)) }]), is_error: false });
    }
  })();
}
```

## 2. Exact Wire Payload Schemas

### `agent/ext/tool-catalog` (gather reply)
```json
{
  "specs": [
    {
      "name": "my_tool",
      "description": "What this tool does",
      "input_schema_json": "{\"type\":\"object\",\"properties\":{\"x\":{\"type\":\"string\"}}}",
      "display": {
        "style": "Prose",
        "tail_preview": false,
        "label": "Run Tool",
        "label_i18n": { "zh": "执行工具" },
        "running_label": "Running Tool",
        "running_label_i18n": { "zh": "正在执行工具" },
        "summary_key": "x",
        "location_key": "path"
      }
    }
  ]
}
```
- `display` is optional (`null` allowed); `style` is `"Code" | "Prose" | "Path"`.

### `agent/ext/tool-execute/<module-id>` (request & reply)
- Request: `{ agent_id, call_id, tool_name, arguments_json, vision, group?, output_sink? }`
- Reply: `{ content_json: JSON.stringify([{ Text: "result" }]), is_error: false }`

### `agent/ext/instruction` (gather reply)
- Request: `{ agent_id, group?, context_window? }`
- Reply: `{ sections: [{ id: "my-section", priority: 50, content: "..." }] }`

### `chat/ext/miniapps` (gather reply)
- Reply: `{ miniapps: [{ id: "slug", title: "App", title_i18n?: { "zh": "应用" }, description?: "...", description_i18n?: { "zh": "..." }, icon?: "hash", path: "/", order: 50 }] }`

### `tauri/ext/entries` (gather reply)
- Reply: `{ title: "App", title_i18n?: { "zh": "应用" }, order: 50 }`

### Optional Package-Root `license.json` (Open-Source Attribution)
- To respect open-source licenses without writing runtime boilerplate, place an optional `license.json` next to `module.json` whenever your module declares its own license or bundles third-party open-source JS/CSS/icon/font assets:
  ```json
  {
    "license": "MIT",
    "dependencies": [
      { "name": "pkg", "version": "1.0.0", "license": "MIT", "ecosystem": "npm", "repository": "https://...", "authors": "...", "notice": "..." }
    ]
  }
  ```
- Both `license` and `dependencies` are optional (`license.json` itself may be omitted when zero third-party open-source assets are bundled). Foundry validates `license.json` in `foundry_check` and packs it automatically into OCI layer `application/vnd.ride.license.v1+json` so `ride about` and the shell About view display it.

## 3. Outbound Bus RPC, Complete `ride.bus` / Host APIs & Permissions

To call or subscribe to another module's channel (inspect its full contract first via `foundry_manage({"action":"manifest","package_id":"<installed-id-or-oci://spec>"})`; tagless `oci://` refs default to `:protocol-0.1.2`, and `:semver` / `@sha256:<hex>` are supported), declare the matching operation in a **self-contained** `module.json`. Foundry does not bundle external `$ref`s—inline only the message schemas you validate under `components.schemas` (referencing them locally via `#/components/schemas/<Type>`), or omit `messages` to skip payload validation; add `"x-open": true` on subscriber `enum`/`oneOf` schemas (directly or next to local `$ref`) to avoid schema-drift warnings when upstream adds variants:
```json
"channels": {
  "otherRpc": {
    "address": "other/rpc",
    "messages": {
      "request": { "payload": { "type": "object", "required": ["op"], "properties": { "op": { "type": "string" } } } },
      "reply": { "payload": { "$ref": "#/components/schemas/OtherReply", "x-open": true } }
    }
  },
  "agentEvents": { "address": "agent/events/bus" }
},
"operations": {
  "callOther": {
    "action": "send",
    "channel": { "$ref": "#/channels/otherRpc" },
    "x-mode": "request",
    "x-locality": "central",
    "x-optional": true,
    "messages": [{ "$ref": "#/channels/otherRpc/messages/request" }],
    "reply": { "channel": { "$ref": "#/channels/otherRpc" }, "messages": [{ "$ref": "#/channels/otherRpc/messages/reply" }] }
  },
  "onAgentEvents": { "action": "receive", "channel": { "$ref": "#/channels/agentEvents" }, "x-mode": "publish", "x-locality": "local" }
},
"components": {
  "schemas": {
    "OtherReply": {
      "oneOf": [
        { "type": "object", "required": ["Ok"], "additionalProperties": false, "properties": { "Ok": { "type": "string" } } }
      ]
    }
  }
}
```
- **`x-default-permissions: "allow"`**: auto-allowed (e.g. `chat/ext/miniapps`, `tauri/ext/entries`, `agent/ext/tool-catalog`).
- **`x-default-permissions: "approve"`**: modules always mount and run immediately inside their sandbox without install-time blocking; all runtime bus and virtual capabilities (`kernel/host/fs`, `kernel/host/exec`, etc.) are dynamically permission-gated and prompt interactively on demand (unless the caller ID is in `"x-allow-list"`), taking effect immediately with zero module restart.
- **Self-service `ensure` API (`ride.permissions`)**: call `await ride.permissions.check(perm)` (non-blocking) or `await ride.permissions.ensure(perm, { detail?, guide? })` (returns `{ granted, status: "granted"|"promptable"|"denied"|"needs_settings"|"undeclared", decision, default_permission, settings_route }`). When `status === "needs_settings"`, guide the user to open `settings_route` (`/central/modules/<encoded_id>?permission=<encoded_perm>`) via `@ride/sdk` (`sdk.permissions.openSettings(perm)`) or TUI (`surface.navigate(settings_route)`).
- **Authority polarity (`gather` / `publish` / `liveliness` vs `request`)**:
  - For `request` / `request_stream`, `"action": "receive"` is the single channel owner and `"action": "send"` is for callers.
  - For `gather` / `publish` / `liveliness`, `"action": "send"` is the **single channel owner** (e.g. `ride-std-chat` owns `chat/ext/miniapps`, `ride-std-agent` owns `agent/ext/*`) and `"action": "receive"` is for contributors/subscribers. Third-party modules contribute via `"action": "receive", "x-mode": "gather"` and can only `"action": "send", "x-mode": "gather"` on extension channels they define themselves (`<my-ns>/ext/*`).
- **`x-locality` guide**: `"central"` for Central RPCs (`request` / `request_stream`); `"any"` for cross-node `gather` (`chat/ext/miniapps`, `tauri/ext/entries`); `"local"` when caller and handler run on the same node (`agent/ext/tool-catalog`, `agent/ext/instruction`, `kernel/host/*`, `kernel/state/*`, `kernel/flush`).
- Foundry never pre-approves permissions on install. Bumping `version` on hot-upgrade is optional (same version overwrites the package digest).

### Complete `ride.bus` API Reference
All `payload` args accept `string | Uint8Array | ArrayBuffer | JSON object` (objects are JSON-encoded). Errors reject with a standard `Error(message)` string (permission denied, upstream `d.fail(msg)`, or timeout):
- `await ride.bus.request(ch, payload, opts?) -> Uint8Array` / `await ride.bus.requestJson(ch, payload, opts?) -> any`
  `opts = { node?: "auto"|"local"|"central"|"peer", peer?: "<peer-id>", target?: "<canonical-module-id>", allowDraining?: boolean, timeoutMs?: number, traceId?: number }`. (`peer` is required when `node === "peer"`; `target` pins a specific responder module ID.)
- `const chunks = await ride.bus.requestStream(ch, payload, opts?)` → async iterable of `Uint8Array` chunks (`for await (const chunk of chunks) { const text = new TextDecoder().decode(chunk); }`). Server-side streaming handlers call `d.replyChunk(data)` (`string | Uint8Array | JSON object`) zero or more times, then `d.close()` (or `d.fail(reason)`).
- `await ride.bus.gather(ch, payload, opts?) -> Array<{ source: string, ok: true, dataBase64: string } | { source: string, ok: false, error: string }>`
  `opts = { scope?: "all"|"local"|"central", timeoutMs?: number, traceId?: number }`.
- `await ride.bus.publish(ch, payload, opts?) -> void`
  `opts = { target?: "broadcast"|"local"|"central"|"peer", peer?, orderingKey?, congestion?: "drop"|"block", priority?: "real-time"|"interactive-high"|"interactive-low"|"data-high"|"data"|"data-low"|"background", express?: boolean, traceId? }`.
- `const sub = await ride.bus.subscribe(ch)` (identical to `ctx.subscribe(ch)`) → async iterable of deliveries `d`. For `publish` subscriptions, simply consume `d.json()` / `d.text()` and call `d.close()` (do not call `d.reply()`).
- `const tok = await ride.bus.declareLiveliness(ch)` → `{ close() }`; `const evs = await ride.bus.subscribeLiveliness(pattern, history = true)` → async iterable of `{ channel, caller, peer, alive: boolean }`.

### Built-In `kernel/*` Channels, Virtual Grants & Host Globals
- **Virtual permissions** (declare `"action": "send", "x-mode": "virtual", "x-locality": "local"`, approval-gated):
  - `kernel/host/fs` → mounts host FS at `/host` (use `ride.sys.hostFsPath(hostPath)` / `unmapHostPath(guestPath)` with `ride.fs`). Static node metadata (always available, no permission required): `ride.sys.info() -> { role, homeDir, userHome, assetsDir, os, arch, machineCode, connectId }`.
  - `kernel/host/exec` → `const proc = await ride.process.spawn({ command, args?, env?, cwd? }, withStdin = false)` returns `{ events, writeStdin, closeStdin, kill }` where `for await (const ev of proc.events)` yields `{ type: "stdout"|"stderr", data: string }` and `{ type: "exit", code: number }`.
  - `kernel/clipboard/read` & `kernel/clipboard/write` → `ride.ratatui.clipboardReadText()` / `clipboardWrite(text)`.
- **Shared config** (`kernel/config/<section>`, `action: "send", x-mode: "request", x-locality: "central"`, `approve`): `{"op":"get"}` → value|null; `{"op":"set","value":...}` → updates `<home>/config.json` and emits `{"sections":["<section>"]}` on `kernel/config/changed` (`receive`, `publish`, `local`, `allow`). Reload disk config via `kernel/config/reload` (`request`, `central`, `approve`).
- **Peer shared state** (`x-locality: "local"`): `kernel/state/read` (`request`, `allow`: `{"op":"snapshot"}` or `{"op":"get","key":"<k>"}`); `kernel/state/write/<key>` (`request`, `approve`: `{"value":...}`); `kernel/state/changed` (`receive`, `publish`, `local`, `allow`: `{"state":{...},"changed_keys":["<key>"]}`).
- **Reserved namespaces**: `kernel/**`, `tauri/**`, `ratatui/**`, `host/**` are owned exclusively by the kernel—guest modules can never declare authority over them.
- **Lifecycle**: `kernel/flush` (`receive`, `publish`, `local`, `allow`), `kernel/link/up` (`receive`, `publish`, `local`, `allow`).
- **Outbound HTTP (`fetch`)**: `const res = await fetch(url, { method?, headers?, body? })` → `{ ok, status, headers, arrayBuffer(), bytes(), text(), json() }` (no extra `kernel/*` permission required).

### Zero-Bundler Shell UI `postMessage` Bridge & Transparent Surface Convention (`assets/ui/**`)
- **Default transparent background**: Embedded sub-apps MUST keep `html, body` transparent (`background: transparent`) and declare `<meta name="color-scheme" content="light dark">` so they seamlessly inherit the host container's desktop non-fullscreen frosted-glass vibrancy (and fullscreen/mobile ambient canvas).
- **Custom background opt-in**: When a sub-app intentionally needs a custom visual backdrop, set `--ride-app-background: <color>` on `:root` (with `@ride/tokens`/`module.css`) or paint its own root container background explicitly.
- To receive host theme, locale, and mobile safe-area insets inside a MiniApp / Tauri Entry iframe without npm packages:
```js
window.addEventListener("message", (e) => {
  const m = e.data;
  if (!m || typeof m !== "object") return;
  if (m.type === "ride:env" || m.type === "ride:theme") {
    const mode = m.theme?.mode || "light";
    document.documentElement.dataset.theme = mode;
    document.documentElement.style.colorScheme = mode;
  }
  if (m.type === "ride:env" || m.type === "ride:locale") document.documentElement.lang = m.locale || "en";
});
if (window.parent !== window) window.parent.postMessage({ type: "ride:ready" }, "*");
```

## 4. Peer-Local & TUI (`ride.ratatui`)

Only run TUI code when the host advertises `ride:ratatui@0.1.2`:
```js
if (!ctx.hasExtension("ride:ratatui@0.1.2")) return;
ride.ratatui.registerCommand({ id: "my-cmd", label: "Open", routePath: "/my-route", presentation: "page" });
const surfaces = await ride.ratatui.registerRoute({ path: "/my-route", label: "My Tool", placement: "top_bar", presentation: "page", order: 50 });
(async () => {
  for await (const surface of surfaces) {
    const root = surface.createNode("text", { content: "Hello TUI" }, {});
    surface.setRoot(root);
    surface.commit();
  }
})();
```
Available helpers: `ride.ratatui.{registerCommand, registerRoute, log, clipboardWrite, clipboardReadText}` and surface/node ops (`createNode`, `setRoot`, `clearRoot`, `focus`, `blur`, `commit`, `ack`, `navigate`, `openModal`, `closeModal`, `goBack`, `toast`, `requestHostAction`, `events`).

## 5. Self-Debugging & Troubleshooting Playbook (`http_probe` & `logs`)

Always verify live modules yourself after `foundry_install` before asking the user to refresh or screenshot:

### Probe HTML & JSON APIs in-kernel (no port/token needed)
```json
{ "action": "http_probe", "package_id": "local/counter", "method": "GET", "path": "/" }
```
```json
{
  "action": "http_probe",
  "package_id": "local/counter",
  "method": "POST",
  "path": "/api/counter",
  "headers": { "content-type": "application/json" },
  "body": "{\"op\":\"inc\",\"key\":\"smoke\"}"
}
```
- `status: 200` + expected JSON confirms both `ride.http.onRequest` routing and `/module` persistence.
- `404` on `/api/...` means your `ride.http.onRequest` handler returned `null`/`undefined` or threw before registering (check `logs`).

### Probe `gather` & RPC subscriptions on a single module (`bus_probe`)
```json
{ "action": "bus_probe", "package_id": "local/counter", "channel": "chat/ext/miniapps" }
```
```json
{ "action": "bus_probe", "package_id": "local/counter", "channel": "counter/rpc", "payload": "{\"op\":\"list\"}" }
```
- Delivers directly to the target module's active Central subscription (never fans out to other modules) and validates the reply against the channel's AsyncAPI schema — no outbound `gather` declaration needed in `module.json`.
- Supports `request` and `gather` receive channels on non-`essential` modules (to self-test `publish` subscribers, expose a lightweight diagnostic HTTP/RPC route or inspect `logs`).

### Read & clear runtime logs (`.ride-js.log`) + mount diagnostics
```json
{ "action": "logs", "package_id": "local/counter", "tail_lines": 100 }
```
```json
{ "action": "logs", "package_id": "local/counter", "clear": true }
```
- `mounted_on_central: false` -> module is disabled, awaiting permission approval, or failed to start (`last_error`).
- `active_http_on_central: false` -> `start(ctx)` exited early on `central` or failed before registering HTTP.
- `lines` -> bounded rolling ring (64 KiB cap) of `console.{log,info,warn,error,debug}`, timer rejections, startup errors, and HTTP handler exceptions.
- `source.digest` vs `source.last_good_digest` (in `foundry_manage({ "action": "list" })`): `digest` is the **active** package digest; `last_good_digest` is the **previous rollback** snapshot. Differing digests after an upgrade are completely normal—do not run `disable`/`enable` cycles.
- To restore the previous working release immediately: `{ "action": "rollback", "package_id": "local/counter" }`.
