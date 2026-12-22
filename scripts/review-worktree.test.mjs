import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import {
  BOUNDARY_RE,
  ERROR_SWALLOW_RE,
  HOT_PATH_RE,
  UI_SURFACE_RE,
  compareJscpdBaselineJson,
  isDocOrMeta,
  parseUnifiedDiff,
  parseVersionStatusJson,
  scanAddedLineSuppression,
  scanAddedUiAntiPattern,
} from "./review-worktree.mjs";

test("HOT_PATH_RE matches all seven hot-path files including virtual_list.rs", () => {
  const hot = [
    "crates/ride-std/ride-std-client/src/view/row.rs",
    "crates/ride-std/ride-std-chat/src/row_render.rs",
    "crates/ride-std/ride-std-chat/src/virtual_list.rs",
    "crates/ride-std/ride-std-chat/src/history.rs",
    "crates/ride-std/ride-std-client/src/sync/stream.rs",
    "crates/ride-std/ui/src/chat/ChatApp.tsx",
    "crates/ride-std/ride-std-agent/src/runner.rs",
  ];
  for (const p of hot) assert.equal(HOT_PATH_RE.test(p), true, p);
  assert.equal(HOT_PATH_RE.test("crates/ride-std/ride-std-chat/src/config_modal.rs"), false);
});

test("BOUNDARY_RE covers serde json!, from_str, bus::gather, request_from, request_stream", () => {
  for (const sample of [
    'serde_json::json!({ "ok": true })',
    "serde_json::from_str::<Foo>(s)",
    "serde_json::to_string(&v)",
    "bus::gather(topic, payload)",
    "request_from(node, ch, body)",
    "request_stream(ch, body)",
    "RequestNode::Center",
    'sdk.rpc.call({ target: "self" })',
  ]) {
    assert.equal(BOUNDARY_RE.test(sample), true, sample);
  }
});

test("parseUnifiedDiff tracks hunk counters so embedded diff headers do not corrupt paths", () => {
  const diff = [
    "diff --git a/notes.md b/notes.md",
    "index 1111111..2222222 100644",
    "--- a/notes.md",
    "+++ b/notes.md",
    "@@ -1 +1,4 @@",
    "-old",
    "+++ b/fake/path.rs",
    "+--- a/fake/path.rs",
    "+@@ -9 +9 @@",
    "+diff --git a/x b/y",
  ].join("\n");

  const files = parseUnifiedDiff(diff);
  assert.equal(files.length, 1);
  assert.equal(files[0].newPath, "notes.md");
  assert.equal(files[0].removed.length, 1);
  assert.deepEqual(files[0].added, [
    { lineNo: 1, text: "++ b/fake/path.rs" },
    { lineNo: 2, text: "--- a/fake/path.rs" },
    { lineNo: 3, text: "@@ -9 +9 @@" },
    { lineNo: 4, text: "diff --git a/x b/y" },
  ]);
});

test("compareJscpdBaselineJson allows removals and blocks new or increased fingerprints", () => {
  const base = JSON.stringify({ fingerprints: { a: 1, b: 1 } });
  assert.deepEqual(compareJscpdBaselineJson(base, JSON.stringify({ fingerprints: { a: 1 } })).added, []);
  assert.deepEqual(
    compareJscpdBaselineJson(base, JSON.stringify({ fingerprints: { a: 2, c: 1 } })).added,
    ["a (1 -> 2)", "c (0 -> 1)"]
  );
});

test("isDocOrMeta excludes executable scripts and manifests under .agents/ and docs/", () => {
  assert.equal(isDocOrMeta(".agents/skills/ride-agent-review/SKILL.md"), true);
  assert.equal(isDocOrMeta("docs/lint-gate.md"), true);
  assert.equal(isDocOrMeta(".agents/skills/foo/scripts/run.mjs"), false);
  assert.equal(isDocOrMeta("docs/verify-bundle-hotplug.sh"), false);
  assert.equal(isDocOrMeta("docs/module.json"), false);
});

test("scanAddedLineSuppression catches Rust/TS suppressions while ignoring Rust comments", () => {
  assert.equal(scanAddedLineSuppression("src/a.rs", "#[allow(dead_code)]"), true);
  assert.equal(scanAddedLineSuppression("src/a.rs", "#[ allow(clippy::all)]"), true);
  assert.equal(scanAddedLineSuppression("src/a.rs", '#[cfg_attr(test, allow(unused))]'), true);
  assert.equal(scanAddedLineSuppression("src/a.rs", "// do not add #[allow(dead_code)]"), false);
  assert.equal(scanAddedLineSuppression("src/a.ts", "// @ts-nocheck"), true);
  assert.equal(scanAddedLineSuppression("src/a.tsx", "// @ts-expect-error"), true);
  assert.equal(scanAddedLineSuppression("crates/ride-kernel/tests/fixtures/x.rs", "#![allow(warnings)]"), false);
});

test("ERROR_SWALLOW_RE detects unwrap_or_else, arrow catch, and Err(_) arms", () => {
  for (const s of [
    "x.unwrap_or_default()",
    "x.unwrap_or_else(|| vec![])",
    "x.ok()",
    "let _ = save();",
    "Err(_) => {}",
    "Err(_) => ()",
    "if let Err(_) = send() {}",
    "p.catch(() => {})",
    "p.catch(() => undefined)",
    "p.catch(() => null)",
  ]) {
    assert.equal(ERROR_SWALLOW_RE.test(s), true, s);
  }
});

test("parseVersionStatusJson rejects malformed or incomplete payloads", () => {
  assert.throws(() => parseVersionStatusJson("not json"));
  assert.throws(() => parseVersionStatusJson(JSON.stringify({ localVersion: "0.1.2-dev.3" })));
  const ok = parseVersionStatusJson(
    JSON.stringify({ localVersion: "0.1.2-dev.3", protocol: "0.1.2", verdict: "AHEAD_OF_REMOTE" })
  );
  assert.equal(ok.localVersion, "0.1.2-dev.3");
});

test("scanAddedUiAntiPattern and UI_SURFACE_RE enforce Cathedral Glass UI guidelines", () => {
  const f = "crates/ride-std/ui/src/config/ConfigSchemaForm.tsx";
  assert.equal(UI_SURFACE_RE.test(f), true);
  assert.equal(UI_SURFACE_RE.test("crates/ride-tauri/ui/packages/ui/src/components/GlassSection.tsx"), true);
  assert.equal(UI_SURFACE_RE.test("crates/ride-std/ride-std-chat/src/config_modal.rs"), true);
  assert.equal(UI_SURFACE_RE.test("crates/ride-kernel/src/wasm/bus.rs"), false);

  for (const bad of [
    '<div className="border border-dashed" />',
    '<div className="border border-dotted" />',
    "<hr className=\"my-4\" />",
    '<div className="border-t border-border/70" />',
    '<div className="divide-y divide-border" />',
    '<div className="bg-foreground/[0.02]" />',
    '<Button variant="outline">Add</Button>',
  ]) {
    assert.equal(scanAddedUiAntiPattern(f, bad), true, bad);
  }
  assert.equal(scanAddedUiAntiPattern(f, '<div className="divide-y divide-glass-lead-line-subtle" />'), false);
  assert.equal(scanAddedUiAntiPattern(f, '<button className="hover:bg-foreground/[0.04]" />'), false);
  assert.equal(
    scanAddedUiAntiPattern(
      "crates/ride-std/ui/src/chat/ChatApp.tsx",
      'className="border-dashed" /* ui-guideline-allow: dropzone */'
    ),
    false
  );
  assert.equal(
    scanAddedUiAntiPattern(
      "crates/ride-std/ui/src/chat/ChatApp.tsx",
      'className="border-dashed border-border" /* ui-guideline-allow: dropzone */'
    ),
    true
  );
  assert.equal(scanAddedUiAntiPattern("crates/ride-tauri/ui/apps/shell/src/__tests__/a.test.tsx", "border-dashed"), false);
  assert.equal(scanAddedUiAntiPattern("crates/ride-tauri/ui/packages/ui/src/components/button.tsx", 'variant="outline"'), false);
});

test("review-worktree.mjs monitors foundation.rs for PROTOCOL_VERSION changes", () => {
  const src = fs.readFileSync(path.resolve(import.meta.dirname, "review-worktree.mjs"), "utf8");
  assert.match(src, /crates\/ride-kernel\/src\/foundation\.rs/);
  assert.match(src, /check-architecture\.mjs/);
  assert.match(src, /@ride\/shell.*build/s);
});
