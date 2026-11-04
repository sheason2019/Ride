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

## Work in a worktree

Do your work in your own `git worktree` — add one at a sibling directory, on
the commit you build on — and bring your commits to `main` yourself (with
`git update-ref` guarded by the old value when others may land commits too).
The shared checkout's index and stash are not yours to touch: no stashing, no
staging on another task's behalf, no resetting what you did not commit. Clean
the worktree up when you are done. Every commit must build: `cargo check
--tests` on the tree you are about to hand over.

## cargo check only

Use `cargo check` to verify compilation. Do not run `cargo build` and do not run
`cargo test` unless the user asks. Compilation is the signal you are allowed to
act on; the rest is scheduled by the user.

## One source of truth

The server checkout `/path/to/ride`, on `main`, is the only place a
commit lands: work in its worktrees and push from there. Other machines are
build farms only — they pull from origin and build what the server shipped;
they never edit or commit.
