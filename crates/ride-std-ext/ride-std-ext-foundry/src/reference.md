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
      },
      "kernelExtLicenses": { "address": "kernel/ext/licenses" }
    },
    "operations": {
      "serveRpc": { "action": "receive", "channel": { "$ref": "#/channels/serviceRpc" }, "x-mode": "request", "x-locality": "central" },
      "onMiniapps": { "action": "receive", "channel": { "$ref": "#/channels/chatExtMiniapps" }, "x-mode": "gather", "x-locality": "any" },
      "onToolCatalog": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolCatalog" }, "x-mode": "gather", "x-locality": "local" },
      "serveToolExecuteSelf": { "action": "receive", "channel": { "$ref": "#/channels/agentExtToolExecuteSelf" }, "x-mode": "request", "x-locality": "central" },
      "onLicenses": { "action": "receive", "channel": { "$ref": "#/channels/kernelExtLicenses" }, "x-mode": "gather", "x-locality": "any" }
    }
  }
}
```

### `assets/main.js`
```js
const THIRD_PARTY_DEPS = []; // Add { name, version, license, ecosystem, repository } for bundled third-party deps.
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
  const licensesSub = await ctx.subscribe("kernel/ext/licenses");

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
  (async () => { for await (const d of licensesSub) d.replyJson({ dependencies: THIRD_PARTY_DEPS }); })();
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
        "summary_key": "x"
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

### `kernel/ext/licenses` (gather reply)
- Declare `{ "action": "receive", "x-mode": "gather", "x-locality": "any" }` on channel `kernel/ext/licenses` (`default_permission: "allow"`) so Ride's About page and `ride about` can credit third-party dependencies.
- Reply is validated by the kernel schema at runtime (`name` and `license` are required non-empty strings): `{ dependencies: [{ name: "pkg", version?: "1.0.0", license: "MIT", ecosystem?: "npm", repository?: "https://...", authors?: "...", notice?: "..." }] }` (or `{ dependencies: [] }` when zero third-party deps are bundled).

## 3. Outbound Bus RPC & Permissions

To call another module's channel (e.g. `other/rpc`), declare an outbound `"action": "send"` operation in `module.json`:
```json
"channels": {
  "otherRpc": { "address": "other/rpc" }
},
"operations": {
  "callOther": { "action": "send", "channel": { "$ref": "#/channels/otherRpc" }, "x-mode": "request", "x-locality": "central" }
}
```
Then invoke:
```js
const data = await ride.bus.requestJson("other/rpc", { op: "ping" }, { node: "central", timeoutMs: 30000 });
```
- **`default_permission: "allow"`**: auto-allowed (e.g. `chat/ext/miniapps`, `tauri/ext/entries`, `kernel/ext/licenses`, `agent/ext/tool-catalog`).
- **`default_permission: "approve"`**: requires user approval in the shell unless the caller ID is in the provider's `"x-allow-list"`.
- **Authority polarity (`gather` / `publish` / `liveliness` vs `request`)**:
  - For `request` / `request_stream`, `"action": "receive"` is the single channel owner and `"action": "send"` is for callers.
  - For `gather` / `publish` / `liveliness`, `"action": "send"` is the **single channel owner** (e.g. `ride-std-chat` owns `chat/ext/miniapps`, `ride-std-agent` owns `agent/ext/*`) and `"action": "receive"` is for contributors/subscribers. Third-party modules contribute via `"action": "receive", "x-mode": "gather"` and can only `"action": "send", "x-mode": "gather"` on extension channels they define themselves (`<my-ns>/ext/*`).
- **`x-locality` guide**: `"central"` for Central RPCs (`request` / `request_stream`); `"any"` for cross-node `gather` (`chat/ext/miniapps`, `tauri/ext/entries`); `"local"` only when caller and handler always run on the same node (`agent/ext/tool-catalog`).
- Foundry never pre-approves permissions on install.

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
- Unavailable on `essential: true` modules.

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
