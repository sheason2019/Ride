# Self-update — Design

**Date:** 2026-11-01

> 过时：§1 描述的是 2026-11-01 那棵树——`deploy/`、`tools/swap-ride.ps1` 都不在 HEAD，客户端也从 SSE 换成了 WebSocket；决策部分尚未实现。

**Goal:** Ride can move itself forward: the Linux daemon, the `ride` CLI/TUI,
and the Flutter desktop clients on Windows and macOS (plus the Android APK)
can all check for, fetch, verify, and apply updates of themselves — with
rollback when an update misbehaves — and a top-level agent can drive the same
flow through a daemon tool, so a workspace can evolve its own runtime on
request.

**Non-goals:** store distribution of any kind (no MSIX store, no apt/yum
repository for now), delta/patch updates, unattended auto-update-by-default,
and multi-host fleet management. The workspace data (`config.json`, agents,
stories, `jwt-key`) is never touched by an update.

## 1. What exists today

- One binary, two roles. `ride daemon` serves the workspace; `ride connect`
  is the TUI. The Flutter app embeds the daemon in-process
  (`Daemon::embedded`) when no remote URL is given, or dials a remote one with
  a 30-day token. One machine runs at most one daemon per home, guarded by
  `daemon.lock` and the holder file.
- `tools/swap-ride.ps1` is the Windows manual prototype and the seed of the
  whole design: stop by port (not by name, so clients are not killed), back
  up the old binary, replace, restart hidden, probe readiness, and on failure
  print the rollback line. Everything below keeps that shape; the plan is to
  move it into the product on all three platforms.
- The Linux deployment (`deploy/`) runs the daemon as a systemd unit
  (`User=ride`, `StateDirectory=/var/lib/ride`,
  `ExecStart=/usr/local/bin/ride daemon …`, `Restart=on-failure`,
  SIGTERM handled) behind frp + Caddy; TLS terminates at the public host.
- Clients already survive a daemon restart: SSE streams carry keep-alives, a
  watcher that falls behind reopens from a snapshot, and the recent
  "quiet socket is found and reopened, and a lost command does not run twice"
  work covers reconnection and command idempotence. An update is, to clients,
  just a restart that takes a few seconds longer.
- The daemon already serves authenticated binary: media assets stream over
  HMAC-signed, expiring URLs outside the bearer middleware. Update artifacts
  are a smaller, rarer case of the same problem.
- Versions drift already: the Cargo workspace says `0.1.0` while the Flutter
  `pubspec.yaml` says `1.0.0+1`. The update design needs one source of truth
  (§10) before the first release ships.

## 2. Survey of the ecosystem

| Option | Platforms | Fit | Verdict |
| --- | --- | --- | --- |
| Sparkle 2 | macOS (+ community Windows ports) | Mature appcast + EdDSA + delta updates; needs native wiring per platform | Reject as the backbone; revisit for macOS GUI only |
| Squirrel (Win/Mac) | Win, macOS | Archived / dormant; its ideas already live on elsewhere | Reject |
| Velopack | Win, macOS, Linux | Active successor to Squirrel, but the runtime is a .NET library; nothing to embed in Rust/Dart | Reject (the brief's "Velopert"; assumed Velopack) |
| MSIX + App Installer | Windows | OS-native servicing and rollback, but self-signed certs must be trusted by every machine, and it covers one platform | Reject for private distribution |
| AppImage / AppImageUpdate | Linux desktop | Ride's Linux story is a headless daemon, not a desktop | Reject |
| deb/rpm + unattended-upgrades | Linux | Correct for a public fleet; repo hosting, GPG, and root installs are heavy for one private host, and root-owned paths fight daemon self-update | Defer; revisit if the fleet grows or the project goes public |
| cargo-dist + axoupdater | All (Rust) | cargo-dist builds a matrix and emits `dist-manifest.json` (version → artifact → hash); axoupdater embeds self-update but assumes GitHub/Gitea releases as the source | Borrow the manifest shape; reject the toolchain (private self-hosted source) |
| Self-hosted source + `ride upgrade` | All | The daemon already has HTTPS, auth, and file serving; one manifest format covers every component; swap/rollback is already prototyped | **Chosen** |

**Why self-hosted wins here.** Ride is private: one public Linux daemon is the
natural hub, every client already holds a token for it, and there is no store
or GitHub Releases to hang an updater on. Sparkle/MSIX/deb each solve one
platform's GUI packaging and would leave the daemon and CLI — the parts that
matter most — unsolved, so adopting any of them means maintaining two update
systems. The only genuinely new hard part we take on is the staged swap with
rollback, and `swap-ride.ps1` already sketches it.

**What we owe the borrowed idea.** The manifest below is a slimmed
`dist-manifest.json`: one version, a list of `(target, kind, name, sha256,
size)` artifacts, signed. If Ride ever distributes via GitHub Releases,
cargo-dist's manifest can be converted into ours with a script.

## 3. The chosen shape

```
build machine ──sign──▶ manifest + artifacts
      │
      └─ ride release publish ──POST──▶ hub daemon (the public VPS)
                                          /var/lib/ride/updates/
                                              0.2.0/{manifest.json,ride-….tar.gz, …}
                                              latest.json
      Linux daemon ── ride upgrade (self) ──┘ reads updates/ locally or over HTTP
      CLI / TUI   ── ride upgrade ── from the daemon it is connected to
      Flutter GUI ── Updates page  ── same manifest; staged swap on restart
      Agents      ── upgrade tool ── the daemon applies its own update
```

- The **hub** is just the public daemon wearing a second hat: it hosts
  `updates/` under the workspace root and serves the manifest and artifacts
  over the same HTTPS + auth as everything else. Any daemon can be a source
  for its clients; the hub is the source for other daemons and for itself
  (bootstrap: publish to it, then `ride upgrade` on it reads what was just
  published).
- Trust is end-to-end: every consumer verifies the manifest's Ed25519
  signature against public keys pinned in `config.json`, then each artifact's
  sha256 against the manifest. A compromised hub or tunnel cannot push code
  the release signer did not sign. The private key lives only on the build
  machine.

## 4. The manifest

`GET /api/updates/latest` (and `/api/updates/{version}` for history) returns:

```json
{
  "format": 1,
  "version": "0.2.0",
  "released_at": "2026-11-02T09:00:00Z",
  "notes": "Markdown changelog, shown by clients and readable by agents",
  "artifacts": [
    {
      "kind": "cli",
      "target": "x86_64-unknown-linux-gnu",
      "name": "ride-0.2.0-x86_64-unknown-linux-gnu.tar.gz",
      "size": 18739200,
      "sha256": "…"
    }
  ],
  "signature": "ed25519:…"
}
```

- `signature` is Ed25519 (minisign-style) over the canonical JSON of every
  other field. `config.json` gains:

  ```json
  "updates": {
    "source": "https://ride.example.com",
    "public_keys": ["ed25519:…"],
    "channel": "stable",
    "agent_apply": true
  }
  ```

  One release key for now; adding a second key before rotating is the
  documented path. **Trade-off:** key ceremony is manual (a lost key with no
  second key pinned bricks updates until config is edited by hand) — the same
  trade every minisign/tuf-style system makes, accepted at this scale.
- `kind` ∈ `cli` (the single binary, daemon and client alike), `gui` (a
  desktop app archive), `apk`. `target` is the Rust triple, or
  `universal-apple-darwin` / `android-arm64` where there is no triple.
- Versions are semver; clients compare with a small semver parse. The daemon
  refuses downgrades unless the operator asks for one explicitly
  (`ride upgrade --version 0.1.3` or `--rollback`).

## 5. Artifacts

| kind | target | contents |
| --- | --- | --- |
| cli | x86_64-unknown-linux-gnu | `ride` in a tar.gz — the systemd daemon host |
| cli | x86_64-pc-windows-msvc | `ride.exe` in a zip — Windows dev boxes and headless daemons |
| cli | x86_64-apple-darwin, aarch64-apple-darwin | `ride` per arch in tar.gz |
| gui | windows-x86_64 | the `Ride` app directory zipped, with `ride.exe` bundled inside as the update helper |
| gui | universal-apple-darwin | `Ride.app` zipped |
| apk | android-arm64 | the release APK |

- Storage on the hub: `updates/{version}/{name}`, immutable once written;
  `updates/latest.json` is the published pointer. Served by
  `GET /api/updates/{version}/{name}` under the bearer middleware (every Ride
  client already holds a token), with long cache headers — artifacts are
  content-addressed by sha256, so caching is safe.
- Upload: `POST /api/updates/publish` (§9), authenticated with the remote
  secret; the daemon re-verifies the manifest signature and each artifact's
  hash before accepting, then atomically rewrites `latest.json`.
- **Trade-off (signed URLs vs bearer):** the assets' expiring signed URLs
  would let headerless downloaders (Android `DownloadManager`) fetch without
  a token. The Android client downloads in Dart instead, where headers are
  trivial, so bearer-only keeps one auth path. Signed URLs remain a
  compatible extension if a download-manager path is ever needed.
- Downloads are capped in size and follow no redirects; artifact `name` is
  matched against a strict pattern. The updater treats the daemon as an
  untrusted server for content (signature is the trust), which also keeps a
  compromised hub from probing the daemon's own network via crafted URLs.

## 6. Applying updates

The universal sequence, on every platform, is `swap-ride.ps1` lifted into the
binary:

1. **Quiesce check** — refuse (HTTP 409 / CLI error) while any agent is
   answering or a task is mid-flight, unless `--force`.
2. **Fetch + verify** — download to a staging directory under a temp name,
   verify sha256 against the *signature-verified* manifest, unpack, and check
   free space first.
3. **Preflight** — run the staged binary's `--version` (a `ride doctor` smoke
   command is a later refinement). A binary that cannot even state its
   version never gets installed.
4. **Atomic swap** — install under a versioned path and flip a pointer; the
   running image is renamed aside, never overwritten in place.
5. **Restart** — exit; the supervisor (systemd, or the update helper on
   desktop) brings the new one up.
6. **Readiness probe** — port listening plus a `DaemonClient::probe`. Failure
   on Linux means the systemd start limit throttles the bad version and the
   operator rolls back; on desktop the helper restores the old directory and
   reports.

### 6.1 Linux daemon (the systemd host)

- The unit's `ExecStart` moves from `/usr/local/bin/ride` to
  `/var/lib/ride/bin/ride`, a symlink the `ride` user can flip:
  `/var/lib/ride/bin/ride → /var/lib/ride/versions/<version>/ride`. This is
  the one deployment change; `StateDirectory` already guarantees the
  ownership. **Trade-off:** `/usr/local/bin` stays as a convenience copy for
  interactive `sudo -u ride ride …`, but the service runs from the
  versioned path, because a non-root daemon cannot replace a root-owned
  binary — the alternative (sudo/polkit rules for `/usr/local/bin`) buys
  nothing for one host.
- The unit gains `Restart=always` (a `systemctl stop` still stops it: SIGTERM
  during a stop is not a restart). After flipping the symlink the daemon
  exits 0 and systemd restarts it into the new version within `RestartSec`.
  **Trade-off:** `Restart=always` also restarts an accidental clean exit —
  acceptable for a service whose only clean exit is a stop request or an
  update. The alternative (exit 75 + `Restart=on-failure`) logs every update
  as a failure and was rejected for noise.
- Rollback: `ride upgrade --rollback` re-flips the symlink to the previous
  retained version (keep 3) and restarts. Crash-loop protection is
  systemd's `StartLimitIntervalSec`/`StartLimitBurst`; a looped unit needs
  `systemctl stop ride && sudo -u ride ride upgrade --rollback && systemctl
  start ride`. Automatic rollback (an `ExecStartPre=` root helper that
  reverts the symlink when the previous start did not stay up) is deferred —
  see open questions.
- The hub updates itself with the same command: after publishing, `ride
  upgrade` on the hub reads `updates/latest.json` through the loopback and
  applies locally.

### 6.2 `ride` CLI / TUI on Windows and macOS

`ride upgrade` replaces the binary in place: write `ride.new` beside the
current one, verify, rename the running image to `ride.old` (rename-while-
running is legal on Windows), rename `ride.new` into place; `ride.old` is
cleaned on the next run. The source defaults to the daemon the client last
connected to (its token already works); `updates.source` in `config.json` is
the fallback and the override.

### 6.3 Windows GUI

The app directory (exe + DLLs) cannot be replaced while running, but it can
be renamed. While the app runs: download + verify + unpack the staged
directory next to the install. On "Restart to update" (or app quit), the
app spawns the bundled `ride.exe upgrade apply --app-dir <dir> --wait-pid
<pid> --relaunch Ride.exe` detached; the helper waits for the app to exit,
renames the current directory to `Ride.old-<ts>`, moves the staged one into
place, relaunches, and removes the old directory once the new app reports
up. On any failure it renames the old directory back and relaunches it —
the readiness probe from `swap-ride.ps1`, moved into the helper. Bundling
the CLI inside the GUI archive gives every install its own updater and
covers headless use; the GUI embeds the daemon anyway, so GUI updates
update the daemon too.

### 6.4 macOS GUI

The same helper, macOS dialect: after the app exits, trash the old `Ride.app`
(deleting a running app's files is legal on macOS, but exiting first keeps
it boring), move the staged `Ride.app` in, `open` it. Sparkle would give
delta updates and native polish here, at the cost of a second update system
and (in practice) code signing requirements the private build does not meet
yet — deferred, see open questions. Note: artifacts downloaded in-app (Dart
HTTP) do not get the quarantine attribute browsers attach, so Gatekeeper
prompts are not newly introduced by this flow.

### 6.5 Android

No self-swap: the Updates page checks the manifest, downloads the APK with
the bearer token to app storage, and hands it to the package installer; the
user confirms. **Constraint:** Android only installs an update whose signing
certificate matches the installed app — the current debug keystore satisfies
that only if the same machine keeps building releases. Deciding the keystore
story (a kept-forever private keystore) must happen before any Android
update ships, because changing it later forces an uninstall/reinstall.

## 7. Service continuity

- To the daemon's clients an update is a restart: SSE streams end, clients
  reconnect with backoff, watchers reopen from snapshots, commands do not
  run twice. Before exiting, the daemon broadcasts a `restarting` system
  event on the streams so GUIs can show "updating…" instead of "connection
  lost".
- Quiescence (§6 step 1) is the agent-side continuity guarantee: a normal
  upgrade never interrupts an answering agent; it applies between turns.
  History is already persisted per row, so even a `--force` restart at worst
  leaves a partial turn in the log, the same as a crash today.
- The workspace (`config.json`, agents, stories, `jwt-key`, media) is not
  touched; tokens stay valid because the key survives the update.

## 8. Triggers

- **Manual:** `ride upgrade [--check|--version v|--rollback]` on any host;
  the GUI gets an Updates page (current version, check now, changelog,
  "Restart to update").
- **Automatic (opt-in):** `updates.auto` ∈ `off` | `notify` (default: check
  daily and on launch, badge the UI) | `apply` (download and stage
  unattended; still human-restarted). The daemon itself never auto-applies.
- **Agent-driven — the "self-evolving" path.** A new daemon-side tool,
  available to top-level agents the way `sources` and `media` are:

  ```
  upgrade.check()            → { current, latest, notes, artifacts }
  upgrade.apply(version?)    → { status: "queued" | "applied", version }
  upgrade.status()           → { current, pending, last_attempt, history }
  upgrade.rollback()         → re-flip to the retained previous version
  ```

  Guardrails, because an agent updating the daemon that hosts it is a
  self-modifying move:

  - The same signature and quiescence gates as every other trigger; the
    manifest's `notes` are the agent's release notes to read before deciding.
  - `apply` is **deferred**: it returns `queued` and the daemon applies the
    update once the requesting agent's own run has settled, so the agent
    finishes its turn (and its report) on the old runtime.
  - Single-flight lock, and a cooldown (one apply per 10 minutes) so an
    agent cannot thrash versions.
  - `updates.agent_apply: false` in `config.json` disables the tool
    entirely; it answers with a refusal, not an error.
  - Every attempt lands in an `updates` audit table (version, trigger:
    `user` | `agent:<id>` | `auto`, outcome, timestamp) shown on the Updates
    page and readable via `upgrade.status()` — so a surprising version has a
    paper trail.

  An agent could also run `ride upgrade` through its client-side shell tool,
  but that is not the sanctioned surface: it runs on whatever client
  happened to ask, if one can run shells at all. The daemon-side tool is the
  designed path; the system prompt for top-level agents documents it
  alongside `sources` and `sub_agent`.

## 9. Build and publish

- **Who builds:** one release script (`tools/release.sh`, the successor of
  `deploy/build-ride.sh`) run by a maintainer or CI: Linux CLI (on the VPS
  or a container), Windows CLI + GUI and Android on a Windows box, macOS CLI
  + GUI on a Mac. Full cross-compilation is not required; the script just
  needs the three platforms' artifacts in one directory.
- **Versioning:** the Cargo workspace version is the version; the script
  rewrites `pubspec.yaml` to match and refuses to publish if they diverge.
  Both appear in `ride --version` and the GUI's About page.
- **Signing:** the script hashes each artifact, assembles the manifest, and
  signs it with an Ed25519 key (`tools/release-key` held by the builder;
  passphrase-protected). The matching public key is in every deployment's
  `config.json`.
- **Publishing:** `ride release publish --url https://ride.example.com
  --secret … <dir>` POSTs manifest and artifacts to `/api/updates/publish`;
  the hub verifies and activates. From push to "clients see it" is one
  request — no SSH, no systemd touch.

## 10. Rollout

**P1 — Linux daemon self-update (minimal, the milestone that matters).**
Manifest format v1 and the `/api/updates` routes; `updates` config block;
`ride upgrade` on Linux with fetch/verify/preflight/symlink-flip/exit;
unit migration to `/var/lib/ride/bin/ride` + `Restart=always`;
`ride upgrade --rollback`; release script for the Linux artifact only.
*Acceptance:* publish 0.2.0 from a dev shell; on the VPS `ride upgrade`
moves 0.1.0 → 0.2.0 with SSE clients reconnecting and no history loss; a
deliberately broken artifact is refused before install; a deliberately
broken binary is stopped by the start limit and rolled back by command.

**P2 — desktop clients.** Extend the matrix with Windows/macOS CLI and GUI
archives; the `upgrade apply` helper with staged-directory swap and relaunch;
the GUI Updates page; the Android APK download + installer intent, after the
keystore decision. *Acceptance:* from any connected client, "check →
download → restart to update → app comes back on the new version" works;
killing the helper mid-swap restores the old app on next launch.

**P3 — agent-driven.** The `upgrade` tool domain with deferred apply,
quiescence, cooldown, audit table, `agent_apply` switch, and system-prompt
docs; the `restarting` SSE event; optionally the `ExecStartPre` auto-rollback
helper and `ride doctor`. *Acceptance:* an agent asked to "upgrade Ride"
reads the notes, calls `upgrade.apply`, finishes its turn, and the workspace
comes back on the new version with the audit row naming the agent; with
`agent_apply: false` the same request is politely refused.

## 11. Open questions

- **Auto-rollback on the daemon.** A root `ExecStartPre` helper that reverts
  the symlink when the previous start did not stay healthy would close the
  gap between "crash-loop stopped by systemd" and "service actually back".
  Manual rollback may be enough forever at one host.
- **Keystore ceremony (Android) and code signing (macOS/Windows).** The debug
  keystore and unsigned desktop builds are fine for the owner's machines;
  anything wider needs a kept-forever keystore, Developer ID + notarization
  (also a prerequisite if Sparkle is ever adopted), and a Windows cert.
- **Protocol compatibility.** No minimum-version handshake exists between
  clients and daemon. A new client against an old daemon (or after a
  rollback) should degrade gracefully; the manifest already carries the
  information a future `min_client` / `min_daemon` field would need.
- **Release key rotation** is manual and requires pinning the new public key
  before the old key retires; worth a checklist entry in `deploy/README.md`
  when P1 lands.
- **Delta updates** are deferred: artifacts are tens of megabytes and the
  deployment is private; if update volume ever matters, the manifest format
  leaves room for a `delta` kind without breaking format 1 readers.
- **Who watches the hub:** the hub's own updates are triggered on the hub
  itself after publishing. If the hub is down, nobody updates anything —
  acceptable while there is exactly one; a second source would just be
  another daemon with the same key pinned.

## 12. Deferred / rejected, in one line each

- Sparkle: only if macOS GUI distribution goes public and signed.
- Squirrel, Velopack: unmaintained or .NET-bound; their supervisor +
  versioned-directory pattern is already borrowed into §6.3.
- MSIX: certificate trust does not fit private single-machine distribution.
- AppImage: Ride on Linux is a headless daemon.
- deb/rpm repositories: revisit for a public release or a fleet; they would
  also own the unit file, which is a real benefit then.
- cargo-dist + axoupdater: manifest shape borrowed; the GitHub-release
  assumption does not fit, and a thin `ride upgrade` is smaller than a fork.
