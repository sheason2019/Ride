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
