---
name: ride-module-authoring
description: "Write, validate, probe, maintain, and publish Ride modules (protocol 0.1.2): module.json, AsyncAPI 3.0 contracts, optional license.json open-source attribution, WASM/UI/TUI/Foundry modules, CLI self-discovery, local pack/install, and GHCR/oras publish."
---

# Ride Module Authoring (`protocol: "0.1.2"`)

A Ride module is a single installable OCI package (`1 OCI Package = 1 Module`): a `module.json` manifest plus its `.wasm` component, optional `license.json` open-source attribution manifest, and optional `assets/` directory.

Everything an Agent needs to discover, build, validate, probe, debug, and maintain modules **without cloning the `ride` repository** is built directly into the `ride` CLI and Foundry runtime.

## 1. Repo-Free Self-Discovery & Maintenance CLI Loop

Run these commands anywhere—no `ride` checkout required:

```sh
# 1. Fetch verbatim host & WASI WIT contracts into wit/deps/ (for native Rust WASM builds)
RAW="${RIDE_REPO_URL:-https://github.com/sheason2019/Ride}/raw/main"
mkdir -p wit/deps
curl -fsSL "$RAW/crates/ride-kernel/wit/kernel.wit"                     -o wit/deps/kernel.wit
curl -fsSL "$RAW/crates/ride-std/ride-std-provider/wit/deps/http.wit"   -o wit/deps/http.wit    # if exporting wasi:http/handler@0.3.0 or calling fetch
curl -fsSL "$RAW/crates/ride-std/ride-std-provider/wit/deps/clocks.wit" -o wit/deps/clocks.wit  # required by wasi:http or monotonic-clock
curl -fsSL "$RAW/crates/ride-ratatui/wit/ratatui.wit"                   -o wit/deps/ratatui.wit # if rendering a Ratatui TUI view

# 2. Discover installed or remote OCI upstream contracts before writing module.json
ride module list                                                    # installed modules, status, warnings
ride module manifest ghcr.io/sheason2019/ride-std-agent             # complete module.json of an installed module on Central
ride module manifest oci://ghcr.io/acme/billing                     # remote OCI module.json (offline from Central; --refresh bypasses cache)
ride module login ghcr.io                                           # save credentials for private OCI registries

# 3. Pull/refresh oci:// $refs and inspect your compiled self-contained module.json
ride module pull-deps ./my-module                                   # cache oci:// metadata (--refresh re-fetches floating tags)
ride module bundle ./my-module                                      # print compiled self-contained module.json (-o out.json, --refresh)

# 4. Validate manifest, optional license.json, WASM component, and assets confinement
ride module check ./my-module --manifest-only                       # before compiling .wasm
ride module check ./my-module                                       # full local pack validation
ride module check ./my-module --online --json                       # also check Central authority conflicts & schema drift warnings

# 5. Install or hot-reload against a running Central, and manage channel permissions
ride module install ./my-module [--approve <channel>...]            # e.g. --approve agent/session/api,kernel/host/fs
ride module dev ./my-module                                         # watch & hot-install on edit
ride module permissions [<id>]                                      # view grants & pending prompts
ride module grant <id> <channel> allow|ask|deny                     # persist channel grant
ride module approve <request-id> allow-once|allow-always|deny-once|deny-always

# 6. Self-verify live subscriptions, HTTP endpoints, logs, and About license aggregation
ride module probe <module-id> --channel <ns>/rpc --payload '{"op":"ping"}'
ride module probe <module-id> --http / --method GET
ride module logs <module-id> --tail 100
ride about

# 7. Export an installed module's UTF-8 manifest and assets for inspection/editing
#    (binary files such as `.wasm` and images are skipped; re-packing native modules requires supplying the rebuilt `.wasm`)
ride module export <module-id> ./draft
```

## 2. Module Forms (`1 OCI Package = 1 Module`)

| Form | Manifest shape | Runs where | Build needed |
| --- | --- | --- | --- |
| **Native Isomorphic WASM** | `wasm: "*.wasm"` exporting `ride:kernel/module-guest@0.1.2` + `asyncapi` (`channels` + `operations`) | Runs on Central (`node-info().role == central`) and Peer (`peer`) from one component via `module-guest::start(ctx)` | Rust (`rustup target add wasm32-wasip3`) |
| **Native WASM + Web UI** | Same as above + `wasi:http/handler@0.3.0` export + `assets: "ui"` (served on Central's single HTTP(S) port under `/mods/<ticket>/<storage_key>/*`) | Desktop GUI, remote Linux Central, Android embedded Central (pre-built OCI) | Rust + `wasm32-wasip3`; plain HTML/JS or optional framework build |
| **Ratatui TUI View** | Guest WASM imports `ride:ratatui/host@0.1.2` and `ride:ratatui/dom@0.1.2` when `ctx.node-info().role == peer` and `ctx.has-extension("ride:ratatui@0.1.2")` | Desktop and remote Linux centrals with a Ratatui peer | Rust + `wasm32-wasip3` + `wit/deps/ratatui.wit` |
| **Zero-Toolchain JS Module (Foundry)** | `wasm: "ride_js_runtime.wasm"`, `assets: "assets"` (`assets/main.js` + optional `assets/ui/**`) | Authored, checked, packed, installed, and probed live inside any Ride Agent via `foundry_*` tools (no CLI JS runtime bundle needed) | None (no Rust or Node toolchain required) |

Note: every module MUST declare `"wasm"`. Zero-WASM manifests are rejected by `ModuleManifest::parse`.

### Web UI Surface Convention (Transparent by Default)
- **Default transparent background**: Embedded module web UIs (`assets/` served in a Shell iframe) should declare `<meta name="color-scheme" content="light dark">` and keep `html, body` transparent (`background: transparent`) while syncing `document.documentElement.style.colorScheme` to the host `ride:env` / `ride:theme` mode. That way sub-apps automatically inherit the desktop container's non-fullscreen frosted-glass vibrancy and fullscreen/mobile ambient canvas without double-tinting.
- **Custom background opt-in**: When a module intentionally wants a custom backdrop color, declare `--ride-app-background: <color>` on `:root` (honored by `#root` in `@ride/std-ui`) or set an explicit background on the sub-app's root container.

### Minimal Rust WASM Bootstrap (Repo-Free)

Inside your module directory (containing `module.json`), run steps 1–4 verbatim:

1. Export WIT deps into `wit/deps/` (see §1 step 1) and create `wit/world.wit`:
   ```wit
   package local:my-module@0.1.0;

   world my-guest {
       import ride:kernel/bus@0.1.2;
       import ride:kernel/sys@0.1.2;
       // Optional: import ride:kernel/process@0.1.2;
       export ride:kernel/module-guest@0.1.2;
       // Optional (Web UI / HTTP — requires wit/deps/{http,clocks}.wit and impl exports::wasi::http::handler::Guest):
       // export wasi:http/handler@0.3.0;
   }
   ```
2. `Cargo.toml`:
   ```toml
   [package]
   name = "my-module"
   version = "0.1.0"
   edition = "2024"

   [lib]
   crate-type = ["cdylib"]

   [dependencies]
   serde = { version = "1", features = ["derive"] }
   serde_json = "1"
   wit-bindgen = { version = "0.64", features = ["async-spawn", "futures-stream", "inter-task-wakeup"] }
   ```
3. `src/lib.rs`:
   ```rust
   wit_bindgen::generate!({ path: "wit", world: "local:my-module/my-guest@0.1.0", generate_all });

   use exports::ride::kernel::module_guest::Guest as ModuleGuest;
   use ride::kernel::bus::{self, ModuleContext};
   use ride::kernel::sys::NodeRole;
   use wit_bindgen::rt::async_support::spawn_local;

   pub struct MyModule;

   impl ModuleGuest for MyModule {
       async fn start(ctx: ModuleContext) -> Result<(), String> {
           // Guard Central-owned state, RPC services, HTTP APIs, and Agent tools so Peers exit dormantly:
           if ctx.node_info().role != NodeRole::Central {
               return Ok(());
           }
           let mut sub = bus::subscribe("my-module/rpc".into()).await?;
           spawn_local(async move {
               while let Some(d) = sub.next().await {
                   // For `publish` subscriptions, consume `d.payload()` and drop `d` (do NOT call `d.reply()`).
                   d.reply(br#"{"ok":true}"#);
               }
           });
           ctx.ready();
           ctx.wait_teardown().await;
           Ok(())
       }
   }

   export!(MyModule);
   ```
4. Build and package (from the same module directory containing `module.json` with `"wasm": "my_module.wasm"`):
   ```sh
   rustup target add wasm32-wasip3
   cargo build --release --target wasm32-wasip3
   cp target/wasm32-wasip3/release/my_module.wasm ./my_module.wasm
   ride module check . && ride module pack .
   ```

## 3. `module.json` & AsyncAPI 3.0 Contract

`module.json` ignores unknown top-level metadata fields at runtime for forward compatibility (see `docs/compatibility.md`):

```json
{
  "id": "local/my-module",
  "version": "0.1.0",
  "protocol": "0.1.2",
  "shells": {
    "tauri": "^0.1.0"
  },
  "essential": false,
  "wasm": "my_module.wasm",
  "assets": "ui",
  "asyncapi": {
    "asyncapi": "3.0.0",
    "info": { "title": "My Module", "version": "0.1.0" },
    "channels": {
      "rpc": {
        "address": "my-module/rpc",
        "description": "Handle My Module RPC requests",
        "x-default-permissions": "approve",
        "x-allow-list": [],
        "messages": {
          "request": { "payload": { "type": "object" } },
          "reply": { "payload": { "type": "object" } }
        }
      },
      "upstreamBilling": {
        "address": "billing/rpc",
        "messages": {
          "request": { "payload": { "$ref": "oci://ghcr.io/acme/billing:0.1.0#/asyncapi/components/schemas/ChargeReq" } },
          "reply": { "payload": { "$ref": "oci://ghcr.io/acme/billing:0.1.0#/asyncapi/components/schemas/ChargeReply", "x-open": true } }
        }
      },
      "agentEvents": {
        "address": "agent/events/bus",
        "messages": {
          "event": { "payload": { "$ref": "oci://ghcr.io/sheason2019/ride-std-agent#/asyncapi/components/schemas/AgentEvent", "x-open": true } }
        }
      },
      "kernelHostFs": { "address": "kernel/host/fs" }
    },
    "operations": {
      "handle_rpc": {
        "action": "receive",
        "x-mode": "request",
        "x-locality": "central",
        "channel": { "$ref": "#/channels/rpc" },
        "messages": [{ "$ref": "#/channels/rpc/messages/request" }],
        "reply": {
          "channel": { "$ref": "#/channels/rpc" },
          "messages": [{ "$ref": "#/channels/rpc/messages/reply" }]
        }
      },
      "call_billing": {
        "action": "send",
        "x-mode": "request",
        "x-locality": "central",
        "x-optional": true,
        "description": "Charge customer accounts when checkout actions run",
        "channel": { "$ref": "#/channels/upstreamBilling" },
        "messages": [{ "$ref": "#/channels/upstreamBilling/messages/request" }],
        "reply": {
          "channel": { "$ref": "#/channels/upstreamBilling" },
          "messages": [{ "$ref": "#/channels/upstreamBilling/messages/reply" }]
        }
      },
      "on_agent_events": {
        "action": "receive",
        "x-mode": "publish",
        "x-locality": "local",
        "description": "Track agent lifecycle events to refresh local caches",
        "channel": { "$ref": "#/channels/agentEvents" },
        "messages": [{ "$ref": "#/channels/agentEvents/messages/event" }]
      },
      "use_host_fs": {
        "action": "send",
        "x-mode": "virtual",
        "x-locality": "local",
        "description": "Read and write project files inside the user workspace",
        "channel": { "$ref": "#/channels/kernelHostFs" }
      }
    }
  }
}
```

- `id` — canonical module identity (`local/<name>` or `<registry>/<owner>/<repo>`).
- `version` — SemVer string (also published as the OCI tag `org.opencontainers.image.ref.name`).
- `protocol` — Cargo-style SemVer requirement for `ride:kernel` (e.g. `"0.1.2"` or `"^0.1.2"`, evaluated via `version_satisfies` against the host's `PROTOCOL_VERSION`; pure `MAJOR.MINOR.PATCH` only, never `-dev`/`-rc` suffixes).
- `shells` — optional declarative shell compatibility map `{ "<shell-id>": "<semver-req>" }` (e.g. `{ "tauri": "^0.1.0", "ratatui": "^0.1.0" }`). Omit for headless/backend-only modules or when targeting `<= v0.1.2-rc.2` hosts (which rejected unknown top-level keys); mismatched shells surface gentle warnings rather than hard-blocking execution.
- `essential` — platform modules only. Third-party modules must not declare `"essential": true`.
- `wasm` — module-relative `.wasm` path (required for every module).
- `assets` — optional relative directory unpacked read-only to `/assets` in the sandbox.
- `asyncapi` — AsyncAPI 3.0.0 contract (`channels` + `operations`). Every inbound subscription (`"action": "receive"`) and outbound call (`"action": "send"`) must be declared with `x-mode` (`request`, `request_stream`, `gather`, `publish`, `liveliness`, `virtual`), `x-locality`, and optional `"x-optional": true` (marks an outbound `request`/`request_stream` call optional so a missing upstream provider does not block activation).
- **Permission descriptions (shown in GUI/TUI settings & runtime approval prompts)**:
  - Authority channels (permissions you provide): set `channels.<key>.description` explaining what capability this channel provides.
  - External permission operations (permissions you use): set `operations.<name>.description` (or `summary`) explaining **why** this module needs that permission. `ride module check` emits non-blocking warnings when either is missing.
- **`x-locality` guidance**:
  - `"central"` — Central-only RPC/stream endpoints (`<ns>/rpc`, `agent/ext/tool-execute/<id>`, `kernel/config/*`).
  - `"any"` — cross-node `gather` / `publish` channels (`chat/ext/miniapps`, `tauri/ext/entries`, live event broadcasts).
  - `"local"` — same-node channels (`kernel/host/*` virtual grants, `kernel/state/*`, `kernel/flush`, `agent/ext/tool-catalog`, `agent/ext/instruction`).
- **Channel authority & permissions**:
  - For `request` / `request_stream`, `"action": "receive"` is the single authority; for `gather` / `publish` / `liveliness`, `"action": "send"` is the single authority.
  - Authorities control access with `x-default-permissions: "allow" | "approve" | "reject"` (default `"reject"`) and `x-allow-list: ["<canonical-module-id>"]`.
  - Reserved host namespaces (`kernel/**`, `tauri/**`, `ratatui/**`, `host/**`) are owned exclusively by the kernel; guest modules can never claim authority over them.
- **Authoring-time external `$ref` (bundled into self-contained OCI packages)**:
  - Reference upstream schemas once instead of copy-pasting them: use relative paths (`../ride-std-agent/module.json#/asyncapi/components/schemas/AgentEvent`) inside a multi-module repo, or cloud-native `oci://ghcr.io/<owner>/<repo>[:tag|@sha256:<hex>]#/asyncapi/components/schemas/<Type>` outside the repo.
  - Note pointer-root syntax: local refs inside the same `module.json` start with `#/components/schemas/<Type>`, while external file / `oci://` refs point into the full manifest document (`#/asyncapi/components/schemas/<Type>` or `#/asyncapi/channels/<Key>`).
  - Tagless `oci://` refs default to `:protocol-0.1.2` (pin with `:0.1.0` or `@sha256:<hex>` for immutability). `check`, `pack`, `install`, and `dev` auto-pull any uncached `oci://` metadata layers into `<home>/cache/asyncapi-oci/`; pass `--refresh` to `ride module pull-deps`, `bundle`, or `manifest oci://...` to re-fetch floating tags.
  - You can alias imported schemas to avoid name collisions (e.g. `"AgentInfo": { "$ref": "...#/asyncapi/components/schemas/AgentView" }`) or reference an upstream channel directly (authority-only `x-default-permissions` / `x-allow-list` are stripped automatically).
  - During `ride module bundle` and OCI packing, all external `$ref`s are dereferenced and tree-shaken into local `#/components/schemas/*` entries so the published `.oci` `module.json` is 100% self-contained. Runtime `ModuleManifest::parse` strictly rejects any unbundled external `$ref`.
  - **Aligning implementation code with `module.json` (zero kernel codegen lock-in)**: the kernel only validates the self-contained AsyncAPI 3.0 `module.json` and wire payloads—it imposes no language-specific codegen dependency on modules. Run `ride module bundle ./my-module` (for local authoring) or `ride module manifest <installed-id-or-oci://spec>` (or `foundry_manage({"action":"manifest","package_id":"<id-or-oci://spec>"})` inside Foundry) to inspect the complete self-contained contract, write self-contained types/constants in your module's language (Rust `serde` structs, TypeScript/JS, etc.), and verify alignment with `ride module check` and `ride module probe`.
- **Runtime compatibility warnings & extensible enums (`"x-open": true`)**:
  - Missing non-optional `request`/`request_stream` providers, `x-mode` mismatches, and dependency cycles block activation.
  - Directional payload schema drift (`Sender → Receiver` across `request`, `request_stream`, `publish`, and `gather`) emits non-blocking warnings on `ModuleView.warnings` (visible in `ride module list`, `ride doctor`, `ride module check --online`, and the GUI Incompatible badge/dialog) while keeping the module running.
  - On subscriber `enum` / `oneOf` schemas that should tolerate future upstream variants without warnings or runtime rejections, set `"x-open": true` (supported both directly on the schema object and as a sibling next to `"$ref"`, e.g. `{ "$ref": "oci://...#/asyncapi/components/schemas/AgentEvent", "x-open": true }`) and handle unknown variants gracefully in your module code (e.g. `#[serde(other)] Unknown` or `#[serde(untagged)] Unknown(serde_json::Value)` in Rust).

## 4. Open-Source License Attribution (`license.json`) & Extension Channels

### Respecting Open-Source Licenses (Declarative `license.json`)
Ride is built on open-source software and respects upstream licenses. Any module may include an optional, **purely declarative** `license.json` file at the package root (next to `module.json`)—requiring **zero runtime code, zero AsyncAPI declarations, and zero build-time generator scripts**—to:
1. Declare the module's own SPDX license (`"license"`, e.g. `"MIT OR Apache-2.0"`).
2. Credit direct or bundled third-party open-source libraries, engines, fonts, or assets (`"dependencies"`), fulfilling copyright/attribution obligations required by their respective licenses.

```json
{
  "license": "MIT OR Apache-2.0",
  "dependencies": [
    {
      "name": "serde_json",
      "license": "MIT OR Apache-2.0",
      "ecosystem": "cargo",
      "repository": "https://github.com/serde-rs/json"
    }
  ]
}
```

- Maintain `license.json` declaratively on demand: both `"license"` and `"dependencies"` are optional (`version`, `ecosystem`, `repository`, `authors`, and `notice` are all optional per dependency—no need to exhaustively list transitive sub-dependencies or pin patch versions unless required by a specific notice).
- `license.json` itself may be omitted for private, scratch, or Foundry modules that bundle no third-party open-source assets. When publishing or redistributing a module that uses open-source libraries, please keep `license.json` up to date so `ride about` and the shell About view honor the module's license and upstream authors.
- `ride module check`, `ride module pack`, and Foundry validate `license.json` when present (each dependency requires non-empty `name` and SPDX `license`), pack it as-is into OCI layer `application/vnd.ride.license.v1+json`, and populate `org.opencontainers.image.licenses` when `"license"` is set.

### `tauri/ext/entries` (`gather`, `x-locality: "any"`, `x-default-permissions: "allow"`)
Advertise a top-level shell entry under "进入服务器":
```json
{ "title": "My App", "title_i18n": { "zh": "我的应用" }, "order": 50 }
```

### `chat/ext/miniapps` (`gather`, `x-locality: "any"`, `x-default-permissions: "allow"`)
Advertise MiniApp entries inside Chat's MiniApp panel:
```json
{
  "miniapps": [
    {
      "id": "slug",
      "title": "App",
      "title_i18n": { "zh": "应用" },
      "description": "Short summary",
      "icon": "hash",
      "path": "/",
      "order": 50
    }
  ]
}
```

### Agent Extension Channels
- `agent/ext/tool-catalog` (`gather`, `x-locality: "local"`): request `{ "agent_id": "...", "vision": true, "group": null }`; reply `{ "specs": [{ "name": "...", "description": "...", "input_schema_json": "...", "display": { "style": "Prose"|"Code"|"Path", "tail_preview": false, "icon": "...", "label": "...", "label_i18n": { "zh": "..." }, "running_label": "...", "running_label_i18n": { "zh": "..." }, "summary_key": "...", "location_key": "..." } }] }` (`display` is optional).
- `agent/ext/tool-execute/<module-id>` (`request`, `x-locality: "central"`, `"x-allow-list": ["ghcr.io/sheason2019/ride-std-agent"]`): request `{ "agent_id", "call_id", "tool_name", "arguments_json", "vision", "group"?, "output_sink"? }`; reply `{ "content_json": "[{\"Text\":\"...\"}]", "is_error": false }`.
- `agent/ext/instruction` (`gather`, `x-locality: "local"`): request `{ "agent_id": "...", "group": null, "context_window": 128000 }`; reply `{ "sections": [{ "id": "...", "priority": 50, "content": "..." }] }`.

### Kernel Virtual, Config, State & Lifecycle Channels
- **Virtual host permissions** (`"action": "send"`, `"x-mode": "virtual"`, `"x-locality": "local"`, approval-gated, no bus payload): `kernel/host/fs` (mounts host filesystem at `/host`), `kernel/host/exec` (`process.spawn`), `kernel/clipboard/read`, `kernel/clipboard/write`.
- **Shared config** (`kernel/config/<section>`, `request`, `central`, approval-gated):
  - Read: `{"op":"get"}` → section JSON value (or `null` if unset).
  - Write: `{"op":"set","value":<json>}` → writes `<home>/config.json` and publishes `{"sections":["<section>"]}` on `kernel/config/changed`.
  - Reload: `kernel/config/reload` (`request`, `central`, empty/`{}` payload).
- **Peer shared state** (`local`):
  - `kernel/state/read` (`request`, `allow`): `{"op":"snapshot"}` → `{ "<key>": <value>, ... }`, or `{"op":"get","key":"<k>"}` → `<value|null>`.
  - `kernel/state/write/<key>` (`request`, `approve`): `{"value":<json>}` → updates key and publishes `{"state":{...},"changed_keys":["<key>"]}` on `kernel/state/changed`.
- **Lifecycle**: `kernel/flush` (`publish`, `local`, `allow`, empty payload before shutdown), `kernel/link/up` (`publish`, `local`, `allow`, Peer link established).

## 5. Sandbox, HTTP Routing, Logging & WebView CSP Iron Rules

- **Private sandbox (`/module`) & assets (`/assets`)**: every module gets an isolated writable `/module` directory (persists across upgrades until `remove --purge`) and read-only `/assets` containing unpacked package assets. Pure-UI/sandbox-only modules need zero `kernel/host/*` permissions.
- **Central single-port HTTP(S) hosting & `wasi:http/handler@0.3.0`**:
  - The host strips the `/mods/<ticket>/<storage_key>` prefix before invoking `wasi:http/handler@0.3.0`: browser `fetch('./api/items?k=1')` arrives with exact `request.get_path_with_query() == "/api/items?k=1"`.
  - The host does **not** auto-serve static files for native WASM modules—your `HttpHandler::handle` reads and serves static files from `/assets` (e.g. `/` → `/assets/index.html`) alongside `/api/...` routes. (In Foundry JS modules, `ride-js-runtime` serves `/assets/ui/**` automatically whenever `ride.http.onRequest` returns `null`.)
  - Always call backend routes using relative URLs (`fetch('./api/items')`), never hardcoded `http://localhost:...`.
- **Diagnostics & `ride module logs <id>`**:
  - `ride module logs` reports Central mount state (`mounted_on_central`, `active_http_on_central`, `last_error`) and tails `/module/.ride-js.log` (automatically written by `console.*` in Foundry JS modules; native Rust WASM modules can optionally append UTF-8 lines to `/module/.ride-js.log` if they want `ride module logs` to display runtime log lines alongside mount status).
  - `ride module probe` supports `request` and `gather` receive channels (and loopback `--http`) on non-`essential` modules.
- **Shell iframe `postMessage` bridge (zero-bundler compatible)**:
  - Embedded Web UI pages announce readiness via `window.parent.postMessage({ type: "ride:ready", sdkVersion: "..." }, "*")` and receive `window.addEventListener("message", (e) => ...)` events with `e.data.type` in `"ride:env"` (`{ theme: { mode }, locale, platform, insets, shell?: { id, version } }`), `"ride:theme"`, `"ride:locale"`, `"ride:insets"`, `"ride:nav-state"`, `"ride:back"`. (In-repo UI packages wrap this via `@ride/sdk`'s `connectHostBridge()`.)
- **Strict per-module CSP**: inline `<script>` blocks and inline DOM event handlers (`onclick=...`) are blocked. Load external scripts with `<script type="module" src="./app.js"></script>` and bind listeners via `addEventListener`. If using Vite, set `build.modulePreload: { polyfill: false }`.

## 6. Deterministic Packing, Toggles & GHCR Publishing

```sh
ride module pack ./my-module -o my-module.oci.tar
# packed ./my-module -> my-module.oci.tar
# manifestDigest sha256:<64hex>

ride module list
ride module info ghcr.io/<owner>/<repo>
ride module manifest oci://ghcr.io/<owner>/<repo>
ride module enable <id> [--approve <channel>...]
ride module disable <id>
ride module rollback <id>
ride module remove <id> [--purge]
```

Push with `oras` and tag **both** the exact `version` and `protocol-0.1.2`:

```sh
echo "$GHCR_TOKEN" | oras login ghcr.io -u <github-user> --password-stdin
oras cp --from-oci-layout my-module.oci.tar:0.1.0 ghcr.io/<owner>/<repo>:0.1.0
oras tag ghcr.io/<owner>/<repo>:0.1.0 protocol-0.1.2
```

For reproducible installs, share `ghcr.io/<owner>/<repo>@sha256:<manifestDigest>`. Offline sharing attaches `my-module.oci.tar` to a release; recipients install with `ride module install ./my-module.oci.tar`.

## 7. Pre-flight Checklist

- [ ] `id` is canonical (`local/<name>` or `<registry>/<owner>/<repo>`); `protocol` is a valid SemVer requirement matching `0.1.2` (pure `X.Y.Z`, no prerelease); optional `shells` declares any shell-specific version requirement honestly; `essential` is omitted/`false`.
- [ ] Follow `docs/compatibility.md`: additive schema evolution, `"x-open": true` on extensible subscriber enums, graceful degradation on optional shell capabilities.
- [ ] Every subscribed and outbound channel is declared under `asyncapi.operations` with accurate `x-mode` and `x-locality`; least-privilege `kernel/host/*` grants only.
- [ ] If distributing a module or bundling third-party open-source dependencies, include a valid package-root `license.json` declaring the module's license and crediting upstream open-source dependencies per their license terms.
- [ ] Web UI uses relative `./api/...` URLs, zero inline `<script>`, and zero inline `on*=` attributes.
- [ ] `ride module check ./my-module` (and `--online` against Central when available) passes with zero errors and no unexpected warnings.
- [ ] After `ride module install`, verify `ride module probe <id>` (`--http /` or `--channel <ns>/rpc` as applicable), `ride module logs <id>`, and `ride about`.
- [ ] GHCR releases push both `<version>` and `protocol-0.1.2` tags.
