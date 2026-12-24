# Channel Unifies Onion — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the typed-onion module-call mechanism with the channel (KOA onion) model as the single substrate for all module-to-module communication, while keeping ride-std's typed Rust API for TUI/GUI unchanged.

**Architecture:** Every slice becomes a channel; ctx is a JSON byte-bag carried by `get_value/set_value`. Host replaces `call_slice` with a thin `slice_call` (= `bus.deliver` + JSON codec). Guest funnels all `handle(channel, ctx)` into one dispatcher that calls existing `core_*` functions. Typed onion machinery is deleted entirely. This is a one-shot architectural switch: intermediate states are not guaranteed to compile; verify after all tasks land.

**Tech Stack:** Rust, Wasmtime component model, wit-bindgen, WASI 0.3, cargo; WIT files in `crates/ride-std/wit/` and `crates/ride-kernel/wit/`.

**Spec:** `docs/superpowers/specs/2026-11-18-channel-unifies-onion-design.md`

**CRITICAL execution notes:**
- This is a **big-bang switch**, not incremental. Do NOT expect compilation between tasks 1–6. Compile+test only at task 7.
- Frozen files (`.githooks/pre-commit`): `wasm.rs` production ceiling 3008 (now 2962), `client.rs` ceiling 1536 (now 1514), `host.rs` ceiling 1669 (now 1624). Deleting onion machinery frees plenty of room; the final state must be under all ceilings. NEVER edit the frozen numbers or `docs/lint-gate.md`.
- Every cargo command needs `RIDE_STD_WASM=<this worktree>/target/wasm32-wasip2/release/ride_std.wasm`. After any WIT or ride-std source change, rebuild wasm first (`cargo build --release -p ride-std --target wasm32-wasip2`) and confirm mtime newer than all `crates/ride-std/**`.
- Commit with `git -c core.hooksPath=$PWD/.githooks commit`, lower-case imperative message, `#[allow]` needs reason.

---

## File Structure

**WIT (delete slice interfaces, keep network + module guest/host):**
- Modify: `crates/ride-std/wit/std.wit` — `std-guest` / `std-host` worlds: remove all 12 slice imports/exports; keep `ride-network-*`, `ride-module-*`, host capabilities.
- Modify: `crates/ride-std/wit/context.wit` — keep the `*Context` records (used as JSON shapes) OR move to a plain data module; decide in Task 1.
- Mirror: `crates/ride-kernel/wit/kernel.wit` and the 3 test fixtures' `kernel.wit` — keep in sync where they carry `sys-env` etc. (the slice interfaces are in `std.wit`, not `kernel.wit`).

**Host (ride-kernel):**
- Delete: typed onion machinery in `wasm.rs` (`call_onion`, `continue_onion`, `onion_steps`, `OnionStep`, `ActiveOnionChain`, `OnionSchema`, `OnionFunction`, `OnionInterface`, `OnionInvocation`, `BusModule::invoke_onion`, `BusModule::onion_schema`, `call_slice`, Val↔JSON helpers used only by onion).
- Modify: `std_bindings.rs` — remove `bindgen!(world std-host)` slice bindings and `direct_slice!` macros; add `slice_call` on `Bus` (in `wasm.rs`).
- Modify: `client.rs` — replace `block_slice`/`client_slice!`/`call_slice` calls with `slice_call(channel, json)`.
- Keep: `emit`/`deliver`/`network_steps`/`run_network`/ctx get/set/next, `SocketTransport`, `ConnectionHub`.

**Guest (ride-std):**
- Modify: `lib.rs` — `StdComponent` keeps only `ride-network-guest::handle` + `ride-module-guest` lifecycle; delete 12 slice export impls.
- Add: `src/channel_dispatch.rs` (or similar) — one `handle(channel, ctx)` that decodes `request` JSON, calls the matching `core_*`, writes `response` JSON back.
- Modify: `client/mod.rs` — keep `core_*` functions unchanged; remove the slice export impls.
- Modify: `onion.rs` — `imported_slice!` macro and internal callers now go through the guest channel dispatcher with ctx get/set.
- Add: session-stream subscription handling (channel-based push).

**Tests:**
- Migrate onion tests in `wasm.rs` `#[cfg(test)]` to channel tests.
- Add slice-channel end-to-end tests and session-stream subscription test.

---

## Task 1: Decide and fix the Context type story

**Files:** `crates/ride-std/wit/context.wit`, `crates/ride-std/wit/std.wit`

The 12 `*Context` records are currently WIT types used both as Rust types (via bindgen) and as the JSON-on-wire shape. After removing slice interfaces, they are no longer WIT-bound to any function. Decide:

- [ ] **Step 1: Keep the records in `context.wit` as pure data definitions** (still imported by `std-guest` so `wit_bindgen` generates the Rust structs). This avoids rewriting every `core_*` signature. The records remain WIT types but are no longer function parameters — they become shared data schemas. Document this in `context.wit`.
  - Rationale: `context.wit` records are already `Serialize + Deserialize` (generated with `additional_derives`), so JSON codec works with no code change to `core_*`.
- [ ] **Step 2: In `std.wit`, delete all slice `interface` blocks** (session, slash, chat, agents, settings, session-stream, workspace-open, prompt-ingest, turn-prepare, provider-request, tool-catalog, tool-execute) and their `import`/`export` lines in `std-guest` / `std-host`.
  - Keep: `import ride:kernel/*`, `import wasi:*`, `import view/context`, and `export ride:kernel/ride-network-guest`, `export ride:kernel/ride-module-guest`.
  - `std-host` world: after removing slice exports, it may become empty except kernel type imports. If `std_bindings.rs` bindgen is removed entirely (Task 4), `std-host` can be deleted; note this decision.
- [ ] **Step 3: Regenerate wasm** and confirm `cargo build --release -p ride-std --target wasm32-wasip2` succeeds with the slimmed world (guest exports only network + module guest). Expect many compile errors in guest until Tasks 3/5 land — that's OK, but the WIT itself must parse.

Do NOT commit yet — WIT alone won't compile the workspace.

---

## Task 2: Add `slice_call` on the host Bus

**Files:** `crates/ride-kernel/src/wasm.rs`

- [ ] **Step 1: Add `slice_call` method next to `deliver`:**

```rust
/// Call a guest slice by channel: serialize the request into the frame,
/// deliver it, and decode the listener's `response` write-back.
pub async fn slice_call<Req, Resp>(&self, channel: &str, req: &Req) -> Result<Resp, BusError>
where
    Req: serde::Serialize,
    Resp: serde::de::DeserializeOwned,
{
    let frame = serde_json::to_vec(req).map_err(|e| BusError::internal(e.to_string()))?;
    let kv = self.deliver(channel, "peer", String::from_utf8(frame)
        .map_err(|e| BusError::internal(e.to_string()))?).await
        .map_err(BusError::internal)?;
    let raw = kv.get("response").ok_or_else(|| BusError::internal(
        format!("channel `{channel}` wrote no response")))?;
    serde_json::from_slice(raw).map_err(|e| BusError::internal(e.to_string()))
}
```

Note: `deliver` currently takes `String` frame; if binary is needed, add a `deliver_bytes` variant instead of changing `deliver`'s signature (it has many callers). The JSON here is UTF-8, so `String` is fine.

- [ ] **Step 2: Unit-test `slice_call`** with a native test module that listens on a channel and writes `response`:

```rust
#[tokio::test]
async fn slice_call_returns_the_listeners_response() {
    // reuse the native test module pattern from wasm.rs tests (QuietModule/ProofObserver)
    // a listener on "echo-slice" that reads request frame, writes response = reversed bytes
    // assert bus.slice_call::<_, String>("echo-slice", &"abc".to_string()).await == "cba"
}
```

Write the full test using the existing native-module test harness in `wasm.rs #[cfg(test)]` (see `module_lifecycle.rs` for the `instance()`/`bus.deliver` pattern — adapt it). The listener must be an `Arc<dyn BusModule>` implementing `invoke_listener` that does `bus.chain_value(chain, FRAME)` and `bus.network.set(chain, "response", ...)` (or the public `set_value` equivalent).

- [ ] **Step 3: Do not compile yet** — the test references `slice_call` only; it can be compiled in isolation later with the whole workspace.

---

## Task 3: Add the guest channel dispatcher

**Files:** create `crates/ride-std/src/channel_dispatch.rs`; modify `crates/ride-std/src/lib.rs`, `crates/ride-std/src/client/mod.rs`, `crates/ride-std/src/onion.rs`

- [ ] **Step 1: Create the dispatcher** with one function handling all slices. Full code:

```rust
//! One network `handle(channel, ctx)` fans out to the slice `core_*` functions.
//! The request/response JSON shapes are the WIT `*Context` records, kept as
//! pure data types in `context.wit`.

use crate::ride::kernel::ride_network_host::Context;

/// Called from the single `ride-network-guest::handle` export.
/// `handle` and every `core_*` are async, so we `await` directly — never
/// `block_on` (nesting an executor inside an async context is the coop-budget
/// freeze we fixed in the TUI).
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    let request = ctx.get_value("request").unwrap_or_default();
    let response = match channel {
        "session" => call(request, crate::client::core_session).await,
        "slash"   => call(request, crate::client::core_slash).await,
        "chat"    => call(request, crate::client::core_chat).await,
        "agents"  => call(request, crate::client::core_agents).await,
        "settings"=> call(request, crate::client::core_settings).await,
        "workspace-open"   => call(request, crate::onion::core_workspace_open).await,
        "prompt-ingest"    => call(request, crate::onion::core_prompt_ingest).await,
        "turn-prepare"     => call(request, crate::onion::core_turn_prepare).await,
        "provider-request" => call(request, crate::onion::core_provider_request).await,
        "tool-catalog"     => call(request, crate::onion::core_tool_catalog).await,
        "tool-execute"     => call(request, crate::onion::core_tool_execute).await,
        other => return Err(format!("no slice channel `{other}`")),
    }?;
    ctx.set_value("response", response.as_slice());
    Ok(())
}

/// Deserialize one request, await its core function, serialize the reply.
/// `C: Serialize + DeserializeOwned` is true for every WIT `*Context` record
/// (generated with `additional_derives: [Serialize, Deserialize]`).
async fn call<C, F, Fut>(request: Vec<u8>, core: F) -> Result<Vec<u8>, String>
where
    C: serde::de::DeserializeOwned + serde::Serialize,
    F: FnOnce(C) -> Fut,
    Fut: std::future::Future<Output = Result<C, crate::BusError>>,
{
    let input: C = serde_json::from_slice(&request).map_err(|e| e.to_string())?;
    let out = core(input).await.map_err(|e| e.reason())?;
    serde_json::to_vec(&out).map_err(|e| e.to_string())
}
```

`call` is a plain async generic over the core function — no boxed future, no `block_on`. Each match arm awaits it directly.

- [ ] **Step 2: Wire `dispatch` into the single network handle** in `lib.rs`:

```rust
impl exports::ride::kernel::ride_network_guest::Guest for StdComponent {
    async fn handle(channel: String, ctx: &crate::ride::kernel::ride_network_host::Context) -> Result<(), String> {
        // Existing network channels (models/agents/rpc/peer/...) still need their route:
        if channel_dispatch::is_slice(&channel) {
            return channel_dispatch::dispatch(&channel, ctx).await;
        }
        network::handle(&channel, ctx).await;
        Ok(())
    }
}
```

Add `is_slice(&str) -> bool` to `channel_dispatch.rs` (true for the 11 slice channel names). The existing network channels (`egress`, `rpc`, `models`, `agents`, `agent-events`, `link-gone`, `link-error`, `dispatch`, and the new `peer`) are NOT slices and keep going to `network::handle`.

- [ ] **Step 3: Delete the 12 slice export impls** from `client/mod.rs` (the `impl exports::ride::std::session::Guest`, `slash::Guest`, etc.) and `onion.rs`'s typed export impls. Keep the `core_*` free functions.

- [ ] **Step 4: Rewrite `imported_slice!` in `onion.rs`** so guest-internal callers (`provider_request(ctx)` etc.) go through the dispatcher: serialize `ctx`, build a `Context`, call `dispatch("<slice>", &ctx)`, read `response`, deserialize. This is guest-local (same wasm); no WIT import needed. Keep the same public function signatures so callers in `ai/mod.rs`, `conversation/*` don't change.

---

## Task 4: Switch host callers to `slice_call`

**Files:** `crates/ride-kernel/src/client.rs`, `crates/ride-kernel/src/std_bindings.rs`

- [ ] **Step 1: Replace each `client_slice!` call site** (5 in `client.rs`: ~1013, 1237, 1281, 1349, 1403) and each `call_slice`/`block_slice` with `slice_call`:
  - Example: `block_on_here(bus.call_slice("ride:std/slash", &ctx))` → `block_on_here(bus.slice_call("slash", &ctx))`.
  - Map interface name → channel: `ride:std/slash@0.1.0` → `"slash"` (strip prefix/version).
- [ ] **Step 2: Delete `block_slice`, `client_slice!` macro, and the `direct_slice!` macro + `call_*` functions in `std_bindings.rs`** (session/call_slash/call_chat/call_agents/call_settings/workspace_open). Keep `client_watch`/`client_watch_row` for now — they handle session-stream and will be converted in Task 6.
- [ ] **Step 3: Delete `std_bindings.rs` bindgen block** if `std-host` world is gone (Task 1); otherwise keep only what session-stream needs.

---

## Task 5: Delete typed onion machinery

**Files:** `crates/ride-kernel/src/wasm.rs`, `crates/ride-kernel/src/lib.rs`

- [ ] **Step 1: Delete all typed-onion definitions and methods**: `OnionInterface` (`:624`), `OnionFunction` (`:613`), `OnionSchema` + impl (`:610-652`), `OnionInvocation` (`:647`), `OnionStep`, `ActiveOnionChain`, `call_onion` (`:1789`), `continue_onion` (`:1827`), `onion_steps` (`:1710`), `unhandled_onion`, `BusModule::invoke_onion` + `onion_schema` trait methods (`:677`), all `invoke_onion` impls (WasmModule), and `HostState.onion_hops`/`group_tracker` IF unused after ctx.next migration.
  - **IMPORTANT**: ctx.next (`HostContextWithStore::next`, `:2329`) uses `onion_hops` + `group_tracker` to resume network listener chains. If typed onion and network ctx.next share these fields, you must KEEP them for network and only remove the typed-onion writers. Trace every `onion_hops` access (`wasm.rs:1972,1989,2013,2036,2259,2341,2767,2779,2784`) before deleting.
- [ ] **Step 2: Remove onion-related exports from `lib.rs`**: `OnionInvocation`, `OnionSchema`, `Orchestrator` stays, `Val` stays (used elsewhere). Update the `pub use wasm::{...}` list.
- [ ] **Step 3: Delete onion unit tests** in `wasm.rs #[cfg(test)]` (the `TEST_IFACE`/`compute` tests ~2995-3241) and replace with the `slice_call` test from Task 2.
- [ ] **Step 4: Confirm `wasm.rs` production lines ≤ 3008**, `client.rs` ≤ 1536, `host.rs` ≤ 1669. Deleting onion should make this easy; if not, there's leftover dead code — find and delete it.

---

## Task 6: Convert session-stream to channel subscription

**Files:** `crates/ride-std/src/client/mod.rs`, `crates/ride-std/src/client/replica.rs`, `crates/ride-kernel/src/client.rs`, `crates/ride-kernel/src/std_bindings.rs`

- [ ] **Step 1: Design the subscription channel protocol** (per spec S2):
  - `emit("session-stream/subscribe", ctx)` with `ctx["agent-id"]`, `ctx["query"]` → listener returns a subscription id in `ctx["id"]`.
  - Daemon pushes events on `emit("session-stream/<id>", ctx)` with `ctx["event"]` = serialized `watch-event`.
  - `emit("session-stream/unsubscribe", ctx)` with `ctx["id"]` ends it.
- [ ] **Step 2: Guest side** — implement subscription registry (id → reader channel), wire `watch()`/`watch_row()` to subscribe and return a Rust stream that reads from the reader. Replace the WIT `stream` return types in `client/mod.rs` with channel-backed streams.
- [ ] **Step 3: Host side** — `client_watch`/`client_watch_row` in `std_bindings.rs` currently call the typed stream export. Replace with `slice_call("session-stream/subscribe", ...)` + a stream that reads pushed events. Update `client.rs` callers.
- [ ] **Step 4: Test** — subscribe → daemon pushes events → reader sees them → unsubscribe stops. Multi-subscriber isolation test.

---

## Task 7: Build, test, and verify (FIRST full compile)

This is the first point where the whole workspace is expected to compile. Everything before this may be broken.

- [ ] **Step 1: Rebuild wasm** (WIT changed in Task 1):
```bash
cd /path/to/ride/.worktrees/peer-network
export RIDE_STD_WASM=$PWD/target/wasm32-wasip2/release/ride_std.wasm
touch crates/ride-std/src/lib.rs
cargo build --release -p ride-std --target wasm32-wasip2
find crates/ride-std \( -name '*.rs' -o -name '*.wit' \) -newer target/wasm32-wasip2/release/ride_std.wasm -print  # must be empty
```
Expected: wasm builds; no slice exports in it.

- [ ] **Step 2: cargo check --tests** — fix compile errors across host/guest/tests until 0 error 0 warning. This is where the big-bang state resolves. Expect errors from: removed WIT types, removed trait methods, stale test fixtures.

- [ ] **Step 3: Run full test suite:**
```bash
cargo test -p ride-kernel --lib
cargo test -p ride-kernel --tests
cargo test -p ride-ratatui --lib
cargo test -p ride-cli --bins
```
All must pass. Migrate/fix any onion-specific tests (Task 5) and slice tests (Task 3).

- [ ] **Step 4: Gate** — `sh .githooks/pre-commit`, expect EXIT=0. Verify frozen file line counts. Confirm `docs/lint-gate.md` and `.githooks/pre-commit` untouched.

- [ ] **Step 5: End-to-end smoke** — start daemon, run an agent turn (provider-request + tool-execute channels), confirm TUI/GUI still work through the unchanged Rust API.

- [ ] **Step 6: Commit the aggregate** only if the per-task commits weren't already made. (Given the big-bang nature, prefer ONE commit for Tasks 1–6 together, since intermediate states don't compile. If per-task commits were made on a broken tree, that's acceptable only if the branch head compiles — verify before finishing.)

---

## Self-Review Notes

- **Spec coverage:** all 8 spec sections covered — T1 (WIT simplification/3.1/3.3), T2+T3 (3.2 channel_call→deliver/emit, guest dispatch), T4 (3.5 upper API), T5 (3.6 host prune), T6 (3.7 session-stream S2), T7 (4 tests), section 6 scope respected (auth/module/view untouched; models/agents/agent-events/rpc untouched).
- **Big-bang adjustment:** the spec's "delete onion entirely, no dual-track" is incompatible with per-step compilation; plan uses one-shot switch with final verification (Task 7), per user's explicit decision.
- **Open risk:** the `round_trip` generic in Task 3 may need to become explicit match arms; documented inline.
- **Invariant to re-check before coding:** `ctx.next` and `onion_hops` are SHARED between typed onion and network listener chaining — Task 5 Step 1 flags this explicitly. Deleting them wholesale would break `emit`'s onion behavior (the very thing this plan relies on).
