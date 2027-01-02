---
name: ride-agent-review
description: Author execution-ready specs and run mandatory adversarial code reviews via an independent clean-context read-only Reviewer Subagent right before opening a GitHub PR into main (after user confirmation).
---

# Ride Agent Review & Handoff Protocol

This skill replaces manual line-by-line diff review with a clean-context, physically read-only **Reviewer Subagent** issuing a binary `APPROVE` / `REJECT` verdict on top of local `.githooks/pre-commit`, targeted tests, and `node scripts/version.mjs status`.

> **When to run**: Run Phase 2–4 **ONLY when the user explicitly confirms the worktree is ready for review / GitHub PR** (e.g. "提审", "发 PR", "准备合入", or explicit pre-authorization in the current instruction / `/goal`). Do **NOT** run full test suites, `.githooks/pre-commit`, or Reviewer Subagent loops after every intermediate iteration/fix during active debugging or multi-turn iteration.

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
- **Concept Ledger & Subtraction Targets**: end-state hop count, explicit `To Delete` vs `To Add` ledger (files / structs / enums / traits / conversion fns / routes / tests), exact helpers/types to reuse, and **Break-First Cutover** (edit the source-of-truth contract directly so the compiler exposes all callers instead of adding transitional shims). For pure simplification/purification tasks, **pre-code veto**: reject the plan before editing if `To Add >= To Delete` or if `To Add` introduces `Adapter`/`Bridge`/`Wrapper`/`Shim`/`Facade`/`Compat` layers without a physical-boundary justification.
- **Machine-Checkable Acceptance Gate**: exact commands (worktree `.githooks/pre-commit`, `node scripts/version.mjs status`, plus targeted Rust/UI tests or builds).

---

## Phase 2: Pre-PR Independent Adversarial Review (User-Triggered Only)

**Author self-review is banned.** An agent that just authored the diff suffers from confirmation bias and sunk-cost anchoring. Once the user confirms the branch is ready for review / PR (never automatically after intermediate iteration rounds):

1. **Final Local Verification & Gate**:
   - Worktree is isolated under `.worktrees/<task>` on a named task branch with a clean working tree and lowercase imperative commit messages.
   - Branch-local `.githooks/pre-commit` passes (plus touched-crate `cargo test` and UI build when UI files changed), and `node scripts/version.mjs status` is checked.
2. **Clean-Context Read-Only Reviewer Subagent**:
   - Spawn an independent subagent with **write tools disabled** (`EnableWriteTools: false`, `EnableSubagentTools: false`).
   - **Anti-Anchoring Input Rule**: Pass the Reviewer Subagent **ONLY**:
     - The original `<USER_REQUEST>` (and any user `ask_question` decisions verbatim);
     - The target worktree path and `origin/main..HEAD` commit hash(es);
     - The verification command results (pre-commit / test / build pass status) and raw `node scripts/version.mjs status` output.
   - **FORBIDDEN**: Passing the author's design rationale, "why this workaround is fine", or narrative summary.

---

## Phase 3: Eight-Dimension Ride Adversarial Rubric

The Reviewer Subagent MUST inspect `git diff origin/main..HEAD` and read the actual files on disk, treating the diff as guilty until proven innocent and verifying every dimension with `file:line` evidence:

- **D1. 真减法 vs 假重构 / Adapter 搬家 (True Subtraction)**
  Inspect `git diff --stat origin/main..HEAD` and the diff itself. Verify replaced legacy endpoints, UI routes, enum variants, parameters, WIT deps, and build-script entries are completely deleted—not displaced into new forwarding layers or parallel adapters. **Auto-Reject Triggers** (any hit = immediate `VERDICT: REJECT`):
  1. *Single-impl internal trait/facade*: new or kept internal `trait`/`Bridge` with only 1 production impl (extra impl exists only in tests/mocks), outside thin OS/physical-boundary seams.
  2. *Same-boundary mirror DTO*: parallel structs with near-1:1 fields plus `From`/`TryFrom`/converter glue inside the same crate or runtime boundary.
  3. *Pass-through forwarding shell*: new or kept `Adapter`/`Bridge`/`Wrapper`/`Shim` methods that merely forward arguments, rename fields, or wrap `.map_err()`.
  4. *Unrequested dual-track compat*: `#[serde(default)]` legacy fallbacks, `if legacy` branches, or legacy RPC ops forwarding to new ops without explicit user migration requirements.
  5. *Net-positive simplification*: on a pure simplification/purification task, call-chain hop depth increases or net production LOC / abstract entity count grows without adding requested functionality.
- **D2. 单一事实源与零双轨 / 零后门 (One Truth, One Channel, Zero Backdoors)**
  Session state lives solely in `Conversation` over Zenoh `request_stream`; view semantics live solely in `ride_std_peer::view::row`. Reject sidecar stores, legacy HTTP/WS dual tracks, generic multiplexed RPC channels, or kernel special-casing for extension modules.
- **D3. 单测约束真实代码（拒绝死代码靠单测续命 & 拒绝纸面单测）**
  For newly added or kept helpers/types/branches, verify a live non-test caller exists outside `#[cfg(test)]` / `__tests__`. Dry-run new tests line by line against the real callee signature and wire payload shape. Reject WASM full-stack E2E tests.
- **D4. 跨边界契约与 Central/Peer 路由逐字段对账 (Producer ↔ Consumer & Topology)**
  Open changed boundary pairs side by side (Rust `Serialize`/`json!()` ↔ Rust `Deserialize` / TS types / WIT / `module.json`). Check field names, casing, serde tag style, optional/conditional field stripping (`skip_serializing_if` / `visible_when`), node-local `bus::gather` (`Central` vs `Peer`), `RequestNode::Central` vs `RequestNode::Auto` for dual-mounted modules, and least-privilege `module.json` capabilities. Also flag any new `#[allow(...)]` / `@ts-ignore` or unapproved `.jscpd-baseline.json` additions.
- **D5. 零静默吞错 (Zero Silent Error-Swallowing)**
  Inspect any added production `unwrap_or_default`, `unwrap_or(`, `unwrap_or_else(`, `.ok()`, `let _ =`, `Err(_) => {}`, and empty `.catch()`. Config, protocol, and RPC inputs must use `TryFrom` or return `Err(...)` / structured validation issues—never silently degrade to defaults.
- **D6. 热路径复杂度 $O(1)$ / $O(\text{viewport})$**
  Inspect any modified hot-path files (`view/row.rs`, `row_render.rs`, `virtual_list`, `history.rs`, `stream.rs`, `ChatApp.tsx`, `runner.rs`) for `0..total` loops, full-history clones per token/frame, or self-triggering `AgentEvent` writeback storms.
- **D7. 视觉与交互一致性 (Cathedral Glass UI Parity — `docs/ui-guidelines.md`)**
  Mandatory whenever UI files (`.tsx`/`.css`/TUI views) are changed (`N/A` only when zero UI files changed). Verify against `docs/ui-guidelines.md` and `CentralExtensionsSection.tsx`: top-level groupings use `GlassSection` (`glass-pane-card` + `divide-glass-lead-line-subtle`) with integrated `GlassSectionHeader` (`variant="cobalt"` actions) and in-card `GlassSectionEmpty`; no naked canvas headers/`<hr>`, no `border-dashed`/`border-dotted` boxes (outside annotated dropzones), no dangling bottom `+` buttons, no `border-border`/`bg-foreground/[0.02]`, no nested `glass-pane-*` double blur, frameless `GlassOutlineNav` for in-page TOCs, calm collapsed rows, `font-mono` for technical identifiers/URLs/counts, and CJK-Latin spacing via `formatCjkSpacing`.
- **D8. 跨版本前向/后向兼容性与风险披露 (Forward & Backward Compatibility — `docs/compatibility.md`)**
  Mandatory whenever the diff touches WIT contracts (`*.wit`), `module.json` / AsyncAPI schemas, Control Plane RPC (`ModuleOp`, `ProbeReply`, `ModuleView`, Zenoh keys), GUI Web Bridge (`hostBridge.ts`, `ModuleFrame.tsx`, `@ride/sdk`), OCI / updater manifests, or persisted storage formats (`state.json`, `config.json`, `Conversation`) (`N/A` only when none of these boundaries are touched). Audit against `docs/compatibility.md`:
  1. **Backward compatibility** (newer Host/Central/Shell with older Modules/Peers/persisted data): are old payloads/configs/modules still handled cleanly or explicitly flagged?
  2. **Forward compatibility** (older Host/Central/Shell facing newer Modules/Peers/manifests): are new fields optional/ignorable, new subscriber enums marked `"x-open": true`, new RPC/Web Bridge calls gracefully degraded, and future storage formats fail-closed?
  3. **Honest declarative metadata**: do `module.json` `protocol` / optional `shells` ranges accurately reflect real compatibility requirements without relying on brittle runtime guesswork?
  4. **Explicit risk disclosure for user confirmation**: **FAIL** on silent, undeclared breaking changes (e.g., removing/renaming WIT/RPC/fields without bumping or updating declarations/graceful degradation). Even for intentional breaking changes or asymmetric upgrade constraints, the Reviewer MUST emit a concise **Compatibility Risk Disclosure** block (affected combinations + recommended user action) so the user explicitly confirms the trade-off before merging.

---

## Phase 4: Binary Verdict, Auto-Rework Loop & GitHub PR Handoff

### Reviewer Subagent Output Contract
1. **Line 1** MUST be exactly `VERDICT: APPROVE` or `VERDICT: REJECT` (never soft-approve with blockers).
2. **8-Row Evidence Matrix** (`D1`–`D8`): `PASS | FAIL | N/A`, citing exact `file:line` pairs actually read.
3. **Compatibility Risk Disclosure** (when `D8` is not `N/A`): explicitly list backward-compat impact, forward-compat impact, and any breaking/upgrade trade-offs requiring user confirmation.
4. **Blockers (if `REJECT`)**, batching all instances of the same root cause in one round:
   - **Location**: `producer.rs:L` ↔ `consumer.ts:L`
   - **Actual vs. Expected**: concrete JSON/data/behavior example
   - **Required Fix**: exact minimal fix
   - **Required Test**: targeted unit test proving the fix

### Auto-Rework Loop
- On `VERDICT: REJECT`: fix **every** blocker in one batch inside `.worktrees/<task>`, commit atomically with worktree-local `.githooks/pre-commit`, re-run affected tests, and `send_message` to the same Reviewer Subagent to re-verify.
- Maximum **3 rounds**. If still `REJECT` or if resolving a blocker requires a user design decision, stop and escalate to the user.

### 《Agent 评审裁决单》 & PR Delivery (On `APPROVE`)
Keep it under 28 lines with clickable `file://` links:
1. **分支 / Commit / 净代码量**：`<branch>` (`<sha>`) | `git diff --stat origin/main..HEAD` 摘要
2. **本地门禁与测试**：`.githooks/pre-commit` + 变更 crate 单测 + UI 构建（若涉及）通过情况
3. **独立 Reviewer 8 维裁决 (`VERDICT: APPROVE`)**：实测抽检的关键契约对账、视觉一致性（若含 UI）、`D8` 前向/后向兼容性风险披露（若触及边界，明确标出需用户确认项）、删减证据与（若有）自动返工轮次
4. **远端版本锚定 (`version.mjs status`)**：本地版本 vs 远端 Tag 及建议（保持现值 / 候选 bump）
5. **PR 交付状态（严禁本地合入 `main`）**：**禁止**在本地执行 `git merge`、`git update-ref refs/heads/main` 或 `git push origin main`。评审通过后将特性分支推送至 `origin/<task>` 并通过 `gh pr create --base main --head <task>` 创建 GitHub PR（PR 正文附裁决单与验证证据），汇报 PR 链接交由用户在 GitHub 上完成合入（推荐 Squash and merge）；未经用户明确指令严禁自行执行 `gh pr merge`。
6. **真机待验证入列 (`ride-qa-inbox`)**：记录创建的 `qa:pending` GitHub Issue 链接（`#<issue>`，详见 `.agents/skills/ride-qa-inbox/SKILL.md`）或标注 `QA Inbox: N/A (non-runtime)`。
