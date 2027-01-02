---
name: ride-qa-inbox
description: Enqueue per-PR manual real-device verification checklists as qa:pending GitHub Issues via gh, generate artifact-grouped batch QA runbooks, and batch-collect pass/regression outcomes.
---
# Ride Manual QA Inbox & Batch Triage (`ride-qa-inbox`)

Use this skill with the connected `github` plugin (`gh` CLI on `-R sheason2019/Ride`) to queue manual real-device verification checklists after PR creation, consolidate pending checks by build artifact and surface before a testing session, and batch-close passed items or route regressions back into worktrees.

## Precheck & Egress Fallback

1. Confirm authentication with `gh auth status` (never run `gh auth login`).
2. Always specify `-R sheason2019/Ride` and explicit flags (`--title`, `--body`, `--label`, `--limit`). Never pass `--web`.
3. If a GraphQL write command (`gh issue create`, `gh issue edit`, `gh issue close`, `gh issue comment`) returns `HTTP 403`, fall back immediately to the REST API:
   ```bash
   gh api -X POST repos/sheason2019/Ride/issues -f title="..." -f body="..." -f "labels[]=qa:pending"
   gh api -X POST repos/sheason2019/Ride/issues/<n>/comments -f body="..."
   gh api -X PATCH repos/sheason2019/Ride/issues/<n> -f state=closed -f state_reason=completed
   gh api -X DELETE repos/sheason2019/Ride/issues/<n>/labels/qa:pending
   gh api -X POST repos/sheason2019/Ride/issues/<n>/labels -f "labels[]=qa:regression"
   ```

## Scope Rule

- **Mandatory (`入列`)**: Every PR changing runtime, UI, TUI, CLI, Android, or WASM behavior.
- **Skip (`N/A`)**: Pure documentation, comments, CI workflows, skill-only, or test-only PRs. Record `QA Inbox: N/A (non-runtime)` in the PR body and `《Agent 评审裁决单》`.

## Labels

- `qa:pending` (`#FBCA04`): Pending manual real-device verification.
- `qa:regression` (`#D93F0B`): Failed manual verification during batch triage; remains open until fixed and re-verified.

Ensure labels exist when setting up a fresh repo (`gh label create ... --force`).

---

## Action 1: Enqueue (`入列`)

Run automatically in `AGENTS.md` Step 5 阶段 C right after `gh pr create` for any runtime-affecting PR:

1. Create **one** open GitHub Issue labeled `qa:pending`:
   - **Title**: `[QA] <concise summary> (PR #<pr_number>)`
   - **Body template**:
     ```markdown
     ## 变更溯源
     - **PR**: #<pr_number> (`<branch>` @ `<short_sha>`)
     - **基线版本**: `<version>` (`protocol <protocol>`)
     - **需刷新构件 (Artifacts)**:
       - Native: `<ride-tauri (Desktop) / ride-tauri (Android APK) / ride-cli (含 ride-ratatui TUI) / 无>`（`ride-kernel` 改动需重编受影响的宿主二进制）
       - OCI 模块: `<node scripts/package-ride-std.mjs --module ... / 无>`
     - **涉及验证端 (Surfaces)**: `<Desktop GUI / Android / TUI / CLI>`

     ## 真机待验证清单
     - [ ] <真实用户操作路径> → <预期表现>
     - [ ] <真实用户操作路径> → <预期表现>
     ```
2. Keep checklist items concise (2–6 concrete user-path checks, no unit-test duplication). Distinguish native shell rebuilds from hot-installable `.oci` module packages explicitly so batch testing only rebuilds what changed.
3. Return the created Issue URL alongside the PR URL and reference it in `《Agent 评审裁决单》` item 6 (or post a follow-up PR comment linking the Issue).

---

## Action 2: Batch Digest (`汇总验收单`)

Run when the user asks to summarize pending manual checks (e.g., "汇总验收单", "看看有哪些待验证", "准备真机验收"):

1. Fetch all open QA Issues:
   ```bash
   gh issue list -R sheason2019/Ride --state open --label "qa:pending" --limit 100 \
     --json number,title,body,url,createdAt
   gh issue list -R sheason2019/Ride --state open --label "qa:regression" --limit 100 \
     --json number,title,body,url,createdAt
   ```
2. Emit a single consolidated runbook:
   - **Section 1 — 合并构建与安装清单 (Deduplicated Artifacts)**: Merge all unique native rebuilds and `.oci` module builds across open `qa:pending` Issues into one copy-pasteable preparation checklist (so each binary / APK / `.oci` is built and installed only once).
   - **Section 2 — 按终端分组验收清单**: Group every `- [ ]` check under `Desktop GUI` → `Android` → `TUI / CLI`, prefixed with `[#<issue_number>]`.
   - **Section 3 — 既有回归项 (`qa:regression`)**: List separately at the top or bottom with linked fix PRs (if any) so known failures are never mixed with fresh pending checks.

---

## Action 3: Batch Collect (`批量回收`)

Run when the user reports batch pass/fail outcomes (e.g., "#25 #26 通过；#27 Android 侧滑一次退两层"):

1. **Passed Issues**:
   - Post a brief verification comment with date, verified surface(s), and version/commit if given.
   - Remove `qa:pending` and close as completed:
     ```bash
     gh issue edit <n> -R sheason2019/Ride --remove-label "qa:pending"
     gh issue close <n> -R sheason2019/Ride --reason completed
     ```
2. **Failed / Regression Issues**:
   - Swap `qa:pending` → `qa:regression`:
     ```bash
     gh issue edit <n> -R sheason2019/Ride --remove-label "qa:pending" --add-label "qa:regression"
     ```
   - Comment the exact reproduction steps, surface, and observed failure; keep the Issue **open**.
   - When asked to fix, branch a fresh `.worktrees/fix-<slug>` worktree off `origin/main` using a **non-closing** reference (`Refs #<n>` / `Related to #<n>`) — **never** use GitHub auto-closing keywords (`Fixes`, `Closes`, `Resolves`) on a QA Issue, or merging the fix PR will close the Issue before real-device re-verification. Once the fix PR opens, comment the fix PR link and swap `qa:regression` back to `qa:pending` for re-verification.
3. Summarize the batch result as a short table (`Issue | 结论 | 动作 | 后续链接`).
