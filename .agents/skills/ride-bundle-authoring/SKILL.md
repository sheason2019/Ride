---
name: ride-bundle-authoring
description: Write and publish Ride bundles/modules: module.json, ESM or iframe UI, kernel/client WASM, TUI, local pack/install, GHCR/oras publish, and per-module toggles.
---

# Ride Bundle / Module Authoring

A Ride module bundle is one installable unit: a `module.json` manifest plus the files it names (UI assets and/or `.wasm`). This skill is the authoring SOP: pick the module form, write the manifest, iterate locally, then pack and share.

Copy a starter from `templates/` next to this file, rename the bundle and module, and edit from there:

- `templates/esm-ui/` — zero-build ESM UI (works everywhere, including Android embedded)
- `templates/iframe-ui/` — zero-build iframe UI speaking the sandbox port protocol directly
- `templates/kernel-wasm/` — Rust kernel/client WASM guest against `wit/kernel.wit`
- `templates/ghcr-publish.yml` — GitHub Actions example that packs one bundle and pushes it to GHCR with `oras`

## 1. Pick the module form

| Form | Manifest shape | Runs where | Build needed |
| --- | --- | --- | --- |
| **ESM UI** (`mode: "esm"`) | `wasm` registers a `mode: "esm"` route via `ride:tauri/host@0.1.2`, paired with `assets: "ui"` | Desktop GUI, remote Linux daemon, **Android embedded daemon** | None for plain JS/CSS UI assets + tiny guest WASM |
| **iframe UI** (`mode: "iframe"`) | `wasm` registers a `mode: "iframe"` route via `ride:tauri/host@0.1.2`, paired with `assets: "ui"` | Same as ESM UI | None for static HTML/JS; Node + Vite only if you choose a framework build |
| **Isomorphic WASM** | `wasm: "*.wasm"`, optional `assets`, plus `provides` / `dependencies` / `capabilities` | Runs on Center (`NodeRole::Center`) and Peer (`NodeRole::Peer`) nodes from one component via `module-guest::start(ctx)` + `stream<delivery>` subscriptions over semantic `<origin>#<path>` channels | Rust + `wasm32-wasip2` target, built on a desktop/Linux machine |
| **Ratatui view** | Guest WASM imports `ride:ratatui/host@0.1.2` and `ride:ratatui/dom@0.1.2` when `ctx.has_extension("ride:ratatui@0.1.2")` on `NodeRole::Peer` | Desktop and remote Linux daemons with a Ratatui client | Rust + `wasm32-wasip2`, vendoring `wit/deps/ratatui.wit` from `crates/ride-ratatui/wit/ratatui.wit` (no Cargo dependency on `ride-ratatui`) |

Boundary rules:

- **Android embedded daemon is zero-build for in-device authoring.** Do not try to compile WASM on the device, and do not assume a host filesystem path or shell is reachable from the agent context. Build WASM/UI artifacts on desktop/Linux and install them as finished OCI packages via the daemon's standard install UI / sync pipeline.
- **Desktop / remote Linux daemon supports every form**, including kernel/client WASM and TUI views, local directory installs, and registry installs.
- There is **no `ride bundle init` scaffolding and no dev-server/HMR override**: iteration uses the real install pipeline — `ride bundle dev ./my-bundle` (or `edit → pack/install → the shell reloads by content hash`). Pure-UI republish is the fast loop (no build step, and the kernel skips recompiling unchanged server WASM).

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
  "provides": [],
  "dependencies": [],
  "permissions": { "dangerous": [] },
  "capabilities": ["rpc:self", "stream:self", "storage:self"]
}
```

- `id` — canonical module identity (`local/<name>` or `<registry>/<owner>/<repo>`).
- `version` — semver of the module (also used as the OCI tag `org.opencontainers.image.ref.name`).
- `protocol` — must be exactly `"0.1.2"`; the kernel refuses any other protocol at parse time.
- `essential` — platform modules only. Third-party modules must **not** declare `"essential": true`, and must never overwrite `ride-std` modules.
- `wasm` — module-relative `.wasm` path.
- `assets` — optional asset directory unpacked to `/assets` in the sandbox and served under `ride-mod://...`.
- `provides` / `dependencies` — interface URIs (e.g. `ghcr.io/alice/my-api@0.1.0`) for dependency resolution and `interface:<url>` target routing.
- `permissions.dangerous` (optional, default `[]`) — subset of `host_fs` / `host_exec` / `host_env` / `host_net`.
- `capabilities` (optional) — flat list of host/shell/bus capabilities (e.g. `rpc:self`, `stream:self`, `rpc:interface:<url>`, `stream:interface:<url>`, `storage:self`, `state:write`, `navigation`, `ui.toast`). Do **not** use retired `module_rpc:`, `module_stream:`, or `media:serve` prefixes.
- **Semantic channels (pure Zenoh)**: subscribe to relative `#rpc` / `#<path>` (resolves to `<id>#<path>`) or interface-owned `<iface>#rpc` channels; `host/kernel#module/rpc` is retired.
- **Dynamic UI/TUI registration**: UI routes (`ride:tauri/host@0.1.2`) and Ratatui routes (`ride:ratatui/host@0.1.2`) are registered dynamically inside `module-guest::start(ctx)` when `ctx.node-info().role == peer` and `ctx.has-extension(...)` is true.

A module's `/bundle` sandbox directory is private and needs no dangerous permission: pure-UI bundles and WASM modules that only use their sandbox plus the bus run with `"dangerous": []`.

## 3. Form skeletons

### ESM UI (zero build)

The shell wraps the entry in a generated iframe (`__ride_l2_esm__.html`) and injects a ready-made `sdk`. The entry only exports `mount(container, sdk)` and returns a cleanup function:

```js
export function mount(container, sdk) {
  container.textContent = "Hello from my bundle";
  sdk.ui.toast("mounted");
  return () => { container.replaceChildren(); };
}
```

### iframe UI (zero build or framework build)

The page receives a one-time `ride:init` message carrying a `MessagePort` (`event.ports[0]`). Either use `@ride/sdk`'s `createSandboxClientSdk()` (the normal path when you build with Vite/React), or speak the same port protocol directly — requests are `{ id, kind, payload }`, replies are `{ id, ok, result | error }`, with kinds such as `storage:get`, `ui:toast`, `module:rpc`, `ext:http`. `templates/iframe-ui/ui/index.html` (with its external `main.js`) is a complete zero-build example of the direct protocol. **Never inline `<script>` in the iframe HTML**: the L2 CSP `script-src` has no `'unsafe-inline'`, so inline blocks are blocked by the host — reference same-directory `.js` files with `<script type="module" src="./...">` instead. If you use Vite, set `build.modulePreload: { polyfill: false }` (the sandbox CSP blocks the preload polyfill's connections).

### Isomorphic WASM (`ride:kernel/ride-module@0.1.2`)

Rust + `wit-bindgen`, including `ride:kernel/ride-module@0.1.2` from `wit/kernel.wit` (keep it byte-identical with `crates/ride-kernel/wit/kernel.wit`). Export `module-guest::start(ctx)`, branch on `ctx.node-info().role` (`center` vs `peer`), check `ctx.has-extension(...)` for shell extensions, subscribe to semantic channels (`#rpc`, `<iface>#<path>`) via `ctx.subscribe(...)`, call `ctx.ready()`, and await `ctx.wait-teardown()`.

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/<lib_name>.wasm <dir named in module.json>
```

## 4. SDK surface and sandbox iron rules

UI code talks to the host only through the injected `sdk` (ESM) / `createSandboxClientSdk()` (iframe). Capability domains: `ext.http`, `rpc.call`, `stream.subscribe`, `slots.*`, `media.*`, `storage.*`, `topics.*`, `context.*`, `theme.*`, `navigation.*`, `ui.*` (toast, clipboard, open URL, pick files, preview), `layout.*` (insets, platform, locale, top bar). Declare what you use in `ui.capabilities` (plus `shared_context_topics` for topics); undeclared calls are denied.

- The guest iframe runs `sandbox="allow-scripts"` under `connect-src 'none'`: **never `fetch()` the network or localhost from UI code.** Route HTTP through `sdk.ext.http` and backend calls through `sdk.rpc.call` / `sdk.stream.subscribe` to a WASM module holding the dangerous permission.
- **No inline `<script>` in iframe HTML**: L2 `script-src` allows only the module's own `ride-mod://` origin and has no `'unsafe-inline'`. Ship scripts as external files in `ui.assets` and reference them (`<script type="module" src="./main.js">`); a framework build satisfies this by emitting external bundles.
- Never parse tool JSON or daemon internals in the client to guess view state; capability calls are the only door.

## 5. Local iteration: pack and install

From a terminal (desktop or against a remote daemon):

```sh
ride bundle install ./my-bundle            # plain directory, packed automatically
ride bundle dev ./my-bundle                # watch local directory/OCI layout and hot-install on change
ride bundle install ./my-bundle.oci.tar    # packed archive (see §7)
ride bundle install ghcr.io/<owner>/<repo> # remote ref; defaults to the protocol-0.2.0 tag
ride bundle list
ride bundle info ghcr.io/<owner>/<repo>    # preview name/digest/dangerous permissions before installing
```

After any republish the shell reloads UI by its new content hash — no restart, no cache busting by hand. For full hot-reload setups (Vite/Cargo watch pairings, daemon targeting, permission inheritance, `settings_tab` layout rules, and `scripts/dev-ride-std.mjs`), see the [ride-bundle-hotload](../ride-bundle-hotload/SKILL.md) skill.

## 6. Per-module enable/disable (current API)

Every module of every bundle can be switched individually — **no module is exempt** (essential bundles and `core`/`intercept` phases included); the bundle switch and the module switches are orthogonal.

```sh
ride bundle enable <bundle> [--approve <mod>:<perm>...]       # batch-enable bundle modules
ride bundle disable <bundle>                                 # batch-disable bundle modules
ride bundle enable <bundle> --module <mod> [--approve <perm>...] # enable (and optionally approve) one module
ride bundle disable <bundle> --module <mod>                  # one module off, the rest keep running
```

The Shell's Settings → Bundles tab draws the same per-module switches (`BundlesTab`), allowing any module to be toggled or approved individually inline (no bundle-wide lock).

State lives host-side in `<home>/bundles/<name>/state.json` (`format: 2`) under `module_approvals` and `disabled_modules`:

- Upgrades keep each module's prior approvals in `module_approvals` and inherit the **intersection** of `disabled_modules` with the new manifest's module names.
- An agent republish of the same bundle clears approvals cleanly (`module_approvals` starts empty) and does **not** clear the user's `disabled_modules`.
- A module is active only when its name is absent from `disabled_modules` **and** every permission in its `permissions.dangerous` is in `module_approvals[module]`.

Use module toggles to bisect a broken bundle module-by-module instead of uninstalling it.

## 7. Pack, publish to GHCR, share offline

Packing is a pure local operation (no daemon needed) and is deterministic:

```sh
ride bundle pack ./my-bundle -o my-bundle.oci.tar
# packed ./my-bundle -> my-bundle.oci.tar
# manifestDigest sha256:<64hex>
```

The layout's `index.json` descriptor carries `org.opencontainers.image.ref.name` (= `version`), `dev.ride.bundle.name`, and `dev.ride.protocol`, so `oras` can address it directly. Push with `oras` (the supported path; there is no native `ride bundle push`):

```sh
echo "$GHCR_TOKEN" | oras login ghcr.io -u <github-user> --password-stdin
oras cp --from-oci-layout my-bundle.oci.tar:0.1.0 ghcr.io/<owner>/<repo>:0.1.0
oras tag ghcr.io/<owner>/<repo>:0.1.0 protocol-0.2.0
```

Always tag **both** the exact `version` and `protocol-0.2.0`: a bare `<owner>/<repo>` install resolves to `:protocol-0.2.0`, so without that tag nobody can install by the short ref. For reproducible installs, share the immutable digest form (`ghcr.io/<owner>/<repo>@sha256:<hex>` — the `manifestDigest` printed by `pack`); a digest pin bypasses tag movement but not trust checks.

Pull-side behavior is already built in and needs no author action beyond the tags above: `ride bundle info` / the GUI preview shows name, digest, dangerous permissions, and signature state before anything downloads; dangerous bundles require explicit user approval; private packages authenticate via `RIDE_REGISTRY_TOKEN`, `GITHUB_TOKEN` (ghcr.io only), `ride bundle login ghcr.io -u <user> -t <PAT>`, or the local docker config; Ed25519 referrer signatures and offline rollback (`ride bundle rollback <name>`) are supported by the installer.

Offline sharing: attach the `.oci.tar` to a GitHub Release or send the file; recipients run `ride bundle install ./my-bundle.oci.tar` or use the GUI's local-package picker. `templates/ghcr-publish.yml` is a ready workflow skeleton implementing pack → `oras cp` → `oras tag` (version + `protocol-0.2.0`) with the built-in `GITHUB_TOKEN`.

## 8. Pre-flight checklist

- [ ] `id` matches canonical ID format; `protocol` is exactly `"0.1.2"`; `version` is the tag you will push.
- [ ] No `"essential": true`, no attempt to overwrite `ride-std`; module `id` does not collide with another installed module.
- [ ] Dangerous permissions are the minimum; pure-UI/sandbox-only modules omit `permissions` or declare `"dangerous": []`.
- [ ] Every capability the module or its UI calls is declared in `capabilities` using canonical `rpc:` / `stream:` prefixes; `assets` contains all static assets.
- [ ] No `fetch()`/network access from UI code; backend traffic goes through `sdk.ext.http` / `sdk.rpc.call` / `sdk.stream.subscribe`.
- [ ] iframe HTML contains no inline `<script>` (L2 `script-src` has no `'unsafe-inline'`); scripts are external files inside `assets`.
- [ ] WASM files named in the manifest actually exist beside `module.json` (pack fails loudly otherwise).
- [ ] GHCR pushes carry both `<version>` and `protocol-0.1.2` tags; shared refs prefer `@sha256:<manifestDigest>`.
- [ ] After iterating, republish/reinstall once and confirm the shell picked up the new content hash; use `ride bundle enable|disable <bundle> --module <mod>` to isolate a misbehaving module.

## 9. Verify a template before shipping your bundle

```sh
ride bundle pack templates/esm-ui -o /tmp/esm-ui.oci.tar
ride bundle pack templates/iframe-ui -o /tmp/iframe-ui.oci.tar
# kernel-wasm: build per §3, copy the .wasm next to its bundle.json, then pack the same way
```

A successful pack (manifest validated, digest printed) is the local proof the manifest and named files are consistent; install it once (`ride bundle install /tmp/esm-ui.oci.tar`) to prove the runtime agrees.
