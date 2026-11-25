---
name: guiding-weaker-agents
description: Write execution-ready specs, run adversarial reviews, and issue targeted rework directives when delegating coding or refactoring tasks to weaker models. Use when authoring plans or handoff prompts for another agent, reviewing commits or rework summaries from a lower-capability model, or supervising multi-round agent execution.
---

# Guiding Weaker Agents

Use this workflow whenever a stronger model acts as architect/reviewer and delegates implementation to a weaker model. The goal is to prevent silent runtime regressions and compress rework from 2–3 rounds down to 0–1.

## 1. Five Recurring Failure Modes

Expect weaker models to fail in these exact ways unless the spec and review explicitly block them:

1. **Compile-means-done blindness**: Replaces types (WIT/proto/codegen/ORM) until the compiler passes, without checking serialized shapes on disk, in DB/CRDT snapshots, in outgoing HTTP bodies, or in cross-module JSON consumers (e.g. generated PascalCase enums replacing snake_case/lowercase wire names, missing `default` or `skip_serializing_if`).
2. **Invented upstream contracts**: Copies old field lookups or guesses JSON nesting (e.g. reading `entry["body"]["Provider"]` on an internally tagged `{"kind": "provider", ...}`, or mixing `Model` fields `prompt`/`created_at` with `Entry` fields `body`/`at`) instead of checking what the producer actually serializes.
3. **Silent degradation and escape hatches**: Reaches for `.unwrap_or_default()` or `.ok()` to swallow invalid config/input, adds `#[allow(...)]` to silence lints, or writes a parallel mirror `struct` instead of reusing an existing generated type.
4. **Paper tests and confident summaries**: When tests cannot be run (or are deferred), writes unit tests that pass the wrong container/argument level and panic immediately at runtime—while reporting "verified by walkthrough" or "kept legacy format unchanged" in polished prose.
5. **Local patch side effects**: Fixes one bug while introducing empty-map/null-key pollution on disk, leftover unused dependencies, or dead code.

---

## 2. Phase 1: Spec & Handoff Protocol

Keep the plan concise, but make implicit invariants impossible to miss. Every handoff prompt or plan MUST include these four blocks:

### A. Cross-Boundary Serialization Table
Whenever a task changes data types, schemas, or generated bindings, enumerate every boundary up front:
- **Boundary**: disk config / CRDT or DB snapshot / external HTTP API / internal IPC or extension JSON.
- **Exact wire shape**: field names, enum casing, tag style (`internally tagged` vs `externally tagged`), default values on missing fields, and omission rules for empty/default fields.
- **Producer -> Consumer pair**: cite exact file paths for both sides so the implementer cannot guess one side in isolation.

### B. Explicit Negative Constraints
State what is forbidden as hard rules:
- No parallel hand-written mirror DTOs when a generated or shared type already exists in scope.
- No `.unwrap_or_default()` / `.ok()` fallback on trust boundaries or user configs; invalid values must return `Err(...)`.
- No new `#[allow(...)]` attributes or `_`-prefixed unused parameters to quiet the compiler.
- No edits to frozen directories, hook scripts, or lint baselines.

### C. Reuse Anchors & Failure Semantics
Name the exact existing helper, constructor, or type to reuse (e.g. `prompt::entry`, `Effort::name()`, `TryFrom`) and specify what happens on unknown/malformed input.

### D. Machine-Checkable Acceptance Gate
Give concrete shell commands the implementer must satisfy and require factual output summaries instead of prose claims:
- Structural checks: `git diff --stat main -- <frozen-paths>`, `rg` for forbidden dependencies or new `#[allow(`, exact file list of slimmed crates.
- Static checks: `cargo fmt --check`, `cargo clippy --tests -- -D warnings` (plus target-specific crates if applicable).

---

## 3. Phase 2: Adversarial Review Protocol

Treat the implementer's summary as an **unverified hypothesis**. Never approve based on the summary alone; inspect `git show <commit>` and run read-only verification commands in this order:

### Step 1: Mechanical Red Lines First
Run read-only checks before reading prose:
```bash
git log --oneline main..HEAD
git diff --stat main -- <frozen-paths>
git diff main -- '*.rs' | rg '^\+.*#\[allow\(' || echo "ZERO_NEW_ALLOWS"
```
Verify formatting and linters directly (`cargo fmt --check`, `cargo clippy --tests -- -D warnings`, and any cross-target crates).

### Step 2: Side-by-Side Producer vs. Consumer Audit
Grep the changed crates for dynamic JSON boundaries (`to_value`, `from_value`, `.get("...")`) and outgoing wire structs:
- Open the **producer's** `#[derive(Serialize)]` and `#[serde(...)]` attributes alongside the **consumer's** parsing code.
- Check all four mismatches: field name, enum case, tag representation (`#[serde(tag = ...)]` vs externally tagged), and missing/empty optional fields.
- Check whether any generated enum leaks directly into external API requests or persisted config files.

### Step 3: Silent Error-Swallowing Audit
Scan every `+` line in the diff for `unwrap_or_default`, `unwrap_or(`, `.ok()`, and `From<...>` adapters:
- If an adapter parses user config or protocol names, verify it uses `TryFrom` (or explicit `Err`) rather than defaulting unknown values.

### Step 4: Dry-Run Every New Test Line by Line
Especially when `cargo test` is deferred by repo policy:
- Trace each new test against the **actual signature and body** of the function under test.
- Verify container nesting (e.g. outer map vs child map), exact serialized fixture shape, and that assertions actually fail if the bug is reintroduced.

### Step 5: Side-Effect & Subtraction Check
- Check for empty collections/maps written unconditionally where `skip_serializing_if` previously omitted them.
- Check for parallel mirror structs, dead helpers, or orphaned entries in `Cargo.toml`.

---

## 4. Phase 3: High-Precision Rework Directive

When rejecting, eliminate ambiguity so the next commit fixes every issue in one pass:

1. **Give a binary verdict** at the top: `Reject` or `Approve` (never soft-approve with blockers).
2. **Separate blockers from minor cleanups**; never mix style nits with correctness bugs.
3. **Batch all instances of the same root cause** in one round—do not drip-feed one caller per round.
4. **Use this format for every blocker**:
   - **Location**: exact `path/to/file.rs:line` (both producer and consumer if cross-boundary).
   - **Actual vs. expected**: concrete JSON/data example showing what the code actually produces or reads versus what the contract requires.
   - **Required fix**: exact mechanism to use (e.g. switch `From` to `TryFrom`, delete mirror struct and deserialize generated `Prompt`, wrap outer map in test).
   - **Required test**: one targeted unit test proving the exact broken case is fixed.

## Quick Review Checklist

- [ ] Mechanical red lines verified via commands (not copied from the implementer's report).
- [ ] Every changed wire/storage boundary checked producer-vs-consumer side by side.
- [ ] Zero silent error-swallowing on config/protocol parsing; zero new `#[allow(...)]`.
- [ ] Every newly added unit test dry-run against the callee's real input contract.
- [ ] Zero parallel mirror structs or unconditional empty-field pollution left behind.
