---
name: ride-bundle-hotload
description: Set up and run live hot-reload loops for Ride bundles via ride bundle dev, Vite/Cargo watch pairings, remote daemon targeting, permission approval inheritance, settings_tab layout conventions, and scripts/dev-ride-std.mjs. Use when iterating on any Ride bundle UI or WASM module against a running Ride daemon.
---

# Ride Bundle Hot-Reload Workflow

Iterate on any Ride bundle (third-party ESM/iframe UI, Rust `wasm32-wasip3` kernel/client WASM, or monorepo `ride-std`) against a running Ride daemon using the production OCI hot-install pipeline — no dev bypasses or restart required.

## 1. How Hot-Reload Works Under the Hood

1. **Unified local install (`prepare_local_install`)**: accepts a plain module directory (`module.json` + assets), a `.oci` layout directory, a `.oci.tar` / `.oci.tar.gz` archive, or a standalone `.wasm`, packs it deterministically, and uploads it to the daemon's OCI CAS over the Zenoh bus (`host/kernel#bundles`).
2. **Incremental kernel module caching (`ModuleLoader`)**: fingerprints every mounted WASM module by `(wasm_sha256, serialized ModuleManifest, approved dangerous permissions)`. Pure-UI edits or edits to one module skip recompiling and swapping untouched server WASM modules.
3. **Permission inheritance**: after the initial install approves dangerous permissions, later hot-installs inherit those approvals automatically as long as no new dangerous permission is added.
4. **Live client reload**: the shell receives updated bundle metadata, remounts affected L2 module iframes once the new content-hash asset loads (no white flash), and preserves rollback history (`last_good_digest`). Note: iframe hot-reload replaces the guest frame (resetting transient in-memory form state); keep durable state in `sdk.storage` or daemon state.

## 2. Pick Your Hot-Reload Workflow

### A. Zero-build ESM or static iframe bundle

When `module.json` points directly to plain `.js` / `.html` / `.css` assets:

```sh
ride bundle dev ./my-bundle
```

`ride bundle dev` snapshots the directory (ignoring `target/`, `node_modules/`, `.git/`, `.worktrees/`), waits for writes to settle, packs, and hot-installs on every edit.

### B. Framework UI bundle (React / Vite / Tailwind)

`ride bundle dev` watches the **built bundle directory**, not arbitrary raw TypeScript source builds by itself. Pair your bundler's watch build into a clean staged/output bundle folder with `ride bundle dev` watching that output folder:

1. Build into a staged directory (e.g. `dist-bundle/` containing `module.json` + built assets) instead of emitting inside `src/`.
2. In Vite, set `build.modulePreload: { polyfill: false }` (the L2 sandbox CSP blocks modulepreload link prefetchers) and avoid inline `<script>` in HTML.
3. Run two processes side-by-side:

```sh
# Terminal 1: rebuild bundle UI on save
pnpm vite build --watch

# Terminal 2: watch the staged bundle output dir and push every settled build to the daemon
ride bundle dev ./dist-bundle
```

### C. Kernel / Client WASM bundle (Rust `wasm32-wasip3`)

Compile `.wasm` artifacts into the directory named by `module.json` (`wasm: "*.wasm"`), while `ride bundle dev` pushes updates:

```sh
# Ensure wasm32-wasip3 target is installed once
rustup target add wasm32-wasip3

# Build & copy into ./my-bundle whenever Rust sources change (or run under cargo watch)
cargo build --release --target wasm32-wasip3
cp target/wasm32-wasip3/release/<lib_name>.wasm ./my-bundle/

# Watcher terminal
ride bundle dev ./my-bundle
```

Tip: keep unedited `.wasm` binaries untouched so the kernel's per-module fingerprint cache skips recompiling them.

### D. `ride-std` inside the Ride monorepo

Use the incremental watcher `scripts/dev-ride-std.mjs`:

```powershell
# UI-only hot-reload against the local daemon (uses incremental --only-ui + --no-oci-tar)
node scripts/dev-ride-std.mjs --yes

# Also rebuild modified ride-std-* Rust WASM crates
node scripts/dev-ride-std.mjs --yes --watch-wasm

# Custom daemon URL / workspace home / Cargo target cache
$env:CARGO_TARGET_DIR = "d:\Workspace\ride\target"
node scripts/dev-ride-std.mjs --url tcp/127.0.0.1:17433 --home "$env:USERPROFILE\.ride" --yes
```

`dev-ride-std.mjs` classifies changed paths: edits inside `crates/ride-std/ui/src/<entry>/` rebuild only that entry (`chat`, `workspace`, or `models`); shared UI packages or `i18n` edits rebuild all three; `package-ride-std.mjs --no-oci-tar` updates `ride-std.oci` without re-archiving `.oci.tar.gz`.

## 3. Daemon Targeting, CLI Flags & Permissions

`ride bundle` reads `~/.ride/daemon.json` by default (which `ride-tauri` also writes when running its embedded local daemon, typically `tcp/127.0.0.1:17433`).

Exact CLI syntax:

```sh
ride bundle [--url <URL>] [--home <HOME>] dev <SOURCE> [--approve <MODULE>:<PERM>...] [--yes] [--interval-ms 300]
```

- **Subcommand ordering rule**: `--url` and `--home` belong to `ride bundle` (for example `ride bundle --url tcp/127.0.0.1:17433 dev ./my-bundle`), **not** before `bundle` (`ride --url ... bundle ...` fails).
- **Custom `--home` daemon**: pass matching `--home <HOME>` so the CLI signs requests with that daemon home's client key.
- **Dangerous permissions**:
  - Permissions are declared per module inside `modules[].permissions.dangerous` (default `[]` — omit or keep empty for zero dangerous permissions, installing live without prompts).
  - Interactive terminal: approves interactively per module on the first install, or pass explicit `--approve <module>:<perm>` (comma-separated allowed, repeatable: `host_fs`, `host_exec`, `host_env`, `host_net`).
  - Non-interactive stdin (CI / scripted wrappers): pass `--yes` with piped stdin (`--yes` is intentionally rejected on an interactive TTY so capabilities are never granted blindly).

## 4. UI & `settings_tab` Layout Contract

Guest L2 modules declaring `placement: "settings_tab"` mount directly inside `L2SandboxHost` with `scope="main"` as full-screen L2 pages (listed in the navigation drawer's secondary section and CommandPalette), with full `sdk.layout.topBar` primary FAB support and floating top-bar clearance just like `sidebar` routes. Follow these rules so settings tabs align cleanly with the shell:

- **Own your internal scroll container**: give your iframe root full height (`h-full min-h-0 flex flex-col overflow-hidden`) and put scrolling on the inner content wrapper (`min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-4 pb-8`).
- **Clear the floating top bar & insets**: apply `var(--ride-chrome-top)` + `var(--inset-top)` at the top and `--inset-bottom` / `--keyboard-height` at the bottom (in monorepo UI, `<SafeArea bottomInset="keyboard" minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}>`).
- **Match the shell content column width**: wrap inner settings content in `mx-auto flex w-full max-w-[760px] flex-col gap-4` so cards align cleanly across pages and leave room for card shadows without edge clipping.
- **Keep host theme & sandbox CSP**: rely on host-injected glass/theme CSS tokens instead of hardcoded opaque backgrounds; `sandbox="allow-scripts"` with `connect-src 'none'` forbids direct `fetch()` and inline `<script>`, so route external HTTP/RPC through `sdk.ext.http` / `sdk.rpc.call` / `sdk.stream.subscribe` (declared in `ui.capabilities`).

## 5. Verify, Isolate & Roll Back

```sh
ride bundle list                               # verify `enabled` + `oci local (sha256:..., rollback: ...)`
ride bundle disable <name> --module <mod>      # bisect one broken module while others keep running
ride bundle enable <name> --module <mod>
ride bundle rollback <name>                    # roll back offline to last_good_digest
```

## 6. Common Pitfalls

| Symptom | Cause | Fix |
| --- | --- | --- |
| `the subcommand 'bundle' cannot be used with '--url <URL>'` | `--url` placed before `bundle` | Move flags after `bundle`: `ride bundle --url <URL> dev ...` |
| `--yes` errors immediately in terminal | Interactive TTY blocks `--yes` | Omit `--yes` and answer the prompt once, or pass `--approve <module>:<perm>` |
| Hot-reload fires mid-build or pushes source files | `ride bundle dev` points at repo root holding both `src/` and `dist/` | Output built assets + `module.json` into a separate `dist-bundle/` and watch only that |
| Settings tab content clipped or double-scrolled | Bundle page lacks `h-full overflow-y-auto` or centers at a different width | Use full-height flex root + `overflow-y-auto` scroller + `mx-auto max-w-[760px]` |
| `dev-ride-std.mjs` cannot find `ride.exe` or Vite deps in a fresh worktree | `CARGO_TARGET_DIR` unset or `node_modules` missing | Set `CARGO_TARGET_DIR` to the shared `target` dir and run `pnpm --dir crates/ride-tauri/ui install --frozen-lockfile` |
