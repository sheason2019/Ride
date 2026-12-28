---
name: ride-module-authoring
description: Write, validate, probe, maintain, and publish Ride modules (protocol 0.1.2): module.json, AsyncAPI 3.0 contracts, kernel/ext/licenses attribution, WASM/UI/TUI/Foundry modules, CLI self-discovery, local pack/install, and GHCR/oras publish.
---

# Ride Module Authoring (`protocol: "0.1.2"`)

A Ride module is a single installable OCI package (`1 OCI Package = 1 Module`): a `module.json` manifest plus its `.wasm` component and optional `assets/` directory (or `packages` on a zero-WASM meta-package).

Everything an Agent needs to discover, build, validate, probe, debug, and maintain modules **without cloning the `ride` repository** is built directly into the `ride` CLI and Foundry runtime.

## 1. Repo-Free Self-Discovery & Maintenance CLI Loop

Run these commands anywhere—no `ride` checkout required:

```sh
# 1. Read this guide + live built-in kernel channel rules straight from the CLI
ride module spec
ride module spec --channels
ride module spec --json

# 2. Export the exact host WIT contracts for native WASM builds
mkdir -p wit/deps
ride module spec --wit kernel > wit/kernel.wit
ride module spec --wit ratatui > wit/deps/ratatui.wit

# 3. Fetch & cache any external oci:// AsyncAPI schema refs (also runs automatically on check/pack/install/dev)
ride module pull-deps ./my-module

# 4. Validate manifest, WASM component, assets confinement, and license declaration
ride module check ./my-module --manifest-only       # before compiling .wasm
ride module check ./my-module                       # full local pack validation
ride module check ./my-module --online --json       # also check Central authority & schema drift warnings

# 4. Install or hot-reload against a running Central
ride module install ./my-module
ride module dev ./my-module

# 5. Self-verify live subscriptions, HTTP endpoints, logs, and About license aggregation
ride module probe <module-id> --channel kernel/ext/licenses
ride module probe <module-id> --channel <ns>/rpc --payload '{"op":"ping"}'
ride module probe <module-id> --http / --method GET
ride module logs <module-id> --tail 100
ride about

# 6. Export an installed module's UTF-8 manifest and assets to iterate offline
ride module export <module-id> ./draft
```

In-repo template starting point: `templates/kernel-wasm/` (includes `kernel/ext/licenses`) and `templates/ghcr-publish.yml` (deterministic CI pack + `oras` publish).

## 2. Module Forms (`1 OCI Package = 1 Module`)

| Form | Manifest shape | Runs where | Build needed |
| --- | --- | --- | --- |
| **Native Isomorphic WASM** | `wasm: "*.wasm"` implementing `ride:kernel/ride-module@0.1.2` + `asyncapi` (`channels` + `operations`) | Runs on Central (`node-info().role == central`) and Peer (`peer`) from one component via `module-guest::start(ctx)` | Rust + `wasm32-wasip3` target (desktop/Linux) |
| **Native WASM + Web UI** | Same as above + `wasi:http/handler@0.3.0` export + `assets: "ui"` (served on Central's single HTTP(S) port under `/mods/<ticket>/<storage_key>/*`) | Desktop GUI, remote Linux Central, Android embedded Central (pre-built OCI) | Rust + `wasm32-wasip3`; plain HTML/JS or optional framework build |
| **Ratatui TUI View** | Guest WASM imports `ride:ratatui/host@0.1.2` and `ride:ratatui/dom@0.1.2` when `ctx.node-info().role == peer` and `ctx.has-extension("ride:ratatui@0.1.2")` | Desktop and remote Linux centrals with a Ratatui peer | Rust + `wasm32-wasip3` + `ride module spec --wit ratatui > wit/deps/ratatui.wit` |
| **Zero-Toolchain JS Module (Foundry)** | `wasm: "ride_js_runtime.wasm"`, `assets: "assets"` (`assets/main.js` + optional `assets/ui/**`) | Authored, checked, packed, installed, and probed live inside any Ride Agent via `foundry_*` tools | None (no Rust or Node toolchain required) |
| **Zero-WASM Meta-Package** | `packages: [{ "package": "<canonical-id>", "version": "0.1.0" }]` (no `wasm` field) | Expands to preset module packages on install | None |

Note: every executable module MUST declare `"wasm"`. Zero-WASM manifests without `"packages"` are rejected by `ModuleManifest::parse`.

## 3. `module.json` & AsyncAPI 3.0 Contract

`module.json` is parsed with strict `deny_unknown_fields`:

```json
{
  "id": "local/my-module",
  "version": "0.1.0",
  "protocol": "0.1.2",
  "essential": false,
  "wasm": "my_module.wasm",
  "assets": "ui",
  "asyncapi": {
    "asyncapi": "3.0.0",
    "info": { "title": "My Module", "version": "0.1.0" },
    "channels": {
      "rpc": {
        "address": "my-module/rpc",
        "x-default-permissions": "approve",
        "x-allow-list": [],
        "messages": {
          "request": { "payload": { "type": "object" } },
          "reply": { "payload": { "type": "object" } }
        }
      },
      "kernelExtLicenses": {
        "address": "kernel/ext/licenses"
      }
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
      "on_licenses": {
        "action": "receive",
        "x-mode": "gather",
        "x-locality": "any",
        "channel": { "$ref": "#/channels/kernelExtLicenses" }
      }
    }
  }
}
```

- `id` — canonical module identity (`local/<name>` or `<registry>/<owner>/<repo>`).
- `version` — SemVer string (also published as the OCI tag `org.opencontainers.image.ref.name`).
- `protocol` — must be exactly `"0.1.2"`; the kernel rejects any other value at parse time.
- `essential` — platform modules only. Third-party modules must not declare `"essential": true`.
- `wasm` — module-relative `.wasm` path (omitted only on zero-WASM meta-packages declaring `packages`).
- `assets` — optional relative directory unpacked read-only to `/assets` in the sandbox.
- `asyncapi` — AsyncAPI 3.0.0 contract (`channels` + `operations`). Every inbound subscription (`"action": "receive"`) and outbound call (`"action": "send"`) must be declared here with `x-mode` (`request`, `request_stream`, `gather`, `publish`, `liveliness`, `virtual`) and `x-locality` (`any`, `local`, `central`).
- **Channel authority & permissions**:
  - For `request` / `request_stream`, `"action": "receive"` is the single authority; for `gather` / `publish` / `liveliness`, `"action": "send"` is the single authority.
  - Authorities control access with `x-default-permissions: "allow" | "approve" | "reject"` (default `"reject"`) and `x-allow-list: ["<canonical-module-id>"]`.
  - Reserved host namespaces (`kernel/**`, `tauri/**`, `ratatui/**`, `host/**`) are owned exclusively by the kernel; guest modules can never claim authority over them.
- **Authoring-time external `$ref` (bundled into self-contained OCI packages)**:
  - Reference upstream schemas once instead of copy-pasting them: use relative paths (`../ride-std-agent/module.json#/asyncapi/components/schemas/AgentEvent`) inside a multi-module repo, or cloud-native `oci://ghcr.io/<owner>/<repo>:protocol-0.1.2#/asyncapi/components/schemas/<Type>` outside the repo (tagless `oci://` refs default to `:protocol-0.1.2`; `ride module pull-deps` / `check` / `pack` / `install` / `dev` fetch only the small `module.json` metadata layer into `<home>/cache/asyncapi-oci/`).
  - You can alias imported schemas to avoid name collisions (e.g. `"AgentInfo": { "$ref": "...#/asyncapi/components/schemas/AgentView" }`) or reference an upstream channel directly (authority-only `x-default-permissions` / `x-allow-list` are stripped automatically).
  - During `ride_contract::generate!` and OCI packing, all external `$ref`s are dereferenced and tree-shaken into local `#/components/schemas/*` entries so the published `.oci` `module.json` is 100% self-contained. Runtime `ModuleManifest::parse` strictly rejects any unbundled external `$ref`.
- **Runtime compatibility warnings & extensible enums (`"x-open": true`)**:
  - Missing required `request`/`request_stream` providers, `x-mode` mismatches, and dependency cycles block activation.
  - Directional payload schema drift (`Sender → Receiver` across `request`, `request_stream`, `publish`, and `gather`) emits non-blocking warnings on `ModuleView.warnings` (visible in `ride module list`, `ride doctor`, `ride module check --online`, and the GUI Incompatible badge/dialog) while keeping the module running.
  - On subscriber `enum` / `oneOf` schemas that should tolerate future upstream variants without warnings or strict rejections, set `"x-open": true` (`ride_contract` emits `#[serde(other)] Unknown` or `#[serde(untagged)] Unknown(serde_json::Value)`).

## 4. Built-In Extension & Host Channel Wire Contracts

### `kernel/ext/licenses` (`gather`, `x-locality: "any"`, `default_permission: "allow"`)
Declare this receive operation whenever your module links or bundles third-party open-source crates, npm packages, fonts, or static libraries (return `{"dependencies":[]}` if you have zero third-party deps). Replies are validated at runtime against the kernel schema (`name` and `license` are required non-empty strings):

```json
{
  "dependencies": [
    {
      "name": "serde_json",
      "version": "1.0.140",
      "license": "MIT OR Apache-2.0",
      "ecosystem": "cargo",
      "repository": "https://github.com/serde-rs/json",
      "authors": "Erick Tryzelaar, David Tolnay",
      "notice": null
    }
  ]
}
```

### `tauri/ext/entries` (`gather`, `x-locality: "any"`, `default_permission: "allow"`)
Advertise a top-level shell entry under "进入服务器":
```json
{ "title": "My App", "title_i18n": { "zh": "我的应用" }, "order": 50 }
```

### `chat/ext/miniapps` (`gather`, `x-locality: "any"`, `default_permission: "allow"`)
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
- `agent/ext/tool-catalog` (`gather`, `x-locality: "local"`): reply `{ "specs": [{ "name": "...", "description": "...", "input_schema_json": "...", "display": { ... } }] }`.
- `agent/ext/tool-execute/<module-id>` (`request`, `x-locality: "central"`, `"x-allow-list": ["ghcr.io/sheason2019/ride-std-agent"]`): request `{ agent_id, call_id, tool_name, arguments_json, vision, group?, output_sink? }`; reply `{ "content_json": "[{\"Text\":\"...\"}]", "is_error": false }`.
- `agent/ext/instruction` (`gather`, `x-locality: "local"`): reply `{ "sections": [{ "id": "...", "priority": 50, "content": "..." }] }`.

### Kernel Virtual & Lifecycle Channels
- Virtual host permissions (`"action": "send"`, `"x-mode": "virtual"`, `"x-locality": "local"`, approval-gated): `kernel/host/fs`, `kernel/host/exec`, `kernel/host/env`, `kernel/clipboard/read`, `kernel/clipboard/write`.
- Shared config: `kernel/config/<section>` (`request`, `central`, approval-gated) and `kernel/config/reload`.
- Lifecycle: `kernel/flush` (`publish`, `local`, `allow`).
- Run `ride module spec --channels` or `ride module spec --json` to inspect the live table compiled into this `ride` binary.

## 5. Sandbox & WebView CSP Iron Rules

- **Private sandbox (`/module`) & assets (`/assets`)**: every module gets an isolated writable `/module` directory (persists across upgrades until `remove --purge`) and read-only `/assets` containing unpacked package assets. Pure-UI/sandbox-only modules need zero `kernel/host/*` permissions.
- **Central single-port HTTP(S) hosting**: UI assets and HTTP routes export via `wasi:http/handler@0.3.0` and are served under `/mods/<ticket>/<storage_key>/*`. Call backend routes using relative URLs (`fetch('./api/items')`), never hardcoded `http://localhost:...`.
- **Optional shell bridge (`@ride/sdk`)**: UI pages running inside the shell iframe can use `connectHostBridge()` to receive theme, locale, safe-area insets, and navigation state over `postMessage`.
- **Strict per-module CSP**: inline `<script>` blocks and inline DOM event handlers (`onclick=...`) are blocked. Load external scripts with `<script type="module" src="./app.js"></script>` and bind listeners via `addEventListener`. If using Vite, set `build.modulePreload: { polyfill: false }`.

## 6. Deterministic Packing, Toggles & GHCR Publishing

```sh
ride module pack ./my-module -o my-module.oci.tar
# packed ./my-module -> my-module.oci.tar
# manifestDigest sha256:<64hex>

ride module list
ride module info ghcr.io/<owner>/<repo>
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

- [ ] `id` is canonical (`local/<name>` or `<registry>/<owner>/<repo>`); `protocol` is `"0.1.2"`; `essential` is omitted/`false`.
- [ ] Every subscribed and outbound channel is declared under `asyncapi.operations` with accurate `x-mode` and `x-locality`; least-privilege `kernel/host/*` grants only.
- [ ] `kernel/ext/licenses` is declared (`action: "receive"`, `x-mode: "gather"`, `x-locality: "any"`) and accurately lists all third-party dependencies with SPDX expressions (or `{"dependencies":[]}` if none).
- [ ] Web UI uses relative `./api/...` URLs, zero inline `<script>`, and zero inline `on*=` attributes.
- [ ] `ride module check ./my-module` (and `--online` against Central when available) passes with zero errors and no unexpected warnings.
- [ ] After `ride module install`, verify `ride module probe <id> --channel kernel/ext/licenses` (plus `--http /` or `<ns>/rpc` as applicable), `ride module logs <id>`, and `ride about`.
- [ ] GHCR releases push both `<version>` and `protocol-0.1.2` tags.
