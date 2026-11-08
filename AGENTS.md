# Rules

## Commit as you fix

Commit a fix as soon as it is made: one problem, one commit. A plan or a
document lands the same way. The user's word is no longer needed, though
they may still ask for a commit by hand. The message stays an imperative,
all-lowercase sentence naming what the user sees.

## Format by hand

Run `cargo fmt` before you commit, and stage only what the commit is about —
how fine the commits sit is the committer's to choose.

The pre-commit hook is back, at `.githooks/pre-commit` (`core.hooksPath` names
it). It runs `cargo check --tests` and, when the Flutter client is here,
`flutter analyze`. It exists because a Rust type the bridge exposes is read by
Dart through generated bindings: a field that moves on one side and not the
other compiles in Rust and in Dart separately and fails only when someone
builds the client. Both checks answer from cache in seconds when nothing moved.

Skip it with `git commit --no-verify` for a commit that cannot affect either —
a document, a script. Not because the check is in the way.

## Generated files are generated

`crates/ride-flutter` has two generators, and both write files that are
committed:

| What | Command, from `crates/ride-flutter` |
| --- | --- |
| The bridge's bindings — `rust/src/frb_generated.rs`, `lib/src/rust/` | `flutter_rust_bridge_codegen generate` |
| The translations — `lib/l10n/generated/` | `flutter gen-l10n` (from `lib/l10n/*.arb`) |

Never edit either by hand. They are committed so a build needs no generator,
not because they are the source: a hand edit is one the next run throws away,
and until it does, the two disagree.

What disagreeing costs: I removed a bridge function by hand once. The Rust and
Dart sides stayed consistent, so it compiled and the tests passed — but the
`funcId`s no longer matched what the generator numbers, and the file carried a
stale content hash. Nothing caught it until the generator ran again.

The rule: change the source (`crates/ride-flutter/rust/src/api.rs` for the
bridge, `lib/l10n/*.arb` for the translations), run the command, commit what it
wrote. If a generated file changed and no source did, the change is the
generator's — take it, do not rule on it.

Needs `flutter` on `PATH` for the bridge generator; it asks the toolchain for
its version and stops without one. On the server:
`PATH=/home/dev/flutter/bin:$PATH`.

## Work in a worktree

Do your work in your own `git worktree` — always under `.worktrees/` (for
example, `.worktrees/<task>`, already ignored by `.gitignore`), never at a
sibling directory or anywhere else, on the commit you build on — and bring your
commits to `main` yourself (with `git update-ref` guarded by the old value when
others may land commits too). The shared checkout's index and stash are not
yours to touch: no stashing, no staging on another task's behalf, no resetting
what you did not commit. Clean the worktree up when you are done. Every commit
must build: `cargo check --tests` on the tree you are about to hand over.

## A big change lands on a branch first

A fix lands on `main` as soon as it is made. A change that is not a fix — a
different library, a different protocol, a different shape of the code — lands
on a branch, and `main` moves only once the user has looked at it. The
difference is what the tests cannot answer: a measurement says a renderer got
four times cheaper and says nothing about whether the page still reads right,
and only the user can say that.

Say which it is before starting, so the branch exists from the first commit
rather than being cut out of `main` afterwards.

## cargo check only

Use `cargo check` to verify compilation. Do not run `cargo build` and do not run
`cargo test` unless the user asks. Compilation is the signal you are allowed to
act on; the rest is scheduled by the user.

## One source of truth

The server checkout `/path/to/ride`, on `main`, is the only place a
commit lands: work in its worktrees and push from there. Other machines are
build farms only — they pull from origin and build what the server shipped;
they never edit or commit.

---

# Code Hygiene & Anti-Bloat Rules (Mandatory for All Agents)

## 1. One truth, one channel — never build a parallel mechanism

- **Conversation state lives in one Loro document (`Conversation`), synced over one duplex WebSocket (`/api/agents/{id}/events`).**
  - Prompts, tool results, inbox entries (`inbox`), run status (`state.run`), waiting question id (`state.waiting`), model/effort (`config`), token usage (`spent`), persona, memory, cast, and story logs **all** live in that single Loro document and persist to a single `snapshot.loro` file.
  - **Do NOT** introduce sidecar log files (e.g. `updates.log`), `EphemeralStore` / `LiveState` side channels, extra HTTP sync endpoints (`GET/PUT /doc`), or secondary broadcast buses to carry state that belongs in the document.
- **Streams run over WebSocket (`http::sse::ws` and `Session::live` / `live_duplex`).**
  - The WebSocket layer already handles heartbeats (`PING_EVERY = 10s`, `QUIET_AFTER = 30s`) and automatic reconnect with backoff.
  - **Do NOT** add application-level HTTP `/ping` routes, manual `last_seen` sweep timers, or SSE (`eventsource-stream`) endpoints alongside WebSockets.

## 2. Delete what you replace in the same commit

When you change how a feature works, **remove the old code completely in the same commit**. Leaving dead code behind is the #1 cause of codebase rot.

- **No dead enum variants or event forwarders**: If an event variant (`AgentRuntimeEvent`, `ride_agent::Event`, `Command`) has no real consumer (or only a match arm that does `{}`), delete the variant and its sender call. Never broadcast per-token deltas onto a channel if nobody reads them.
- **No pass-through wrapper methods**: Do not write 20 one-line methods on a wrapper struct that just forward to an inner field (`self.inner.foo()`). Use `Deref` or expose the inner type directly.
- **No unused parameters or `_` prefixes to silence warnings**: If a parameter (like `_source: LogSource` or a `returned: []` slice) is ignored or always empty, remove it from the function signature and all callers. Do not slap `#[allow(dead_code)]` on unused production code.
- **No legacy schema migrations or compatibility shims**: Unless explicitly requested by the user, do not keep multi-generation format migrations, backup file writers, or fallback field readers for obsolete shapes.
- **No `#[cfg(test)]` / `#[cfg(not(test))]` branches in production logic**: Tests must exercise the exact same code path and persistence flush (`persisted().await`) as production. Never write a separate Loro serializer or mock state machine for tests; use `Conversation::from_records` / `prompts::history_of`.
- **Zero compiler warnings**: `cargo check --tests` across the entire workspace must finish with **0 warnings**.

## 3. Complexity & performance discipline — no $O(N)$ on hot paths

A conversation can grow to **thousands of records** and **tens of megabytes**, and streaming answers arrive at **60+ tokens per second**.

- **Never walk `0..row_len()` on every frame or every token**:
  - In a conversation, all records before the active tail are **immutable once settled** (`record.state != State::Writing` and all tool calls have `ended_at.is_some()`).
  - Both GUI (`ride-flutter`) and TUI (`ride-ratatui`) must index and render **lazily by viewport `index`** — only decoding and laying out the rows visible in the viewport plus the active tail.
- **Statefully keep decoded data and rendered lines — do not invent hash caches**:
  - Keep decoded Loro records and rendered UI lines statefully in the slot for that `index`.
  - **Do NOT** re-decode Loro containers, re-run `serde_json::to_value` on tool results, or clone `Vec<Line>` / `HashMap`s inside a per-frame loop.
  - **Do NOT** invent ad-hoc hash functions (like hashing block lengths and clock buckets on every frame) to guess whether a row changed. Settled rows never change unless the viewport width changes, the render mode changes, or the user explicitly toggles a fold on that row's `id`.

## 4. Pre-flight checklist before you commit

Before running `git commit`, ask yourself:
1. Did I add a new struct, channel, endpoint, or wrapper method that duplicates something `Conversation`, `Replica`, or `Session` already does? If yes, delete it and use the existing one.
2. Did my change make any existing method, enum variant, struct field, or parameter unused? Run `cargo check --tests` and delete every dead item.
3. Does any code I touched run per frame or per streamed token? If yes, verify its cost is $O(\text{viewport})$ or $O(1)$, never $O(\text{total records})$.
