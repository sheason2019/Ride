---
name: ride-module-authoring
description: Write and publish Ride modules: module.json, ESM or iframe UI, central/peer WASM, TUI, local pack/install, GHCR/oras publish, and per-module toggles.
---

# Ride Module Authoring

A Ride module is one installable unit: a `module.json` manifest plus the files it names (UI assets and/or `.wasm`). This skill is the authoring SOP: pick the module form, write the manifest, iterate locally, then pack and share.

Copy a starter from `templates/` next to this file, set its canonical `id` in `module.json`, and edit from there:

- `templates/esm-ui/` — zero-build ESM UI (works everywhere, including Android embedded)
- `templates/iframe-ui/` — zero-build iframe UI speaking the sandbox port protocol directly
- `templates/kernel-wasm/` — Rust central/peer WASM guest against `wit/kernel.wit`
- `templates/ghcr-publish.yml` — GitHub Actions example that packs one module and pushes it to GHCR with `oras`

## 1. Pick the module form

| Form | Manifest shape | Runs where | Build needed |
| --- | --- | --- | --- |
| **ESM UI** (`mode: "esm"`) | `wasm` exposes HTTP (`wasi:http/handler@0.3.0`) and optionally subscribes to `tauri/ext/entries` to advertise a top-level shell entry, paired with `assets: "ui"` | Desktop GUI, remote Linux central, **Android embedded central** | None for plain JS/CSS UI assets + tiny guest WASM |
| **iframe UI** (`mode: "iframe"`) | `wasm` exposes HTTP (`wasi:http/handler@0.3.0`) and optionally subscribes to `tauri/ext/entries` to advertise a top-level shell entry, paired with `assets: "ui"` | Same as ESM UI | None for static HTML/JS; Node + Vite only if you choose a framework build |
| **Isomorphic WASM** | `wasm: "*.wasm"`, optional `assets`, plus `asyncapi` (`channels` + `operations`) | Runs on Central (`NodeRole::Central`) and Peer (`NodeRole::Peer`) nodes from one component via `module-guest::start(ctx)` + `stream<delivery>` subscriptions over AsyncAPI slash-delimited channels (e.g. `provider/llm/stream`, `agent/events/bus`) | Rust + `wasm32-wasip3` target, built on a desktop/Linux machine |
| **Ratatui view** | Guest WASM imports `ride:ratatui/host@0.1.2` and `ride:ratatui/dom@0.1.2` when `ctx.has_extension("ride:ratatui@0.1.2")` on `NodeRole::Peer` | Desktop and remote Linux centrals with a Ratatui peer | Rust + `wasm32-wasip3`, vendoring `wit/deps/ratatui.wit` from `crates/ride-ratatui/wit/ratatui.wit` (no Cargo dependency on `ride-ratatui`) |

Boundary rules:

- **Android embedded central is zero-build for in-device authoring.** Do not try to compile WASM on the device, and do not assume a host filesystem path or shell is reachable from the agent context. Build WASM/UI artifacts on desktop/Linux and install them as finished OCI packages via the central's standard install UI / sync pipeline.
- **Desktop / remote Linux central supports every form**, including central/peer WASM and TUI views, local directory installs, and registry installs.
- There is **no `ride module init` scaffolding and no dev-server/HMR override**: iteration uses the real install pipeline — `ride module dev ./my-module` (or `edit → pack/install → the shell reloads by content hash`). Pure-UI republish is the fast loop (no build step, and the kernel skips recompiling unchanged server WASM).

## 2. `module.json` contract

Single-module schema (`protocol: "0.1.2"`):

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
      }
    },
    "operations": {
      "handle_rpc": {
        "action": "receive",
        "x-mode": "request",
        "x-locality": "local",
        "channel": { "$ref": "#/channels/rpc" },
        "messages": [{ "$ref": "#/channels/rpc/messages/request" }],
        "reply": {
          "channel": { "$ref": "#/channels/rpc" },
          "messages": [{ "$ref": "#/channels/rpc/messages/reply" }]
        }
      }
    }
  }
}
```

- `id` — canonical module identity (`local/<name>` or `<registry>/<owner>/<repo>`).
- `version` — semver of the module (also used as the OCI tag `org.opencontainers.image.ref.name`).
- `protocol` — must be exactly `"0.1.2"`; the kernel refuses any other protocol at parse time.
- `essential` — platform modules only. Third-party modules must **not** declare `"essential": true`, and must never overwrite `ride-std` modules.
- `wasm` — module-relative `.wasm` path (omitted on zero-WASM meta-packages, which declare `"packages": [{ "package": "...", "version": "0.1.0" }]`).
- `assets` — optional asset directory unpacked to `/assets` in the sandbox.
- `asyncapi` — AsyncAPI 3.0.0 contract (`channels` + `operations`). All dependencies are derived from outbound `request` / `request_stream` operations (decoupled from concrete package IDs). Zero-external-dep payload schemas and binary `x-max-bytes` limits are pre-compiled at mount time.
- **Channel-dimension permissions** — enforced solely by the channel's Authority side via `x-default-permissions: "allow" | "approve" | "reject"` (default `"reject"`) and `x-allow-list: ["<canonical-module-id>", ...]`. Non-MQ host capabilities are unified as Kernel Virtual Channels (`kernel/host/fs`, `kernel/host/exec`, `kernel/host/env`, `kernel/clipboard/read`, `kernel/clipboard/write` with `x-mode: "virtual"`).
- **Dynamic UI/TUI registration**: Top-level Tauri shell entries are advertised dynamically over `tauri/ext/entries` (`ride:kernel/bus`); Ratatui routes (`ride:ratatui/host@0.1.2`) are registered dynamically inside `module-guest::start(ctx)` when `ctx.node-info().role == peer` and `ctx.has-extension("ride:ratatui@0.1.2")` is true.

A module's `/module` sandbox directory is private and needs no host virtual channel permission: pure-UI modules and WASM modules that only use their sandbox plus their own bus channels need no `kernel/host/*` operations.

## 3. Form skeletons

### ESM UI (zero build)

The shell wraps the entry in a generated iframe (`__ride_l2_esm__.html`) and injects a ready-made `sdk`. The entry only exports `mount(container, sdk)` and returns a cleanup function:

```js
export function mount(container, sdk) {
  container.textContent = "Hello from my module";
  sdk.ui.toast("mounted");
  return () => { container.replaceChildren(); };
}
```

### iframe UI (zero build or framework build)

The page receives a one-time `ride:init` message carrying a `MessagePort` (`event.ports[0]`). Either use `@ride/sdk`'s `connectHostBridge()` (the normal path when you build with Vite/React), or speak the same port protocol directly — requests are `{ id, kind, payload }`, replies are `{ id, ok, result | error }`, with kinds such as `storage:get`, `ui:toast`, `module:rpc`, `ext:http`. `templates/iframe-ui/ui/index.html` (with its external `main.js`) is a complete zero-build example of the direct protocol. **Never inline `<script>` in the iframe HTML**: the L2 CSP `script-src` has no `'unsafe-inline'`, so inline blocks are blocked by the host — reference same-directory `.js` files with `<script type="module" src="./...">` instead. If you use Vite, set `build.modulePreload: { polyfill: false }` (the sandbox CSP blocks the preload polyfill's connections).

### Isomorphic WASM (`ride:kernel/ride-module@0.1.2`)

Rust + `wit-bindgen`, including `ride:kernel/ride-module@0.1.2` from `wit/kernel.wit` (keep it byte-identical with `crates/ride-kernel/wit/kernel.wit`). Export `module-guest::start(ctx)`, branch on `ctx.node-info().role` (`central` vs `peer`), check `ctx.has-extension(...)` for shell extensions, subscribe to slash-delimited AsyncAPI channels (e.g. `my-module/rpc`) via `ctx.subscribe(...)`, call `ctx.ready()`, and await `ctx.wait-teardown()`.

```sh
rustup target add wasm32-wasip3
cargo build --release --target wasm32-wasip3
cp target/wasm32-wasip3/release/<lib_name>.wasm <dir named in module.json>
```

## 4. SDK surface and sandbox iron rules

UI code talks to the host only through the injected `sdk` (ESM) / `connectHostBridge()` (iframe). Capability domains: `ext.http`, `rpc.call`, `stream.subscribe`, `slots.*`, `media.*`, `storage.*`, `topics.*`, `context.*`, `theme.*`, `navigation.*`, `ui.*` (toast, clipboard, open URL, pick files, preview), `layout.*` (insets, platform, locale, top bar). Declare what you use in `asyncapi` operations (`x-default-permissions` / `x-allow-list` on channels); undeclared calls are denied.

- The guest iframe runs `sandbox="allow-scripts"` under `connect-src 'none'`: **never `fetch()` the network or localhost from UI code.** Route HTTP through `sdk.ext.http` and backend calls through `sdk.rpc.call` / `sdk.stream.subscribe` to a WASM module holding the dangerous permission.
- **No inline `<script>` in iframe HTML**: L2 `script-src` allows only the module's own `ride-mod://` origin and has no `'unsafe-inline'`. Ship scripts as external files in `assets` and reference them (`<script type="module" src="./main.js">`); a framework build satisfies this by emitting external JS bundles.
- Never parse tool JSON or central internals in the peer to guess view state; capability calls are the only door.

## 5. Local iteration: pack and install

From a terminal (desktop or against a remote central):

```sh
ride module install ./my-module            # plain directory, packed automatically
ride module dev ./my-module                # watch local directory/OCI layout and hot-install on change
ride module install ./my-module.oci.tar    # packed archive (see §7)
ride module install ghcr.io/<owner>/<repo> # remote ref; defaults to the protocol-0.1.2 tag
ride module list
ride module info ghcr.io/<owner>/<repo>    # preview name/digest/dangerous permissions before installing
```

After any republish the shell reloads UI by its new content hash — no restart, no cache busting by hand. For full hot-reload setups (Vite/Cargo watch pairings, central targeting, permission inheritance, `settings_tab` layout rules, and `scripts/dev-ride-std.mjs`), see the [ride-module-hotload](../ride-module-hotload/SKILL.md) skill.

## 6. Per-module enable/disable (current API)

Every installed module can be switched individually — **no module is exempt** (essential modules included):

```sh
ride module enable <id> [--approve <perm>...] # enable (and optionally approve dangerous permissions for) one module
ride module disable <id>                      # disable one module while the rest keep running
```

The Shell's Central Detail view draws the same per-module switches and approval dialogs, allowing any module to be toggled or approved individually inline.

State lives host-side in `<home>/modules/<storage_key>/state.json` (`format: 2`) under `disabled` and `approved_permissions`:

- Upgrades keep prior `approved_permissions` intersected with the new manifest's approval-gated AsyncAPI channel operations and preserve `disabled`.
- A module is active only when `disabled == false` **and** every approval-gated channel operation in its `asyncapi` contract is in `approved_permissions`.

Use module toggles to isolate a broken module instead of uninstalling it.

## 7. Pack, publish to GHCR, share offline

Packing is a pure local operation (no central needed) and is deterministic:

```sh
ride module pack ./my-module -o my-module.oci.tar
# packed ./my-module -> my-module.oci.tar
# manifestDigest sha256:<64hex>
```

The layout's `index.json` descriptor carries `org.opencontainers.image.ref.name` (= `version`), `dev.ride.module.id`, and `dev.ride.protocol` (and the OCI manifest carries `org.opencontainers.image.title`), so `oras` can address it directly. Push with `oras` (the supported path; there is no native `ride module push`):

```sh
echo "$GHCR_TOKEN" | oras login ghcr.io -u <github-user> --password-stdin
oras cp --from-oci-layout my-module.oci.tar:0.1.0 ghcr.io/<owner>/<repo>:0.1.0
oras tag ghcr.io/<owner>/<repo>:0.1.0 protocol-0.1.2
```

Always tag **both** the exact `version` and `protocol-0.1.2`: a bare `<owner>/<repo>` install resolves to `:protocol-0.1.2`, so without that tag nobody can install by the short ref. For reproducible installs, share the immutable digest form (`ghcr.io/<owner>/<repo>@sha256:<hex>` — the `manifestDigest` printed by `pack`); a digest pin bypasses tag movement but not trust checks.

Pull-side behavior is already built in and needs no author action beyond the tags above: `ride module info` / the GUI preview shows name, digest, and dangerous permissions before anything downloads; dangerous modules require explicit user approval; private packages authenticate via `RIDE_REGISTRY_TOKEN`, `GITHUB_TOKEN` (ghcr.io only), `ride module login ghcr.io -u <user> -t <PAT>`, or the local docker config; offline rollback (`ride module rollback <id>`) is supported by the installer.

Offline sharing: attach the `.oci.tar` to a GitHub Release or send the file; recipients run `ride module install ./my-module.oci.tar` or use the GUI's local-package picker. `templates/ghcr-publish.yml` is a ready workflow skeleton implementing pack → `oras cp` → `oras tag` (version + `protocol-0.1.2`) with the built-in `GITHUB_TOKEN`.

## 8. Pre-flight checklist

- [ ] `id` matches canonical ID format; `protocol` is exactly `"0.1.2"`; `version` is the tag you will push.
- [ ] No `"essential": true`, no attempt to overwrite `ride-std`; module `id` does not collide with another installed module.
- [ ] Channel permissions follow least privilege: authority channels set `x-default-permissions` (`"allow"` | `"approve"` | `"reject"`) and explicit `x-allow-list` where appropriate; pure-UI/sandbox-only modules omit `kernel/host/*` operations.
- [ ] Every outbound channel call or subscription is declared under `asyncapi.operations` (`send` / `receive` with `x-mode` and `x-locality`); `assets` contains all static assets.
- [ ] No `fetch()`/network access from UI code; backend traffic goes through `sdk.ext.http` / `sdk.rpc.call` / `sdk.stream.subscribe`.
- [ ] iframe HTML contains no inline `<script>` (L2 `script-src` has no `'unsafe-inline'`); scripts are external files inside `assets`.
- [ ] WASM files named in the manifest actually exist beside `module.json` (pack fails loudly otherwise).
- [ ] GHCR pushes carry both `<version>` and `protocol-0.1.2` tags; shared refs prefer `@sha256:<manifestDigest>`.
- [ ] After iterating, republish/reinstall once and confirm the shell picked up the new content hash; use `ride module enable|disable <id>` to isolate a misbehaving module.

## 9. Verify a template before shipping your module

```sh
ride module pack templates/esm-ui -o /tmp/esm-ui.oci.tar
ride module pack templates/iframe-ui -o /tmp/iframe-ui.oci.tar
# kernel-wasm: build per §3, copy the .wasm next to its module.json, then pack the same way
```

A successful pack (manifest validated, digest printed) is the local proof the manifest and named files are consistent; install it once (`ride module install /tmp/esm-ui.oci.tar`) to prove the runtime agrees.
