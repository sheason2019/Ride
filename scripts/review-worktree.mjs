#!/usr/bin/env node
/**
 * Layer-1 mechanical preflight gate & adversarial review telemetry for Ride worktrees.
 *
 * Usage:
 *   node scripts/review-worktree.mjs [--worktree <dir>] [--base <ref>] [--json] [--allow-baseline-refresh]
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const MAX_BUFFER = 64 * 1024 * 1024;
const MAX_BOUNDARY_DISPLAY = 60;
const REFACTOR_INTENT_RE = /\b(refactor|cleanup|simplify|remove|retire|converge|dedup|slim)\b/i;

export const HOT_PATH_RE =
  /(view\/row\.rs|row_render\.rs|virtual_list(?:\.(?:rs|ts|tsx)|\/mod\.rs)|history\.rs|stream\.rs|ChatApp\.tsx|runner\.rs)$/;
export const RUST_ALLOW_RE = /#!?\[\s*(?:allow\s*\(|cfg_attr\([^)]*allow\s*\()/;
export const TS_SUPPRESS_RE = /@ts-ignore|@ts-expect-error|@ts-nocheck|eslint-disable/;
export const UI_SURFACE_RE =
  /^(?:crates\/ride-std\/ui\/src\/|crates\/ride-tauri\/ui\/(?:apps|packages)\/|crates\/ride-ratatui\/src\/|crates\/ride-std\/ride-std-chat\/src\/(?:config_modal|view|row_render|ui|status_bar|composer|models_modal|agents_modal))/;
export const UI_ANTIPATTERN_RE =
  /\bborder-(?:dashed|dotted)\b|<hr[\s/>]|\b(?:border|divide)-border(?:\b|\/)|(?<![:\-])bg-foreground\/\[0\.0[1-9]\]|\bvariant=["']outline(?:d)?["']/;
export const ERROR_SWALLOW_RE =
  /\.unwrap_or_default\(|\.unwrap_or\(|\.unwrap_or_else\(|\.ok\(\)|^\s*let\s+_\s*=|Err\([^)]*\)\s*=>\s*(?:\{\s*\}|\(\s*\))|if\s+let\s+Err\(|catch\s*(\([^)]*\))?\s*\{\s*\}|\.catch\(\s*\(\s*\)\s*=>\s*(?:\{\s*\}|undefined|null)\s*\)/;
export const BOUNDARY_RE =
  /#\[serde\(|serde_json::(?:from_value|to_value|from_slice|to_vec|from_str|to_string|to_string_pretty|json!)|bus::gather|request_from|request_stream|RequestNode::|sdk\.rpc\.call|ghcr\.io\/[^"'\s]*#|host\/kernel#/;
const LOW_PRIORITY_SERDE_RE = /^\s*#\[serde\(default(?:,\s*skip_serializing_if\s*=[^)]*)?\)\]\s*$/;

function run(cmd, args, { cwd, allowFail = false } = {}) {
  try {
    const stdout = execFileSync(cmd, args, {
      cwd,
      encoding: "utf8",
      maxBuffer: MAX_BUFFER,
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { ok: true, stdout, stderr: "", status: 0 };
  } catch (err) {
    if (!allowFail) {
      const stderr = err.stderr?.toString() ?? "";
      const stdout = err.stdout?.toString() ?? "";
      const detail = [stderr.trim(), stdout.trim()].filter(Boolean).join("\n").slice(0, 2000);
      throw new Error(
        `${cmd} ${args.join(" ")} failed (exit ${err.status ?? "?"})${detail ? `:\n${detail}` : ""}`
      );
    }
    return {
      ok: false,
      stdout: err.stdout?.toString() ?? "",
      stderr: err.stderr?.toString() ?? "",
      status: err.status ?? 1,
    };
  }
}

function git(cwd, args, opts = {}) {
  return run("git", args, { cwd, ...opts });
}

const CODE_OR_MANIFEST_EXT_RE = /\.(rs|ts|tsx|js|mjs|cjs|sh|wit|toml|py|kt|java|swift)$/;

export function isDocOrMeta(relPath) {
  if (relPath.endsWith(".md") || relPath.endsWith(".txt")) return true;
  if (relPath.startsWith(".agents/") || relPath.startsWith("docs/")) {
    if (CODE_OR_MANIFEST_EXT_RE.test(relPath)) return false;
    if (path.basename(relPath) === "module.json" || path.basename(relPath) === "package.json") {
      return false;
    }
    return true;
  }
  return false;
}

export function isTestFile(relPath) {
  if (relPath.includes("/__tests__/") || relPath.startsWith("__tests__/")) return true;
  if (relPath.includes("/tests/") || relPath.startsWith("tests/")) return true;
  return /\.(test|spec)\.(ts|tsx|js|mjs)$/.test(relPath);
}

function isRustFixture(relPath) {
  return relPath.startsWith("crates/ride-kernel/tests/fixtures/");
}

function isRustCommentLine(text) {
  return /^\s*(?:\/\/|\/\*|\*)/.test(text);
}

function findCfgTestLine(cwd, rev, relPath) {
  const res = git(cwd, ["show", `${rev}:${relPath}`], { allowFail: true });
  if (!res.ok) return null;
  const lines = res.stdout.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    if (/^#\[cfg\(test\)\]/.test(lines[i])) return i + 1;
  }
  return null;
}

export function parseUnifiedDiff(diffText) {
  const files = [];
  let current = null;
  let oldLine = 0;
  let newLine = 0;
  let remOld = 0;
  let remNew = 0;

  for (const line of diffText.split(/\r?\n/)) {
    if (remOld > 0 || remNew > 0) {
      if (line.startsWith("+") && remNew > 0) {
        current.added.push({ lineNo: newLine, text: line.slice(1) });
        newLine++;
        remNew--;
      } else if (line.startsWith("-") && remOld > 0) {
        current.removed.push({ lineNo: oldLine, text: line.slice(1) });
        oldLine++;
        remOld--;
      } else if (line.startsWith(" ") && remOld > 0 && remNew > 0) {
        oldLine++;
        newLine++;
        remOld--;
        remNew--;
      }
      continue;
    }

    if (line.startsWith("diff --git ")) {
      const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(line);
      current = { oldPath: m ? m[1] : "", newPath: m ? m[2] : "", added: [], removed: [] };
      files.push(current);
      continue;
    }
    if (!current) continue;
    if (line.startsWith("+++ b/")) {
      current.newPath = line.slice(6);
    } else if (line.startsWith("--- a/")) {
      current.oldPath = line.slice(6);
    } else if (line.startsWith("@@ ")) {
      const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
      if (m) {
        oldLine = Number(m[1]);
        remOld = m[2] === undefined ? 1 : Number(m[2]);
        newLine = Number(m[3]);
        remNew = m[4] === undefined ? 1 : Number(m[4]);
      }
    }
  }
  return files;
}

export function compareJscpdBaselineJson(baseText, headText) {
  const baseJson = baseText ? JSON.parse(baseText) : { fingerprints: {} };
  const headJson = headText ? JSON.parse(headText) : { fingerprints: {} };
  const baseFp = baseJson.fingerprints ?? {};
  const headFp = headJson.fingerprints ?? {};
  const added = [];
  for (const [hash, count] of Object.entries(headFp)) {
    const prev = baseFp[hash] ?? 0;
    if (count > prev) added.push(`${hash} (${prev} -> ${count})`);
  }
  return { added };
}

export function scanAddedLineSuppression(filePath, text) {
  if (filePath.endsWith(".rs") && !isRustFixture(filePath) && !isRustCommentLine(text)) {
    return RUST_ALLOW_RE.test(text);
  }
  if (/\.(ts|tsx)$/.test(filePath)) {
    return TS_SUPPRESS_RE.test(text);
  }
  return false;
}

export function scanAddedUiAntiPattern(filePath, text) {
  if (!filePath.endsWith(".tsx") || isTestFile(filePath)) return false;
  if (filePath.startsWith("crates/ride-tauri/ui/packages/ui/")) return false;
  const candidate = /ui-guideline-allow:\s*dropzone/.test(text)
    ? text.replace(/\bborder-(?:dashed|dotted)\b/g, "")
    : text;
  return UI_ANTIPATTERN_RE.test(candidate);
}

export function parseVersionStatusJson(rawStdout) {
  const parsed = JSON.parse(rawStdout);
  if (!parsed || typeof parsed !== "object" || !parsed.localVersion || !parsed.protocol) {
    throw new Error("version.mjs status JSON missing required fields (`localVersion`, `protocol`)");
  }
  return parsed;
}

function areaOf(relPath) {
  const parts = relPath.split("/");
  if (parts[0] === "crates" && parts.length >= 2) {
    if (parts[1] === "ride-std" && parts.length >= 3) return `crates/ride-std/${parts[2]}`;
    if (parts[1] === "ride-std-ext" && parts.length >= 3) return `crates/ride-std-ext/${parts[2]}`;
    return `crates/${parts[1]}`;
  }
  if (parts[0] === "scripts") return "scripts";
  if (parts[0] === "docs" || parts[0] === ".agents" || relPath.endsWith(".md")) return "docs/.agents";
  return parts[0] || "root";
}

function parseWorkspaceMembers(cargoTomlPath) {
  if (!fs.existsSync(cargoTomlPath)) return [];
  const text = fs.readFileSync(cargoTomlPath, "utf8");
  const m = /^members\s*=\s*\[([\s\S]*?)\]/m.exec(text);
  return m ? [...m[1].matchAll(/"([^"]+)"/g)].map((hit) => hit[1]) : [];
}

function readPackageName(crateDir) {
  const tomlPath = path.join(crateDir, "Cargo.toml");
  if (!fs.existsSync(tomlPath)) return null;
  const m = /^\s*name\s*=\s*"([^"]+)"/m.exec(fs.readFileSync(tomlPath, "utf8"));
  return m ? m[1] : null;
}

function parsePassedCount(output) {
  let passed = 0;
  for (const m of output.matchAll(/test result: (?:ok|FAILED)\. (\d+) passed;/g)) {
    passed += Number(m[1]);
  }
  return passed;
}

function analyzeDiff(worktreeRoot, mergeBase, diffFiles) {
  const cfgHead = new Map();
  const cfgBase = new Map();
  const prodStats = { added: 0, removed: 0 };
  const testDocStats = { added: 0, removed: 0 };
  const byArea = new Map();
  const allowHits = [];
  const uiAntiPatternHits = [];
  const boundaryHotspots = [];
  const swallowHotspots = [];
  const hotPathFiles = [];
  const uiFiles = [];
  let protocolChanged = false;

  const getCut = (cache, rev, relPath) => {
    if (!cache.has(relPath)) cache.set(relPath, findCfgTestLine(worktreeRoot, rev, relPath));
    return cache.get(relPath);
  };

  for (const df of diffFiles) {
    const filePath = df.newPath || df.oldPath;
    if (!filePath) continue;
    if (HOT_PATH_RE.test(filePath)) hotPathFiles.push(filePath);

    const docOrTestWhole = isDocOrMeta(filePath) || isTestFile(filePath);
    if (UI_SURFACE_RE.test(filePath) && !docOrTestWhole) uiFiles.push(filePath);
    const isRs = filePath.endsWith(".rs") && !isTestFile(filePath);
    const isTs = /\.(ts|tsx)$/.test(filePath);
    const isWitOrManifest = filePath.endsWith(".wit") || path.basename(filePath) === "module.json";
    const isSelfScript = filePath === "scripts/review-worktree.mjs";

    if (
      filePath.endsWith(".wit") ||
      (path.basename(filePath) === "module.json" &&
        [...df.added, ...df.removed].some((l) => /"protocol"/.test(l.text))) ||
      ((filePath === "crates/ride-kernel/src/foundation.rs" ||
        filePath === "crates/ride-kernel/src/wasm/mod.rs") &&
        [...df.added, ...df.removed].some((l) => /PROTOCOL_VERSION/.test(l.text)))
    ) {
      protocolChanged = true;
    }

    const headCut = isRs && df.newPath ? getCut(cfgHead, "HEAD", df.newPath) : null;
    const baseCut = isRs && df.oldPath ? getCut(cfgBase, mergeBase, df.oldPath) : null;
    const areaEntry = byArea.get(areaOf(filePath)) ?? { prodAdd: 0, prodDel: 0, testDocAdd: 0, testDocDel: 0 };
    byArea.set(areaOf(filePath), areaEntry);

    for (const a of df.added) {
      const isTestLine = docOrTestWhole || (headCut !== null && a.lineNo >= headCut);
      if (isTestLine) {
        testDocStats.added++;
        areaEntry.testDocAdd++;
      } else {
        prodStats.added++;
        areaEntry.prodAdd++;
        const trimmed = a.text.trim();
        if (!isSelfScript && (isWitOrManifest || BOUNDARY_RE.test(a.text))) {
          boundaryHotspots.push({
            file: filePath,
            line: a.lineNo,
            snippet: trimmed.slice(0, 140),
            high: isWitOrManifest || !LOW_PRIORITY_SERDE_RE.test(a.text),
          });
        }
        if (!isSelfScript && (filePath.endsWith(".rs") || isTs) && ERROR_SWALLOW_RE.test(a.text)) {
          swallowHotspots.push({ file: filePath, line: a.lineNo, snippet: trimmed.slice(0, 140) });
        }
      }
      if (!isSelfScript && scanAddedLineSuppression(filePath, a.text)) {
        allowHits.push(`${filePath}:${a.lineNo}: ${a.text.trim()}`);
      }
      if (!isSelfScript && scanAddedUiAntiPattern(filePath, a.text)) {
        uiAntiPatternHits.push(`${filePath}:${a.lineNo}: ${a.text.trim()}`);
      }
    }

    if (isWitOrManifest && df.added.length === 0 && df.removed.length > 0) {
      boundaryHotspots.push({
        file: filePath,
        line: df.removed[0].lineNo,
        snippet: `(deleted ${df.removed.length} line(s) from ${path.basename(filePath)})`,
        high: true,
      });
    }

    for (const r of df.removed) {
      const isTestLine = docOrTestWhole || (baseCut !== null && r.lineNo >= baseCut);
      if (isTestLine) {
        testDocStats.removed++;
        areaEntry.testDocDel++;
      } else {
        prodStats.removed++;
        areaEntry.prodDel++;
      }
    }
  }

  return {
    prodStats,
    testDocStats,
    byArea,
    allowHits,
    uiAntiPatternHits,
    boundaryHotspots,
    swallowHotspots,
    hotPathFiles: [...new Set(hotPathFiles)].sort(),
    uiFiles: [...new Set(uiFiles)].sort(),
    protocolChanged,
  };
}

function fail(message, failures, jsonMode) {
  if (jsonMode) {
    process.stdout.write(JSON.stringify({ ok: false, error: message, failures }, null, 2) + "\n");
  } else {
    console.error(`[PREFLIGHT: FAIL] ${message}`);
    for (const f of failures) console.error(`  - ${f}`);
  }
  process.exit(1);
}

function runMechanicalGates(worktreeRoot, changedPaths, versionScript, failures) {
  const gates = [];
  for (const p of changedPaths) {
    const full = path.join(worktreeRoot, p);
    if (!fs.existsSync(full)) continue;
    if (/\.(mjs|js)$/.test(p)) {
      const res = run("node", ["--check", full], { cwd: worktreeRoot, allowFail: true });
      if (!res.ok) failures.push(`node --check ${p} failed: ${res.stderr.trim()}`);
      else gates.push(`node --check ${p}`);
    } else if (p.endsWith(".sh") || p.startsWith(".githooks/")) {
      const res = run("sh", ["-n", full], { cwd: worktreeRoot, allowFail: true });
      if (!res.ok) failures.push(`sh -n ${p} failed: ${res.stderr.trim()}`);
      else gates.push(`sh -n ${p}`);
    }
  }

  const verCheck = run("node", [versionScript, "check"], { cwd: worktreeRoot, allowFail: true });
  if (!verCheck.ok) failures.push(`version.mjs check failed: ${verCheck.stderr.trim() || verCheck.stdout.trim()}`);
  else gates.push("version.mjs check");

  const touchedScriptsOrHooks = changedPaths.some(
    (p) => p.startsWith("scripts/") || p.startsWith(".githooks/"),
  );
  if (touchedScriptsOrHooks) {
    const scriptsDir = path.join(worktreeRoot, "scripts");
    const testFiles = fs.existsSync(scriptsDir)
      ? fs
          .readdirSync(scriptsDir)
          .filter((f) => f.endsWith(".test.mjs"))
          .sort()
          .map((f) => path.join(scriptsDir, f))
      : [];
    for (const testFile of testFiles) {
      const relTest = path.relative(worktreeRoot, testFile).split(path.sep).join("/");
      const tRes = run("node", ["--test", testFile], { cwd: worktreeRoot, allowFail: true });
      if (!tRes.ok) {
        failures.push(`node --test ${relTest} failed:\n${(tRes.stderr || tRes.stdout).slice(-1200)}`);
      } else {
        gates.push(`node --test ${relTest}`);
      }
    }
  }

  const hasCodeOrManifestChanges = changedPaths.some(
    (p) =>
      !isDocOrMeta(p) &&
      p !== "scripts/review-worktree.mjs" &&
      p !== "scripts/review-worktree.test.mjs",
  );
  if (!hasCodeOrManifestChanges) {
    gates.push("docs/meta-only scope (Rust/UI build & pre-commit skipped)");
    return gates;
  }

  if (changedPaths.some((p) => /\.(rs|ts|tsx)$/.test(p))) {
    if (!run("which", ["jscpd"], { cwd: worktreeRoot, allowFail: true }).ok) {
      failures.push("jscpd is missing from PATH; copy-paste gate cannot be skipped");
    }
  }
  const touchedUi = changedPaths.some(
    (p) => p.startsWith("crates/ride-tauri/ui/") || p.startsWith("crates/ride-std/ui/"),
  );
  if (touchedUi) {
    if (!run("which", ["pnpm"], { cwd: worktreeRoot, allowFail: true }).ok) {
      failures.push("pnpm is missing from PATH; Gate 7 (typecheck + Vitest) cannot be skipped");
    }
    if (!fs.existsSync(path.join(worktreeRoot, "crates/ride-tauri/ui/node_modules"))) {
      failures.push(
        "Missing crates/ride-tauri/ui/node_modules in worktree; run: pnpm --dir crates/ride-tauri/ui install --frozen-lockfile --prefer-offline",
      );
    }
  }
  if (failures.length > 0) return gates;

  if (changedPaths.some((p) => p.endsWith(".rs") || path.basename(p).startsWith("Cargo."))) {
    const fmtRes = run("cargo", ["fmt", "--check"], { cwd: worktreeRoot, allowFail: true });
    if (!fmtRes.ok) failures.push(`cargo fmt --check failed:\n${(fmtRes.stdout || fmtRes.stderr).slice(0, 1200)}`);
    else gates.push("cargo fmt --check");
  }

  const archScript = path.join(worktreeRoot, "scripts/check-architecture.mjs");
  if (!fs.existsSync(archScript)) {
    failures.push(`Missing worktree architecture script: ${archScript}`);
  } else {
    const archRes = run("node", [archScript], { cwd: worktreeRoot, allowFail: true });
    if (!archRes.ok) {
      failures.push(`check-architecture.mjs failed:\n${(archRes.stderr || archRes.stdout).slice(0, 2000)}`);
    } else {
      gates.push("node scripts/check-architecture.mjs");
    }
  }

  const hookPath = path.join(worktreeRoot, ".githooks/pre-commit");
  if (!fs.existsSync(hookPath)) {
    failures.push(`Missing worktree hook: ${hookPath}`);
  } else {
    const hookRes = run("sh", [hookPath], { cwd: worktreeRoot, allowFail: true });
    if (!hookRes.ok) {
      failures.push(`Worktree .githooks/pre-commit failed:\n${[hookRes.stderr.trim(), hookRes.stdout.trim()].filter(Boolean).join("\n").slice(0, 2000)}`);
    } else {
      gates.push(".githooks/pre-commit (all gates)");
    }
  }

  if (touchedUi) {
    const shellBuild = run(
      "pnpm",
      ["--dir", "crates/ride-tauri/ui", "--filter", "@ride/shell", "build"],
      { cwd: worktreeRoot, allowFail: true },
    );
    if (!shellBuild.ok) {
      failures.push(`@ride/shell UI build failed:\n${(shellBuild.stderr || shellBuild.stdout).slice(0, 1200)}`);
    } else {
      gates.push("pnpm --dir crates/ride-tauri/ui --filter @ride/shell build");
    }
    const uiBuild = run("node", ["crates/ride-std/ui/build.mjs"], { cwd: worktreeRoot, allowFail: true });
    if (!uiBuild.ok) {
      failures.push(`ride-std UI build failed:\n${(uiBuild.stderr || uiBuild.stdout).slice(0, 1200)}`);
    } else {
      gates.push("node crates/ride-std/ui/build.mjs");
    }
  }

  const members = parseWorkspaceMembers(path.join(worktreeRoot, "Cargo.toml"));
  const touchedCrates = members.filter((m) =>
    changedPaths.some((p) => p.startsWith(`${m}/`) && (p.endsWith(".rs") || p.endsWith(".wit") || path.basename(p) === "Cargo.toml"))
  );
  const libPkgs = [];
  const binPkgs = [];
  for (const crateRel of touchedCrates) {
    const crateDir = path.join(worktreeRoot, crateRel);
    const pkg = readPackageName(crateDir);
    if (!pkg) continue;
    if (fs.existsSync(path.join(crateDir, "src/lib.rs"))) {
      libPkgs.push(pkg);
    } else if (fs.existsSync(path.join(crateDir, "src/main.rs"))) {
      binPkgs.push(pkg);
    }
  }
  const testBatches = [
    { mode: "--lib", pkgs: libPkgs },
    { mode: "--bins", pkgs: binPkgs },
  ];
  for (const { mode, pkgs } of testBatches) {
    if (pkgs.length === 0) continue;
    const args = ["test", ...pkgs.flatMap((p) => ["-p", p]), mode];
    const tRes = run("cargo", args, { cwd: worktreeRoot, allowFail: true });
    if (!tRes.ok) {
      failures.push(`cargo ${args.join(" ")} failed:\n${(tRes.stdout || tRes.stderr).slice(-1500)}`);
    } else {
      gates.push(`cargo test ${mode} [${pkgs.join(", ")}] (${parsePassedCount(tRes.stdout)} passed)`);
    }
  }
  return gates;
}

function main() {
  const { values } = parseArgs({
    options: {
      worktree: { type: "string" },
      base: { type: "string", default: "main" },
      json: { type: "boolean", default: false },
      "allow-baseline-refresh": { type: "boolean", default: false },
    },
  });

  const jsonMode = values.json;
  try {
    const targetDir = path.resolve(values.worktree ?? process.cwd());
    const baseRef = values.base;
    const failures = [];
    if (!fs.existsSync(targetDir)) fail(`Worktree directory does not exist: ${targetDir}`, [], jsonMode);

    const worktreeRoot = fs.realpathSync(git(targetDir, ["rev-parse", "--show-toplevel"]).stdout.trim());
    const commonDir = fs.realpathSync(path.resolve(worktreeRoot, git(worktreeRoot, ["rev-parse", "--git-common-dir"]).stdout.trim()));
    const mainRepoRoot = path.dirname(commonDir);
    const worktreesDir = path.join(mainRepoRoot, ".worktrees");
    const rel = path.relative(worktreesDir, worktreeRoot);
    if (worktreeRoot === mainRepoRoot || !rel || rel.startsWith("..") || path.isAbsolute(rel) || rel.includes(path.sep)) {
      failures.push(`Worktree must be a single directory under ${worktreesDir} (got ${worktreeRoot})`);
    }
    const branch = git(worktreeRoot, ["branch", "--show-current"]).stdout.trim();
    if (!branch) failures.push("HEAD is detached; commit on a named task branch inside .worktrees/<task>");
    if (branch === "main") failures.push("Current branch is `main`; refusing to review main directly");
    const statusOut = git(worktreeRoot, ["status", "--porcelain"]).stdout.trim();
    if (statusOut) failures.push(`Working tree is not clean:\n${statusOut.split("\n").slice(0, 15).map((l) => `    ${l}`).join("\n")}`);

    const baseShaRes = git(worktreeRoot, ["rev-parse", "--short", baseRef], { allowFail: true });
    if (!baseShaRes.ok) fail(`Cannot resolve base ref \`${baseRef}\``, failures, jsonMode);
    const baseSha = baseShaRes.stdout.trim();
    const headSha = git(worktreeRoot, ["rev-parse", "--short", "HEAD"]).stdout.trim();
    const mergeBase = git(worktreeRoot, ["merge-base", baseRef, "HEAD"]).stdout.trim();

    const logOut = git(worktreeRoot, ["log", "--format=%h%x09%s", `${baseRef}..HEAD`]).stdout.trim();
    const commits = logOut ? logOut.split("\n").map((line) => {
      const idx = line.indexOf("\t");
      return { sha: line.slice(0, idx), subject: line.slice(idx + 1) };
    }) : [];
    if (commits.length === 0) failures.push(`No commits found in ${baseRef}..HEAD`);
    for (const c of commits) {
      if (!/^[a-z0-9]/.test(c.subject)) failures.push(`Commit ${c.sha} subject must start with lowercase/digit imperative: "${c.subject}"`);
    }
    if (failures.length > 0) fail("Worktree isolation or commit hygiene check failed", failures, jsonMode);

    const diffFiles = parseUnifiedDiff(git(worktreeRoot, ["diff", "-U0", "--no-color", mergeBase, "HEAD"]).stdout);
    const changedPaths = [...new Set(diffFiles.flatMap((f) => [f.newPath, f.oldPath]).filter((p) => p && p !== "/dev/null"))];
    const analysis = analyzeDiff(worktreeRoot, mergeBase, diffFiles);

    if (analysis.allowHits.length > 0) {
      failures.push(`New lint/type suppression(s) added:\n${analysis.allowHits.map((h) => `    ${h}`).join("\n")}`);
    }
    if (analysis.uiAntiPatternHits.length > 0) {
      failures.push(`UI guideline anti-pattern(s) added (see docs/ui-guidelines.md):\n${analysis.uiAntiPatternHits.map((h) => `    ${h}`).join("\n")}`);
    }
    if (changedPaths.includes(".jscpd-baseline.json") && !values["allow-baseline-refresh"]) {
      const baseText = git(worktreeRoot, ["show", `${mergeBase}:.jscpd-baseline.json`], { allowFail: true }).stdout;
      const headText = git(worktreeRoot, ["show", "HEAD:.jscpd-baseline.json"], { allowFail: true }).stdout;
      const { added } = compareJscpdBaselineJson(baseText, headText);
      if (added.length > 0) {
        failures.push(`New fingerprint(s) added to .jscpd-baseline.json without --allow-baseline-refresh: ${added.join(", ")}`);
      }
    }
    if (failures.length > 0) fail("Suppression or baseline red line violated", failures, jsonMode);

    const versionScript = fs.existsSync(path.join(worktreeRoot, "scripts/version.mjs"))
      ? path.join(worktreeRoot, "scripts/version.mjs")
      : path.resolve(import.meta.dirname, "version.mjs");
    const gates = runMechanicalGates(worktreeRoot, changedPaths, versionScript, failures);

    let versionStatus = null;
    let verOut = run("node", [versionScript, "status", "--json"], { cwd: worktreeRoot, allowFail: true });
    if (!verOut.ok) verOut = run("node", [versionScript, "status", "--offline", "--json"], { cwd: worktreeRoot, allowFail: true });
    if (!verOut.ok) {
      failures.push(`version.mjs status failed: ${verOut.stderr.trim() || verOut.stdout.trim()}`);
    } else {
      try {
        versionStatus = parseVersionStatusJson(verOut.stdout);
      } catch (err) {
        failures.push(`Invalid version.mjs status JSON: ${err.message}`);
      }
    }
    if (failures.length > 0) fail("Mechanical gate failed", failures, jsonMode);

    const prodNet = analysis.prodStats.added - analysis.prodStats.removed;
    const testDocNet = analysis.testDocStats.added - analysis.testDocStats.removed;
    const signals = [];
    if (commits.some((c) => REFACTOR_INTENT_RE.test(c.subject)) && prodNet > 0) signals.push("REFACTOR_NET_GROWTH");
    if (analysis.protocolChanged) signals.push("PROTOCOL_CHANGED");
    if (analysis.uiFiles.length > 0) signals.push("UI_SURFACE_CHANGED");

    analysis.boundaryHotspots.sort((a, b) => Number(b.high) - Number(a.high) || a.file.localeCompare(b.file) || a.line - b.line);
    const displayedBoundary = analysis.boundaryHotspots.slice(0, MAX_BOUNDARY_DISPLAY);
    const report = {
      ok: true,
      worktree: worktreeRoot,
      branch,
      baseRef,
      baseSha,
      mergeBase: mergeBase.slice(0, 8),
      headSha,
      commits,
      gates,
      lineDelta: {
        production: { ...analysis.prodStats, net: prodNet },
        testsAndDocs: { ...analysis.testDocStats, net: testDocNet },
        byArea: Object.fromEntries(analysis.byArea.entries()),
      },
      signals,
      boundaryHotspots: { total: analysis.boundaryHotspots.length, displayed: displayedBoundary },
      swallowHotspots: analysis.swallowHotspots,
      hotPathFiles: analysis.hotPathFiles,
      uiFiles: analysis.uiFiles,
      versionStatus,
    };

    if (jsonMode) {
      process.stdout.write(JSON.stringify(report, null, 2) + "\n");
      return;
    }

    const sign = (n) => (n >= 0 ? `+${n}` : `${n}`);
    console.log(`[PREFLIGHT: PASS] ${branch} (${headSha}) vs ${baseRef} (${baseSha}, merge-base ${report.mergeBase})`);
    console.log(`Worktree: ${worktreeRoot}`);
    console.log(`Commits (${commits.length}):`);
    for (const c of commits) console.log(`  - ${c.sha} ${c.subject}`);
    console.log(`\nGates Executed (${gates.length}):`);
    for (const g of gates) console.log(`  - ${g}`);
    console.log(`\nLine Delta Breakdown:`);
    console.log(`  Production:   +${analysis.prodStats.added} / -${analysis.prodStats.removed} (net: ${sign(prodNet)})`);
    console.log(`  Tests & Docs: +${analysis.testDocStats.added} / -${analysis.testDocStats.removed} (net: ${sign(testDocNet)})`);
    for (const [area, st] of [...analysis.byArea.entries()].sort()) {
      console.log(`    ${area}: prod +${st.prodAdd}/-${st.prodDel} (${sign(st.prodAdd - st.prodDel)}) | test/doc +${st.testDocAdd}/-${st.testDocDel}`);
    }
    if (signals.includes("REFACTOR_NET_GROWTH")) {
      console.log(`\n[SIGNAL: REFACTOR_NET_GROWTH] Net production code grew by ${sign(prodNet)} lines despite refactor/cleanup/retire intent — Reviewer MUST verify old implementation was fully deleted rather than wrapped.`);
    }
    if (signals.includes("PROTOCOL_CHANGED")) {
      console.log(`\n[SIGNAL: PROTOCOL_CHANGED] WIT / module.json "protocol" / PROTOCOL_VERSION changed — auto-merge is blocked pending user decision.`);
    }
    if (signals.includes("UI_SURFACE_CHANGED")) {
      console.log(`\n[SIGNAL: UI_SURFACE_CHANGED] ${analysis.uiFiles.length} UI file(s) changed — Reviewer MUST evaluate D7 against docs/ui-guidelines.md.`);
    }
    console.log(`\nCross-Boundary & Routing Hotspots (${displayedBoundary.length}/${analysis.boundaryHotspots.length}):`);
    if (displayedBoundary.length === 0) console.log("  (none)");
    for (const h of displayedBoundary) console.log(`  - ${h.file}:${h.line}: ${h.snippet}`);
    console.log(`\nError-Swallowing Hotspots (${analysis.swallowHotspots.length}):`);
    if (analysis.swallowHotspots.length === 0) console.log("  (none)");
    for (const h of analysis.swallowHotspots) console.log(`  - ${h.file}:${h.line}: ${h.snippet}`);
    console.log(`\nHot-Path Files Modified (${analysis.hotPathFiles.length}):`);
    if (analysis.hotPathFiles.length === 0) console.log("  (none)");
    for (const f of analysis.hotPathFiles) console.log(`  - ${f}`);
    if (analysis.uiFiles.length > 0) {
      console.log(`\nUI Files Modified (${analysis.uiFiles.length}):`);
      for (const f of analysis.uiFiles) console.log(`  - ${f}`);
    }
    console.log(`\nVersion Gate Status:`);
    console.log(`  localVersion: ${versionStatus.localVersion} | protocol: ${versionStatus.protocol} | tagSource: ${versionStatus.tagSource}`);
    console.log(`  latestStableTag: ${versionStatus.latestStableTag ?? "none"} | latestPrereleaseTag: ${versionStatus.latestPrereleaseTag ?? "none"} | originMainVersion: ${versionStatus.originMainVersion ?? "unknown"}`);
    console.log(`  verdict: ${versionStatus.verdict} | recommendation: ${versionStatus.recommendation}`);
  } catch (err) {
    fail(err instanceof Error ? err.message : String(err), [], jsonMode);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
