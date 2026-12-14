---
name: ride-bundle-authoring
description: Write and publish Ride bundles/modules: bundle.json, ESM or iframe UI, kernel/client WASM, TUI, local pack/install, GHCR/oras publish, and per-module toggles.
---

# Ride Bundle / Module Authoring

A Ride bundle is one installable unit: a `bundle.json` manifest plus the files it names (UI assets and/or `.wasm` modules). This skill is the authoring SOP: pick the module form, write the manifest, iterate locally, then pack and share.

Copy a starter from `templates/` next to this file, rename the bundle and module, and edit from there:

- `templates/esm-ui/` — zero-build ESM UI (works everywhere, including Android embedded)
- `templates/iframe-ui/` — zero-build iframe UI speaking the sandbox port protocol directly
- `templates/kernel-wasm/` — Rust kernel/client WASM guest against `wit/kernel.wit`
- `templates/ghcr-publish.yml` — GitHub Actions example that packs one bundle and pushes it to GHCR with `oras`

## 1. Pick the module form

| Form | Manifest shape | Runs where | Build needed |
| --- | --- | --- | --- |
| **ESM UI** (`mode: "esm"`) | `ui: { mode: "esm", assets, entry: "*.js" }`, usually no `wasm` | Desktop GUI, remote Linux daemon, **Android embedded daemon** | None — plain JS/CSS text files |
| **iframe UI** (`mode: "iframe"`) | `ui: { mode: "iframe", assets, entry: "*.html" }`, usually no `wasm` | Same as ESM UI | None for static HTML/JS; Node + Vite only if you choose a framework build |
| **Kernel / client WASM** | `wasm: "*.wasm"`, `target: "kernel"` or `"client"`, plus `listens` / `emits` / `accepts` for bus routing | Desktop local daemon and remote Linux daemon. Both targets share the same guest contract (`ride-module-guest` + `ride-network-guest`); `target` only decides which host subject loads it | Rust + `wasm32-wasip2` target, built on a desktop/Linux machine |
| **TUI view** | A `tui: { wasm: "*.wasm", routes, commands, capabilities, shared_context_topics }` block attached to a module (it may coexist with that module's `ui` and/or `wasm`) | Desktop and remote Linux daemons with a TUI client | Rust + `wasm32-wasip2`, against the `tui-view` WIT (`ride:tui-view`) |

Boundary rules:

- **Android embedded daemon is zero-build, pure-UI only for authoring in-app.** There, author a bundle as `bundle_json` + `files` text through the `bundle_publish` tool (see §5). Do not try to compile WASM on the device, and do not assume a host filesystem path or shell is reachable from the agent context. WASM artifacts are built on desktop/Linux and installed as finished packages.
- **Desktop / remote Linux daemon supports every form**, including kernel/client WASM and TUI views, local directory installs, and registry installs.
- There is **no `ride bundle init` scaffolding and no dev-server/HMR override**: iteration uses the real install pipeline — `ride bundle dev ./my-bundle` (or `edit → pack/install → the shell reloads by content hash`). Pure-UI republish is the fast loop (no build step, and the kernel skips recompiling unchanged server WASM).

## 2. `bundle.json` contract

Top level:

```json
{
  "name": "my-bundle",
  "version": "0.1.0",
  "protocol": "0.1.0",
  "essential": false,
  "modules": [
    {
      "name": "my-module",
      "target": "kernel",
      "phase": "extension",
      "permissions": { "dangerous": [] }
    }
  ]
}
```

- `name` — bundle identity and install directory name. Must be 1–64 chars, start with a lowercase letter or digit, and use only `[a-z0-9._-]`. Two bundles may not share a name on one home.
- `version` — semver of the bundle. This value is also the OCI tag a packed layout answers to (`org.opencontainers.image.ref.name`), so `oras cp --from-oci-layout <file>:<version>` must use exactly it.
- `protocol` — must be exactly `"0.1.0"`; the kernel refuses any other protocol at parse time. Omit it only in throwaway fixtures — always write it in a real bundle.
- `essential` — platform bundles only. Third-party bundles must **not** declare `"essential": true`; the agent publish door rejects it, and it must never overwrite `ride-std` or any other essential bundle.
- `modules` — non-empty array. Each module owns its own `permissions` and activation gate; zero-perm / already-approved modules start immediately while unapproved sibling modules wait in `pending`. Module names of WASM modules are bus-wide addresses: a WASM module name already owned by another installed bundle cannot be re-declared (the publish door refuses it).

Per module:

- `name`, `version`, `target` (`kernel` | `client`, default `kernel`), `phase` (`intercept` | `extension` | `core`, default `extension`; execution onion order only).
- `wasm` — bundle-relative `.wasm` path (omit for pure-UI modules).
- `listens` — inbound bus channels this module serves (`kernel::module_rpc`, `kernel::ext_http`, your own `my.channel`, …). Declared here, never at runtime.
- `emits` — outbound channels / WIT interfaces it may emit onto; patterns are exact names or a trailing `*` prefix.
- `accepts` — WIT interface names it implements as a guest, e.g. `ride:kernel/ride-network-guest@0.1.0`.
- `permissions.dangerous` (optional, default `[]`) — subset of `host_fs` / `host_exec` / `host_env` / `host_net` required by this module. Declare the minimum per module; an empty/omitted list needs no approval and activates immediately.
- `capabilities` (optional) — non-UI capabilities, e.g. `media:serve`.
- `ui` — `{ trust, mode, assets, entry, routes, slots, shared_context_topics, capabilities }`. `entry` must stay inside `assets`; `esm` entries end `.js`/`.mjs`, `iframe` entries end `.html`/`.htm`. Routes need a `/`-prefixed `path` and non-empty `title` (`placement`: `sidebar` | `agent_action` | `settings_tab` | `slot` | `hidden`).
- `tui` — `{ wasm, routes, commands, shared_context_topics, capabilities }`; `wasm` must be bundle-relative and end `.wasm`, route paths are unique and `/`-prefixed, command ids must be unique. TUI views are full guest programs (see `crates/ride-tui-sdk/wit/tui-view.wit` in the Ride repo for the current contract); there is no TUI template in this skill — copy a working TUI module's shape (e.g. the `ride-std` chat/workspace TUI modules) rather than inventing one.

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

### Kernel/client WASM

Rust + `wit-bindgen`, world `kernel-module` from `wit/kernel.wit` (vendored in `templates/kernel-wasm/wit/kernel.wit`; keep it in step with the `ride:kernel@0.1.0` contract of the daemon you target). Export the lifecycle hooks (`init` / `teardown`, both optional — `init` failing is how a bad upgrade is refused) and the network guest `handle(channel, ctx)` serving every channel in `listens`. `templates/kernel-wasm/` shows the minimal `kernel::module_rpc` + `kernel::ext_http` responder.

```sh
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/<lib_name>.wasm <dir named in bundle.json>
```

## 4. SDK surface and sandbox iron rules

UI code talks to the host only through the injected `sdk` (ESM) / `createSandboxClientSdk()` (iframe). Capability domains: `ext.http`, `rpc.call`, `stream.subscribe`, `slots.*`, `media.*`, `storage.*`, `topics.*`, `context.*`, `theme.*`, `navigation.*`, `ui.*` (toast, clipboard, open URL, pick files, preview), `layout.*` (insets, platform, locale, top bar). Declare what you use in `ui.capabilities` (plus `shared_context_topics` for topics); undeclared calls are denied.

- The guest iframe runs `sandbox="allow-scripts"` under `connect-src 'none'`: **never `fetch()` the network or localhost from UI code.** Route HTTP through `sdk.ext.http` and backend calls through `sdk.rpc.call` / `sdk.stream.subscribe` to a WASM module holding the dangerous permission.
- **No inline `<script>` in iframe HTML**: L2 `script-src` allows only the module's own `ride-mod://` origin and has no `'unsafe-inline'`. Ship scripts as external files in `ui.assets` and reference them (`<script type="module" src="./main.js">`); a framework build satisfies this by emitting external bundles.
- Never parse tool JSON or daemon internals in the client to guess view state; capability calls are the only door.

## 5. Local iteration: publish and install

In-app (agent tool `bundle_publish`) — two shapes, never both:

- `path`: a bundle directory on the daemon host filesystem (`bundle.json` + named files).
- `bundle_json` + `files`: the manifest string plus a map of relative path → `{"text": "..."}` or `{"base64": "..."}` (exactly one of the two per file; a bare string value is refused). This is how Android embedded authoring works. `files` must not contain `bundle.json` — it has its own field.

The publish request has **no approval/enabled field** and refuses unknown ones. A publish either lands live (no dangerous permissions) or installs disabled with every dangerous permission `pending`, for the user to approve in Shell → Settings → Bundles. Republishing the same bundle name is an upgrade.

From a terminal (desktop or against a remote daemon):

```sh
ride bundle install ./my-bundle            # plain directory, packed automatically
ride bundle dev ./my-bundle                # watch local directory/OCI layout and hot-install on change
ride bundle install ./my-bundle.oci.tar    # packed archive (see §7)
ride bundle install ghcr.io/<owner>/<repo> # remote ref; defaults to the protocol-0.1.0 tag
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
oras tag ghcr.io/<owner>/<repo>:0.1.0 protocol-0.1.0
```

Always tag **both** the exact `version` and `protocol-0.1.0`: a bare `<owner>/<repo>` install resolves to `:protocol-0.1.0`, so without that tag nobody can install by the short ref. For reproducible installs, share the immutable digest form (`ghcr.io/<owner>/<repo>@sha256:<hex>` — the `manifestDigest` printed by `pack`); a digest pin bypasses tag movement but not trust checks.

Pull-side behavior is already built in and needs no author action beyond the tags above: `ride bundle info` / the GUI preview shows name, digest, dangerous permissions, and signature state before anything downloads; dangerous bundles require explicit user approval; private packages authenticate via `RIDE_REGISTRY_TOKEN`, `GITHUB_TOKEN` (ghcr.io only), `ride bundle login ghcr.io -u <user> -t <PAT>`, or the local docker config; Ed25519 referrer signatures and offline rollback (`ride bundle rollback <name>`) are supported by the installer.

Offline sharing: attach the `.oci.tar` to a GitHub Release or send the file; recipients run `ride bundle install ./my-bundle.oci.tar` or use the GUI's local-package picker. `templates/ghcr-publish.yml` is a ready workflow skeleton implementing pack → `oras cp` → `oras tag` (version + `protocol-0.1.0`) with the built-in `GITHUB_TOKEN`.

## 8. Pre-flight checklist

- [ ] `name` matches the bundle regex; `protocol` is exactly `"0.1.0"`; `version` is the tag you will push.
- [ ] No `"essential": true`, no attempt to overwrite `ride-std`; WASM module names do not collide with another installed bundle.
- [ ] Dangerous permissions are the minimum, declared per module (`modules[].permissions.dangerous`); pure-UI/sandbox-only modules omit `permissions` or declare `"dangerous": []`.
- [ ] `ui.entry` is inside `ui.assets` and its extension matches `ui.mode`; every capability the code calls is declared.
- [ ] No `fetch()`/network access from UI code; backend traffic goes through `sdk.ext.http` / `sdk.rpc.call`.
- [ ] iframe HTML contains no inline `<script>` (L2 `script-src` has no `'unsafe-inline'`); scripts are external files inside `ui.assets`.
- [ ] WASM files named in the manifest actually exist beside `bundle.json` (pack fails loudly otherwise — that is the point of packing before publishing).
- [ ] GHCR pushes carry both `<version>` and `protocol-0.1.0` tags; shared refs prefer `@sha256:<manifestDigest>`.
- [ ] After iterating, republish/reinstall once and confirm the shell picked up the new content hash; use `ride bundle enable|disable <bundle> --module <mod>` to isolate a misbehaving module.

## 9. Verify a template before shipping your bundle

```sh
ride bundle pack templates/esm-ui -o /tmp/esm-ui.oci.tar
ride bundle pack templates/iframe-ui -o /tmp/iframe-ui.oci.tar
# kernel-wasm: build per §3, copy the .wasm next to its bundle.json, then pack the same way
```

A successful pack (manifest validated, digest printed) is the local proof the manifest and named files are consistent; install it once (`ride bundle install /tmp/esm-ui.oci.tar`) to prove the runtime agrees.
