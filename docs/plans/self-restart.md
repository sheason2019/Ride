# Self-restart — Design

**Date:** 2026-11-01

> 过时：§1 描述的是 2026-11-01 那棵树——`deploy/`、`health.rs` 都不在 HEAD，客户端也从 SSE 换成了 WebSocket；决策部分尚未实现。

**Goal:** Ride's daemon and the clients that host it survive their own crashes.
When the process dies, hangs, or tears its data mid-write, the service comes
back on its own — detected, restarted with storm protection, diagnosed, and
consistent — without a human at the console. This is the crash-recovery half of
the continuity story; `self-update.md` is the update-driven half.

**Non-goals:** restarts and rollbacks *caused by updates* (owned by
`self-update.md` §6 — this plan adopts its decisions and only adds what a
crash needs beyond them); disk-level durability against power loss (fsync
policy is surveyed, decided against for now, and listed as open); fleet
management; auto-restarting the desktop GUI app itself (the OS and the user do
that; what the app does *before* dying and *after* relaunch is in scope).

## 1. What exists today

**The systemd host (`deploy/`).** The unit runs `ride daemon` as `User=ride`
with `Restart=on-failure`, `RestartSec=3`, `TimeoutStopSec=20`, and nothing
else: no `StartLimit*`, no watchdog, no journal environment. SIGTERM and
Ctrl-C are awaited in `ride-cli/src/cli.rs` (`wait_for_shutdown`; on Windows
only Ctrl-C exists), after which the process exits 0 — a clean exit that
`on-failure` correctly does *not* restart. A panic unwinds the default
`panic=unwind` build (no `[profile]` override in the workspace), so a panicking
main task exits 101 and systemd restarts it in three seconds. What nothing
detects: a *hung* process (deadlocked, CPU-pegged, wedged IO) looks healthy
forever, and so does a process whose serve loop has died.

**Inside the daemon.** There is no panic hook, no `catch_unwind`, no watchdog
thread, and no readiness endpoint. `health.rs` is a resource sampler — an
authenticated SSE stream of CPU/memory numbers — not a liveness probe, and it
sits behind the bearer middleware like everything else. A panic inside one
request's task kills that connection only, which is good fault isolation; but
`daemon.rs::serve` spawns the accept loop, prints `ride daemon error: …` if it
fails, and lets the task end — the process stays alive, still holding
`daemon.lock`, serving nothing. Under systemd the unit looks healthy; embedded,
no one re-binds. This is the one genuinely unrecoverable state in the current
design.

**The claim and the holder.** One daemon per home is guaranteed by an fs2
exclusive lock on `daemon.lock`, held for the process's life; the OS releases
it when the process dies, however it dies, so *crash detection between
processes is already implicit and free*. The holder file (`{pid, url}` beside
the lock) is advisory: a stale one is deleted by whoever next acquires the
claim, `running_url` probes the lock with `try_lock_shared` to ask "is anyone
alive on this home?", and `last_port` reuses the previous port so a successor
comes back where clients already dialed. Windows's `ERROR_LOCK_VIOLATION`
(code 33) is mapped explicitly.

**The embedded daemon.** The GUI and TUI host the daemon in-process
(`Daemon::embedded`, called from `ride-flutter/rust/src/api.rs::start`,
`ride-ratatui/src/app.rs`, and `DaemonClient::probe` for loopback URLs).
`embedded_in` is single-flight per process (a static mutex), prefers whoever
already holds the claim, and `std::mem::forget`s the daemon so it outlives the
call. The re-raise logic is `Session::retrying`
(`ride-daemon/src/http/session.rs`): every live stream reopens on break with
exponential backoff (250 ms doubling to an 8 s cap, reset after a stream stays
open 10 s), and a *local* credential (the key credential, not a remote token)
calls `Daemon::embedded_in` after each failed attempt — so a client takes over
the home after its previous holder exits. Claim races resolve two ways: the
loser of the lock gets `AlreadyRunning` and re-reads the holder's URL; a bind
failure on the remembered port falls back to `DEFAULT_PORT`.

**The zombie-claim gap.** If the embedded daemon's serve task dies while the
process lives (the `axum::serve` error path above), the process still holds
the claim, `running_url` still answers the stale holder URL, and `retrying`
re-dials a dead port forever. The client cannot mend itself because its own
zombie claim is in the way. Nothing watches the serve task; `serve` returns
only an `AbortHandle`.

**Clients across a break.** Much is already in place: SSE keep-alives every
15 s (axum default) with a 35 s quiet window, WS pings every 10 s with a 30 s
window, backoff on reopen, watchers that fall behind reopening from a
snapshot, and command idempotence so a lost frame does not run twice
(`connection/server.rs` task ids; commit `da3bdade`). The TUI has a
disconnected screen and a reconnect flow that can switch URLs. What no client
can distinguish today: a daemon that went away for an update (self-update's
`restarting` event, still unimplemented) from one that crashed — a crash is a
silent break, indistinguishable from a network blip.

**Data on disk across a crash.** The conversation store is crash-first by
construction: every committed mutation appends one base64-encoded loro update
per line to `updates.log` (`persist`), every streaming increment of an answer
is appended synchronously as it happens (`keep_now`, called from
`journal.rs`'s draft loop), and `snapshot.loro` is written through a temp file
and renamed before the log is deleted (`write`, `persist_whole_locked`).
Opening replays the log (`import_log`), and a record that was mid-write when
the process died is sealed by `draft_end` and persisted — a crash mid-answer
leaves a closed partial record, not a dangling draft. Store writes
(`config.json`, agent records) are temp-and-rename under one workspace gate.
Agent runtimes load lazily, so one corrupt conversation breaks that agent,
not daemon startup.

The two known soft spots, stated once and not re-litigated here: a torn tail
line stops the replay with an `eprintln` warning and the rest of the log is
dropped — the silent truncation already investigated by branch-sleuth — and
there is no `sync` anywhere, so the guarantees are against *process* crashes,
not power loss.

## 2. Survey: who restarts a crashed process

| Option | Platforms | Fit | Verdict |
| --- | --- | --- | --- |
| systemd `Restart=` + `StartLimit*` | Linux | Already the deploy; every restart/storm knob needed, native | **Chosen** (Linux) |
| systemd watchdog (`WatchdogSec` + `sd_notify`) | Linux | The only thing that catches a *hang*; needs `Type=notify` and a pinging task | **Chosen** (Linux) |
| launchd agent, `KeepAlive=true` (crashed/janitor) | macOS | The macOS-native supervisor for a headless `ride daemon`; a GUI app should not be KeepAlive'd | Chosen for headless macOS (R3) |
| Windows service + failure recovery (`sc failure`) | Windows | Native: restart-on-crash with delay; `ride.exe daemon` is console-shaped but service-able | Chosen for headless Windows (R3) |
| Scheduled-task watchdog | Windows | `schtasks` minute-armed check of the holder/port; no service rights needed, but polling | Fallback if the service path fights Flutter-free `ride.exe` hosting |
| NSSM / WinSW | Windows | Mature service wrappers; third-party binaries in a private deploy | Reject |
| In-app supervisor (GUI spawns a child daemon, monitors, restarts) | All desktop | Decouples GUI crash from daemon, but re-architects the embedded model self-update §6.3 builds on | Reject for now; revisit if GUI crashes hurt |
| In-process supervision (watch the serve task, re-bind) | All (embedded) | Fixes the zombie-claim gap with no new processes; the same code helps standalone | **Chosen** (R2) |

**Why supervision splits this way.** Ride already has exactly one external
supervisor story per platform (systemd on the Linux host) and exactly one
internal one (the embedded daemon in a client process). Adding a supervisor
*beside* the GUI would be a third process model for a private deployment;
teaching the existing two to detect death (systemd already does), hangs
(watchdog), and internal serve death (in-process watcher) is the smaller,
uniform path.

## 3. Crash detection: death, hang, and unreadiness

Three distinct failures need three detectors; today only the first exists.

- **Death.** Solved by the OS supervisor on Linux (restart on non-zero exit /
unclean signal), and by the file lock anywhere else: when the holder dies the
claim evaporates, and the next `embedded_in` or `systemctl` start reclaims the
home. No new code.
- **Hang.** A wedged daemon must be killed and restarted from outside itself.
  The unit becomes `Type=notify` with `WatchdogSec=30`; the daemon pings
  `sd_notify(0, "WATCHDOG=1")` from a task whose only other job is watching the
  serve handle (§ R1/R2 below share one loop). The ping must not wait on agent
  work — a three-hour tool call is a *busy* daemon, not a hung one — and it
  will not: the heartbeat is the runtime loop, not the request handlers.
  **Trade-off:** `Type=notify` means a daemon that reaches `READY=1` late (a
  slow workspace open) must do so within `TimeoutStartSec`, else systemd kills
  it just as it was getting up. Set `TimeoutStartSec=60` and send `READY=1`
  after the listener binds, not after every agent warms.
- **Unreadiness.** Today a swapper probes the TCP port (`swap-ride.ps1`) or a
  client opens an authenticated SSE endpoint (`DaemonClient::probe`, 5 s
  budget). Add two unauthenticated endpoints, deliberately outside the bearer
  middleware: `GET /healthz` answers `200 {}` the moment the accept loop runs;
  `GET /readyz` answers 200 only after the workspace is open and auth admits
  tokens, else 503. **Trade-off:** the daemon's CLI default binds
  `0.0.0.0`, and the public path forwards everything through Caddy — so these
  endpoints are reachable by strangers. They must leak nothing: an empty JSON
  body, no version, no uptime; the authenticated `/api/health` stream keeps
  the rich data. Readiness, not liveness, is what an update swap or an
  `ExecStartPost` probe should wait on.

**In-process supervision (the zombie-claim fix).** `serve` gains a supervisor:
the spawned task's completion is observed, and if it ends without being asked
to, the daemon re-binds with the same retrying backoff the clients use. If
re-binding keeps failing, the standalone process should exit non-zero —
handing the problem to systemd, which is better at retries, backoff, and
logging than an inner loop — while the embedded daemon must instead release
its claim and let `embedded_in` start clean, because exiting would take the
GUI with it. This is the one behavior that differs between the two hosts, and
it belongs in `daemon.rs` behind the same code path.

## 4. Restart policy and crash loops

- **Policy.** Adopt `Restart=always` from self-update §6.1 without re-arguing
  it; crashes are a strict subset of "always". Keep `RestartSec=3`.
- **Storm protection.** Make the start limit explicit rather than default:
  `StartLimitIntervalSec=60`, `StartLimitBurst=5`. A daemon that crashes
  faster than it can serve trips into `failed` and *stays* there — the storm
  does not eat the host — and one documented command recovers:
  `systemctl reset-failed ride && systemctl start ride`.
- **Backoff within the storm.** On systemd ≥ 254, `RestartSteps=4` +
  `RestartMaxDelaySec=60` grows the gap between attempts; on older systemd the
  fixed `RestartSec=3` stands. The version-dependent lines ship commented in
  `deploy/ride.service` with the minimum-version note, the way
  `deploy/README.md` documents the rest of the unit.
- **Automatic rollback — the minimal completion of self-update's deferred
  question.** self-update §11 defers an `ExecStartPre` auto-rollback; the
  smallest sound shape, requiring no daemon changes beyond a stamp:
  1. The daemon writes a *health stamp* (`/var/lib/ride/run/healthy`, mtime is
     the payload) only after `readyz` would pass — listener bound, workspace
     open — and refreshes it from the heartbeat task every 10 s.
  2. A tiny root `ExecStartPre` compares: if the stamp's mtime is older than
     the last boot's start attempt and a previous version directory exists,
     flip `/var/lib/ride/bin/ride` back to it and log one journal line.
  **Trade-offs:** the helper runs as the service user, not root —
  `/var/lib/ride/bin` and the version directories live under
  `StateDirectory=ride`, which self-update §6.1 already guarantees the `ride`
  user can flip, and systemd runs `ExecStartPre` as `User=` unless the line is
  `+`-prefixed, which this must not be. And rollback fires only when a
  *retained previous version* exists — a crash loop caused by workspace data
  would ping-pong between two binaries and is excluded by design: no previous
  version, no rollback, the start limit handles it. Manual
  `ride upgrade --rollback` (self-update §6.1) remains the operator path and
  is not replaced.

## 5. Crash diagnosis

- The journal already carries stderr (`journalctl -u ride`); the unit gains
  `Environment=RUST_BACKTRACE=full` so a panic prints where it died, not just
  that it died.
- A panic hook logs the payload and, for the workspace's sake, writes a
  `last-crash` note (time, pid, version, one-line cause) under the workspace
  root. The daemon reads it on the next start and emits it as a system event
  (§7), so "what happened last night" is a question the *agent* can answer,
  not a journal grep.
- On Windows, a hidden `Start-Process` daemon (the `swap-ride.ps1` shape) has
  no console and stderr is lost. When stdout is not a terminal, the daemon
  appends to a rotating `daemon.log` (a few MB, a handful of files) under the
  workspace run directory. **Trade-off:** one more file in the workspace tree
  versus the only crash record on headless Windows — cheap.

## 6. Data consistency across the crash window

The design is already eager-persist, and this plan keeps it: nothing is added
on shutdown (there is no flush-on-exit to get right, which is precisely why
crashes are cheap), and nothing is buffered across the window. What each
window leaves:

| Window | State on disk after | Recovery today |
| --- | --- | --- |
| Mid-`append` of one update line | A torn base64 tail | `import_log` stops at the first undecodable line; loss bounded by that line |
| Mid-`persist_whole` snapshot rename | Orphan `tmp-<uuid>` file | Harmless; the snapshot is old or new, never half |
| After snapshot rename, before log delete | New snapshot + old log | Replay is idempotent (loro imports are); no-op |
| Mid-answer streaming | Draft record sealed by `draft_end` on open | Closed partial record — the intended shape |
| Snapshot itself unreadable (disk damage; rename cannot tear) | `RideError::Corrupt` for that conversation | The agent's runtime load fails; daemon stays up |

Two adjustments, both small:

- **Make the torn tail loud where it counts.** The behavior (stop at the tear,
  drop the tail) is correct and stays; the `eprintln` is not enough because
  nobody reads a hidden console. The daemon records a workspace event row —
  "history truncated at line N of updates.log on open at T" — visible to the
  owning agent and the GUI. This is the operator-facing surface of the
  branch-sleuth finding, not a re-investigation of it.
- **Quarantine before refusing.** A conversation whose snapshot fails to open
  is renamed aside (`snapshot.loro.corrupt-<ts>`) and the agent starts from an
  empty document with its logs intact, rather than failing its runtime load on
  every start forever. **Trade-off:** an unreadable snapshot is unrecoverable
  either way (the log was deleted at the last compaction — there is no second
  copy to rebuild from); the choice is only between a permanently broken agent
  and an empty one that *tells you* what it lost.

Explicitly not changed: no fsync. Process-crash consistency comes from the OS
page cache; power-loss durability would cost a `sync_data` per streamed token
or batched fsync jitters, and the deployment backs up `/var/lib/ride`. Open
question §10 records the lever.

## 7. Clients across a crash

The reconnect machinery is done and shared with updates (backoff, quiet-socket
detection, not-twice commands, snapshot reopen). The gap is *naming*: clients
cannot tell a crash from a blip from an update.

- Unify on one system-event vocabulary with self-update's `restarting`
  proposal: `system` events carry a `reason` — `updating` (self-update's case,
  sent before the break) or `stopping` (operator stop). A crash has no
  forewarning by definition; it is the break with *no* prior event.
- On every stream reopen the daemon's first frame becomes a `hello`:
  `{version, started_at, last_crash?}`. A client that reconnects and sees
  `started_at` move (or `last_crash` set) shows "daemon restarted — recovered
  from a crash at T", where a same-process reopen is just a blip. This one
  event makes every crash visible in every UI for free, including the GUI's
  sync indicator, and gives the top-level agent the fact in-band.

## 8. Rollout

**R1 — Linux supervision hardening (the milestone that matters).** Unit:
`Restart=always`, explicit start limit, `Type=notify` + `WatchdogSec=30` +
`TimeoutStartSec=60`, `RUST_BACKTRACE=full`, commented `RestartSteps` lines.
Daemon: sd_notify heartbeat task, `/healthz` + `/readyz`, panic hook +
`last-crash` note, torn-tail event row, snapshot quarantine. *Acceptance:*
`kill -9` the daemon → serving again within ~5 s with clients reattached;
`kill -STOP` it → watchdog restarts it within `WatchdogSec`; a deliberate
crash loop trips into `failed` within the burst window and one command
recovers; a workspace with a torn log and a corrupt snapshot opens with both
facts visible to the agent instead of stderr.

**R2 — embedded supervision and the hello.** The serve-task supervisor in
`daemon.rs` (re-bind with backoff; release claim and exit-clean to
`embedded_in` when the inner bind keeps failing); the reconnect `hello` frame
and its `last_crash` field; the GUI's "recovered" state. *Acceptance:* kill the
serve task inside a running GUI (a debug hook) → the daemon re-binds the same
port within the backoff window and streams resume with one `hello`, no app
restart; a second client on the same home watches the takeover without
changing its URL.

**R3 — loop rollback and headless desktop.** The health-stamp +
`ExecStartPre` rollback from §4, completing self-update's deferred open
question; `sc failure`-configured service definition (or the documented
scheduled-task watchdog) for headless Windows `ride daemon`; a launchd agent
with `KeepAlive` for headless macOS; `daemon.log` rotation when detached.
*Acceptance:* publish a binary that binds then dies → the stamp never lands,
the unit rolls itself back to the previous version and serves within two
restart cycles, and the journal names the flip; the same binary on a Windows
service host restarts per its failure actions with a readable `daemon.log`.

## 9. Boundary with self-update.md

| Topic | Lives in | This plan's relation |
| --- | --- | --- |
| Restart policy (`Restart=always`), symlink layout, `ride upgrade` | self-update §6.1 | Adopted verbatim; not re-argued |
| Start-limit crash-loop protection | self-update names it (§6.1) | Detailed here with values and storm semantics |
| `ExecStartPre` auto-rollback | self-update defers (§11) | Completed here (§4), as the minimal path their deferral asked for |
| `restarting` event | self-update proposes (§7, P3) | Extended into one reason-carrying vocabulary plus the post-crash `hello` (§7) |
| Desktop update helper, staged swap, relaunch | self-update §6.3–6.4 | Untouched; the helper's readiness probe gains `/readyz` as a better signal |
| Crash detection, hang detection, diagnostics, data-on-crash | this plan | New |

No conflicts found. The two deliberate crossings — adopting `Restart=always`
rather than proposing a crash-specific policy, and taking over the deferred
rollback question — are the whole overlap.

## 10. Open questions

- **fsync.** `sync_data` on the log append (per line, or on a short timer)
  would close power-loss windows at a throughput cost paid on every streamed
  token. Probably never worth it for this deployment; decided when someone
  hosts on hardware without a battery-backed cache.
- **`/healthz` exposure.** Empty bodies through the public proxy are dull, but
  if even the *existence* of the endpoint bothers the threat model, gate both
  endpoints on a loopback peer and let remote probes use the authenticated
  `/api/health` they already hold tokens for.
- **Watchdog sensitivity.** `WatchdogSec=30` assumes the heartbeat task is
  scheduled within 15 s under load. Tokio starvation under a pathological
  blocking call would false-positive the watchdog into a restart loop of its
  own; if that shows up, the heartbeat moves to a dedicated thread (the sd_notify
  call is async-free anyway).
- **Rollback scope.** §4 rolls back only update-installed regressions (a
  previous version must exist). A crash caused by workspace data will loop
  within one version until the start limit parks it; auto-detecting that
  distinction from inside a crash loop is not attempted.
- **Windows service identity.** `LocalService` has no `~/.ride`; the service
  needs an explicit `--home` and an account that owns it. The deploy docs must
  pick before R3 ships, the way `deploy/README.md` picked the systemd user.
- **GUI crash and the daemon with it.** Rejected for now (§2); the honest
  question is whether an overnight unattended *desktop* host (a GUI left
  running) ever matters enough to split the daemon out of the app process.
- **Who heals the hub.** Same answer as self-update §11: one host, systemd
  heals the process, a human heals the machine.

## 11. Deferred / rejected, in one line each

- NSSM / WinSW: third-party binaries to solve what `sc failure` already does.
- GUI-hosted child-process supervisor: re-architecture; revisit only if
  embedded-host crashes become the dominant failure.
- A separate watchdog process on Linux: systemd already is one.
- Kubernetes / container health probes: no fleet, no containers.
- Auto-rollback across arbitrary crashes: version ping-pong is worse than a
  parked unit with a journal.
