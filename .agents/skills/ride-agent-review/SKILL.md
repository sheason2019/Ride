---
name: ride-agent-review
description: Author execution-ready specs and run mandatory two-layer adversarial code reviews (scripts/review-worktree.mjs preflight + clean-context read-only Reviewer Subagent) before reporting or merging any Ride worktree.
---

# Ride Agent Review & Handoff Protocol

This skill replaces manual line-by-line diff review with a deterministic two-layer gate:
1. **Mechanical preflight & telemetry** (`scripts/review-worktree.mjs`).
2. **Independent, clean-context, physically read-only Reviewer Subagent** issuing a binary `APPROVE` / `REJECT` verdict.

---

## Phase 1: Pre-Implementation Spec & Handoff Protocol

When delegating implementation or writing a plan, block the 5 recurring failure modes up front:
1. **Compile-means-done blindness**: Types compile, but wire JSON/serde tags/omission rules break consumers or persisted configs.
2. **Invented upstream contracts**: Guessing field nesting or casing instead of reading the real producer.
3. **Silent degradation & escape hatches**: Reaching for `.unwrap_or_default()` / `.ok()` on config/protocol boundaries, adding `#[allow(...)]`, or writing parallel mirror DTOs.
4. **Paper tests & confident summaries**: Tests that pass the wrong nesting or mock shape while claiming "verified".
5. **Fake refactors & side effects**: Wrapping legacy code in forwarding adapters, leaving empty-field pollution, or keeping dead code alive solely for old unit tests.

Every handoff plan MUST include four blocks:
- **Cross-Boundary Serialization Table**: boundary (disk config / `Conversation` / Zenoh RPC / WIT / UI JSON), exact wire shape (names, casing, serde tag, defaults, `skip_serializing_if`), and producer ↔ consumer file paths.
- **Explicit Negative Constraints**: no parallel mirror DTOs, no silent config/protocol fallback, no new `#[allow(...)]` / `@ts-ignore`, no edits to `.jscpd-baseline.json` or hook scripts unless explicitly requested.
- **Reuse & Subtraction Targets**: exact helpers/types to reuse and exact legacy functions/routes/UI/tests to delete in the same commit.
- **Machine-Checkable Acceptance Gate**: exact commands (`node scripts/review-worktree.mjs` plus any extra targeted checks).

---

## Phase 2: Mandatory Two-Layer Adversarial Review Architecture

**Author self-review is banned.** An agent that just authored the diff suffers from confirmation bias and sunk-cost anchoring. Before presenting any branch as ready (or auto-merging under explicit pre-authorization), both layers MUST pass:

1. **Layer 1 — Mechanical Preflight (`node scripts/review-worktree.mjs`)**:
   - Hard-blocks dirty trees, wrong worktree locations, `main` commits, uppercase commit subjects, new `#[allow(...)]` / `@ts-ignore`, unauthorized `.jscpd-baseline.json` fingerprint additions, syntax errors, version drift (incl. `pnpm-workspace.yaml` coverage), missing `node`/`pnpm`/`jscpd`/`node_modules`, `cargo fmt --check`, `scripts/check-architecture.mjs` (SSOT / UDF / DAG / WIT / token / i18n checks), all `scripts/*.test.mjs`, worktree-local `.githooks/pre-commit`, both `@ride/shell` and `ride-std/ui` builds, and touched-crate unit tests.
   - Outputs structured telemetry: Production vs. Test/Doc line delta, `[SIGNAL: REFACTOR_NET_GROWTH]`, exact `file:line` cross-boundary/routing hotspots, production error-swallowing hotspots, hot-path file alerts, and `version.mjs status` (tracking `crates/ride-kernel/src/foundation.rs` `PROTOCOL_VERSION`).
2. **Layer 2 — Clean-Context Read-Only Reviewer Subagent**:
   - Spawn an independent subagent with **write tools disabled** (`EnableWriteTools: false`, `EnableSubagentTools: false`).
   - **Anti-Anchoring Input Rule**: Pass the Reviewer Subagent **ONLY**:
     - The original `<USER_REQUEST>` (and any user `ask_question` decisions verbatim);
     - The target worktree path and `main..HEAD` commit hash(es);
     - The raw stdout of `node scripts/review-worktree.mjs`.
   - **FORBIDDEN**: Passing the author's design rationale, "why this workaround is fine", or narrative summary.

---

## Phase 3: Seven-Dimension Ride Adversarial Rubric

The Reviewer Subagent MUST treat the diff as guilty until proven innocent by reading the actual files on disk, verifying every dimension with `file:line` evidence:

- **D1. 真减法 vs 假重构 / Adapter 搬家 (True Subtraction)**
  Inspect `Production: +X / -Y (net)` and `[SIGNAL: REFACTOR_NET_GROWTH]`. Verify replaced legacy endpoints, UI routes, enum variants, parameters, WIT deps, and build-script entries are completely deleted—not wrapped in forwarding layers or parallel adapters.
- **D2. 单一事实源与零双轨 / 零后门 (One Truth, One Channel, Zero Backdoors)**
  Session state lives solely in `Conversation` over Zenoh `request_stream`; view semantics live solely in `ride_std_client::view::row`. Reject sidecar stores, legacy HTTP/WS dual tracks, generic multiplexed RPC channels, or kernel special-casing for extension modules.
- **D3. 单测约束真实代码（拒绝死代码靠单测续命 & 拒绝纸面单测）**
  For newly added or kept helpers/types/branches, verify a live non-test caller exists outside `#[cfg(test)]` / `__tests__`. Dry-run new tests line by line against the real callee signature and wire payload shape. Reject WASM full-stack E2E tests.
- **D4. 跨边界契约与 Center/Peer 路由逐字段对账 (Producer ↔ Consumer & Topology)**
  Open every flagged boundary pair side by side (Rust `Serialize`/`json!()` ↔ Rust `Deserialize` / TS types / WIT). Check field names, casing, serde tag style, optional/conditional field stripping (`skip_serializing_if` / `visible_when`), node-local `bus::gather` (`Center` vs `Peer`), `RequestNode::Center` vs `RequestNode::Auto` for dual-mounted modules, and least-privilege `module.json` capabilities.
- **D5. 零静默吞错 (Zero Silent Error-Swallowing)**
  Inspect every production `unwrap_or_default`, `unwrap_or(`, `unwrap_or_else(`, `.ok()`, `let _ =`, `Err(_) => {}`, and empty `.catch()` hotspot. Config, protocol, and RPC inputs must use `TryFrom` or return `Err(...)` / structured validation issues—never silently degrade to defaults.
- **D6. 热路径复杂度 $O(1)$ / $O(\text{viewport})$**
  Inspect any modified hot-path files (`view/row.rs`, `row_render.rs`, `virtual_list`, `history.rs`, `stream.rs`, `ChatApp.tsx`, `runner.rs`) for `0..total` loops, full-history clones per token/frame, or self-triggering `AgentEvent` writeback storms.
- **D7. 视觉与交互一致性 (Cathedral Glass UI Parity — `docs/ui-guidelines.md`)**
  Mandatory whenever `[SIGNAL: UI_SURFACE_CHANGED]` appears (`N/A` only when zero `.tsx`/`.css`/UI files changed). Verify against `docs/ui-guidelines.md` and `DaemonExtensionsSection.tsx`: top-level groupings use `GlassSection` (`glass-pane-card` + `divide-glass-lead-line-subtle`) with integrated `GlassSectionHeader` (`variant="cobalt"` actions) and in-card `GlassSectionEmpty`; no naked canvas headers/`<hr>`, no `border-dashed`/`border-dotted` boxes (outside annotated dropzones), no dangling bottom `+` buttons, no `border-border`/`bg-foreground/[0.02]`, no nested `glass-pane-*` double blur, frameless `GlassOutlineNav` for in-page TOCs, calm collapsed rows, `font-mono` for technical identifiers/URLs/counts, and CJK-Latin spacing via `formatCjkSpacing`.

---

## Phase 4: Binary Verdict, Auto-Rework Loop & User Verdict Card

### Reviewer Subagent Output Contract
1. **Line 1** MUST be exactly `VERDICT: APPROVE` or `VERDICT: REJECT` (never soft-approve with blockers).
2. **7-Row Evidence Matrix** (`D1`–`D7`): `PASS | FAIL | N/A`, citing exact `file:line` pairs actually read.
3. **Blockers (if `REJECT`)**, batching all instances of the same root cause in one round:
   - **Location**: `producer.rs:L` ↔ `consumer.ts:L`
   - **Actual vs. Expected**: concrete JSON/data/behavior example
   - **Required Fix**: exact minimal fix
   - **Required Test**: targeted unit test proving the fix

### Auto-Rework Loop
- On `VERDICT: REJECT`: fix **every** blocker in one batch inside `.worktrees/<task>`, commit atomically, re-run `node scripts/review-worktree.mjs`, and `send_message` to the same Reviewer Subagent to re-verify.
- Maximum **3 rounds**. If still `REJECT` or if resolving a blocker requires a user design decision, stop and escalate to the user.

### 《Agent 评审裁决单》 (Presented to User on `APPROVE`)
Keep it under 25 lines with clickable `file://` links:
1. **分支 / Commit / 净代码量**：`<branch>` (`<sha>`) | 生产代码 `+X / -Y (net)` | 测试与文档 `+A / -B`
2. **机械门禁 (`review-worktree.mjs`)**：7 道 pre-commit + 变更 crate 单测 + UI 构建通过情况
3. **独立 Reviewer 7 维裁决 (`VERDICT: APPROVE`)**：实测抽检的关键契约对账、视觉一致性（若含 UI）、删减证据与（若有）自动返工轮次
4. **远端版本锚定 (`version.mjs status`)**：本地版本 vs 远端 Tag 及建议（保持现值 / 候选 bump）
5. **合入状态**：默认停下等待用户一句“合入”；仅当用户本轮明确授权“审过直接合”且无 `"protocol"` 变更与版本分歧时直接合入并汇报结果。
