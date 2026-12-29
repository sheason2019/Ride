#!/usr/bin/env node
/**
 * Unified remote-anchored lockstep version manager for Ride.
 *
 * Subcommands:
 *   node scripts/version.mjs check
 *   node scripts/version.mjs status [--offline] [--json]
 *   node scripts/version.mjs set <semver>
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { MODULE_CONFIGS } from "./package-ride-std.mjs";

const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?$/;

const JSON_PACKAGE_PATHS = [
  "crates/ride-tauri/tauri.conf.json",
  "crates/ride-std/ui/package.json",
  "crates/ride-tauri/ui/package.json",
  "crates/ride-tauri/ui/apps/shell/package.json",
  "crates/ride-tauri/ui/packages/ui/package.json",
  "crates/ride-tauri/ui/packages/sdk/package.json",
  "crates/ride-tauri/ui/packages/tokens/package.json",
];

const MODULE_MANIFEST_PATHS = Object.values(MODULE_CONFIGS).map((c) => c.manifestPath);
const PROTOCOL_SOURCE_PATH = "crates/ride-kernel/src/foundation.rs";

function repoRoot() {
  return path.resolve(import.meta.dirname, "..");
}

function parseSemver(ver) {
  const match = SEMVER_RE.exec(String(ver ?? "").trim());
  if (!match) return null;
  return {
    raw: match[0],
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4] ? match[4].split(".") : [],
  };
}

function compareSemver(aStr, bStr) {
  const a = parseSemver(aStr);
  const b = parseSemver(bStr);
  if (!a || !b) {
    throw new Error(`Invalid SemVer comparison: "${aStr}" vs "${bStr}"`);
  }
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;

  const ap = a.prerelease;
  const bp = b.prerelease;
  if (ap.length === 0 && bp.length === 0) return 0;
  if (ap.length === 0) return 1;
  if (bp.length === 0) return -1;

  const len = Math.min(ap.length, bp.length);
  for (let i = 0; i < len; i++) {
    const ai = ap[i];
    const bi = bp[i];
    if (ai === bi) continue;
    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) return Number(ai) - Number(bi);
    if (aNum) return -1;
    if (bNum) return 1;
    return ai < bi ? -1 : 1;
  }
  return ap.length - bp.length;
}

function readProtocolVersion(root) {
  const full = path.join(root, PROTOCOL_SOURCE_PATH);
  const content = fs.readFileSync(full, "utf8");
  const match = content.match(/^pub const PROTOCOL_VERSION:\s*&str\s*=\s*"([^"]+)";/m);
  if (!match) {
    throw new Error(`Could not find PROTOCOL_VERSION in ${PROTOCOL_SOURCE_PATH}`);
  }
  return match[1];
}

const WORKSPACE_LOCAL_DEPS = ["ride-kernel", "ride-ratatui"];

function parseWorkspacePackageVersion(tomlText) {
  const lines = tomlText.split(/\r?\n/);
  let inWorkspacePackage = false;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      inWorkspacePackage = trimmed === "[workspace.package]";
      continue;
    }
    if (inWorkspacePackage) {
      const m = line.match(/^(\s*version\s*=\s*)"([^"]+)"(.*)$/);
      if (m) {
        return { version: m[2], lineIndex: i, prefix: m[1], suffix: m[3] };
      }
    }
  }
  return null;
}

function parseWorkspaceLocalDeps(tomlText) {
  const lines = tomlText.split(/\r?\n/);
  let inWorkspaceDeps = false;
  const found = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      inWorkspaceDeps = trimmed === "[workspace.dependencies]";
      continue;
    }
    if (!inWorkspaceDeps || trimmed.startsWith("#")) continue;
    const keyMatch = line.match(/^\s*([A-Za-z0-9_-]+)\s*=\s*\{.*\bpath\s*=\s*"crates\/[^"]+".*\}/);
    if (!keyMatch) continue;
    const verMatch = line.match(/(\bversion\s*=\s*")([^"]+)(")/);
    found.push({
      name: keyMatch[1],
      lineIndex: i,
      version: verMatch ? verMatch[2] : null,
    });
  }
  return found;
}

function readAllManifests(root) {
  const expectedProtocol = readProtocolVersion(root);
  const cargoRaw = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8");
  const cargoParsed = parseWorkspacePackageVersion(cargoRaw);
  if (!cargoParsed) {
    throw new Error("Could not locate [workspace.package] version in Cargo.toml");
  }
  const workspaceLocalDeps = parseWorkspaceLocalDeps(cargoRaw);

  const manifests = [
    {
      path: "Cargo.toml",
      kind: "cargo",
      version: cargoParsed.version,
      protocol: null,
    },
  ];

  for (const relPath of JSON_PACKAGE_PATHS) {
    const data = JSON.parse(fs.readFileSync(path.join(root, relPath), "utf8"));
    manifests.push({
      path: relPath,
      kind: "package",
      version: data.version ?? null,
      protocol: null,
    });
  }

  for (const relPath of MODULE_MANIFEST_PATHS) {
    const data = JSON.parse(fs.readFileSync(path.join(root, relPath), "utf8"));
    manifests.push({
      path: relPath,
      kind: "module",
      version: data.version ?? null,
      protocol: data.protocol ?? null,
    });
  }

  return {
    expectedProtocol,
    expectedVersion: cargoParsed.version,
    workspaceLocalDeps,
    manifests,
  };
}

function discoverPnpmWorkspacePackages(root) {
  const uiDir = path.join(root, "crates/ride-tauri/ui");
  const wsPath = path.join(uiDir, "pnpm-workspace.yaml");
  if (!fs.existsSync(wsPath)) return [];
  const raw = fs.readFileSync(wsPath, "utf8");
  const patterns = [];
  let inPackages = false;
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    if (/^packages\s*:/.test(trimmed)) {
      inPackages = true;
      continue;
    }
    if (inPackages) {
      const m = /^-\s*['"]?([^'"]+)['"]?$/.exec(trimmed);
      if (m) patterns.push(m[1]);
      else inPackages = false;
    }
  }
  const found = new Set(["crates/ride-tauri/ui/package.json"]);
  for (const pat of patterns) {
    if (pat.endsWith("/*")) {
      const parentAbs = path.resolve(uiDir, pat.slice(0, -2));
      if (!fs.existsSync(parentAbs)) continue;
      for (const ent of fs.readdirSync(parentAbs, { withFileTypes: true })) {
        if (!ent.isDirectory()) continue;
        const pkgAbs = path.join(parentAbs, ent.name, "package.json");
        if (fs.existsSync(pkgAbs)) {
          found.add(path.relative(root, pkgAbs).split(path.sep).join("/"));
        }
      }
    } else {
      const pkgAbs = path.resolve(uiDir, pat, "package.json");
      if (fs.existsSync(pkgAbs)) {
        found.add(path.relative(root, pkgAbs).split(path.sep).join("/"));
      }
    }
  }
  return [...found].sort();
}

function evaluateLockstep(root) {
  const { expectedProtocol, expectedVersion, workspaceLocalDeps, manifests } =
    readAllManifests(root);
  const errors = [];

  if (!parseSemver(expectedVersion)) {
    errors.push(`Cargo.toml: invalid SemVer "[workspace.package] version = ${expectedVersion}"`);
  }

  const expectedExact = `=${expectedVersion}`;
  const localDepMap = new Map(workspaceLocalDeps.map((d) => [d.name, d]));
  for (const requiredDep of WORKSPACE_LOCAL_DEPS) {
    if (!localDepMap.has(requiredDep)) {
      errors.push(
        `Cargo.toml: [workspace.dependencies] is missing local crate "${requiredDep}"`,
      );
    }
  }
  for (const dep of workspaceLocalDeps) {
    if (dep.version !== expectedExact) {
      errors.push(
        `Cargo.toml: [workspace.dependencies].${dep.name} expected version "${expectedExact}", found ${dep.version ? `"${dep.version}"` : "none"}`,
      );
    }
  }

  const registeredJsonPaths = new Set(JSON_PACKAGE_PATHS);
  for (const relPkg of discoverPnpmWorkspacePackages(root)) {
    if (!registeredJsonPaths.has(relPkg)) {
      errors.push(
        `${relPkg}: workspace package is missing from JSON_PACKAGE_PATHS in scripts/version.mjs`,
      );
    }
  }

  for (const m of manifests) {
    if (m.version !== expectedVersion) {
      errors.push(`${m.path}: expected version ${expectedVersion}, found ${m.version}`);
    }
    if (m.kind === "module" && m.protocol !== expectedProtocol) {
      errors.push(
        `${m.path}: expected protocol ${expectedProtocol} (from ${PROTOCOL_SOURCE_PATH}), found ${m.protocol}`
      );
    }
    if (m.kind === "module") {
      const fullData = JSON.parse(fs.readFileSync(path.join(root, m.path), "utf8"));
      if (Array.isArray(fullData.packages)) {
        for (const dep of fullData.packages) {
          if (
            dep &&
            typeof dep.package === "string" &&
            dep.package.startsWith("ghcr.io/sheason2019/ride-std") &&
            dep.version !== expectedVersion
          ) {
            errors.push(
              `${m.path}: packages[${dep.package}] expected version ${expectedVersion}, found ${dep.version}`
            );
          }
        }
      }
    }
  }

  return {
    ok: errors.length === 0,
    expectedVersion,
    expectedProtocol,
    manifestCount: manifests.length,
    errors,
  };
}

function cmdCheck(root) {
  const result = evaluateLockstep(root);
  if (!result.ok) {
    for (const err of result.errors) {
      console.error(err);
    }
    console.error(`Run: node scripts/version.mjs set ${result.expectedVersion}`);
    process.exit(1);
  }
  console.log(
    `version lockstep ok: ${result.expectedVersion} (protocol ${result.expectedProtocol}, ${result.manifestCount} manifests)`
  );
}

function extractTagVersion(tagName) {
  let m = tagName.match(/^v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$/);
  if (m && parseSemver(m[1])) return m[1];
  m = tagName.match(/^ride-std(?:-[a-z0-9-]+)?-v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$/);
  if (m && parseSemver(m[1])) return m[1];
  return null;
}

function collectRemoteTags(root, offline) {
  const parseTagsFromLines = (lines) => {
    const entries = [];
    for (const line of lines) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      const parts = trimmed.split(/\s+/);
      const refOrTag = parts.length > 1 ? parts[1] : parts[0];
      const tag = refOrTag.replace(/^refs\/tags\//, "");
      const ver = extractTagVersion(tag);
      if (ver) entries.push({ tag, version: ver, prerelease: Boolean(parseSemver(ver).prerelease.length) });
    }
    return entries;
  };

  if (!offline) {
    try {
      const out = execFileSync("git", ["ls-remote", "--tags", "--refs", "origin"], {
        cwd: root,
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
      return { source: "origin", tags: parseTagsFromLines(out.split(/\r?\n/)) };
    } catch {
      // Fall back to local tags when offline or remote unreachable.
    }
  }

  try {
    const out = execFileSync("git", ["tag", "-l"], {
      cwd: root,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { source: "local-fallback", tags: parseTagsFromLines(out.split(/\r?\n/)) };
  } catch {
    return { source: "unavailable", tags: [] };
  }
}

function readOriginMainVersion(root) {
  try {
    const toml = execFileSync("git", ["show", "origin/main:Cargo.toml"], {
      cwd: root,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return parseWorkspacePackageVersion(toml)?.version ?? null;
  } catch {
    return null;
  }
}

function maxBySemver(items) {
  if (items.length === 0) return null;
  let best = items[0];
  for (let i = 1; i < items.length; i++) {
    if (compareSemver(items[i].version, best.version) > 0) {
      best = items[i];
    }
  }
  return best;
}

function computeNextDev(verStr) {
  const p = parseSemver(verStr);
  if (!p) return null;
  if (p.prerelease.length === 0) {
    return `${p.major}.${p.minor}.${p.patch + 1}-dev.0`;
  }
  const parts = [...p.prerelease];
  const last = parts[parts.length - 1];
  if (/^\d+$/.test(last)) {
    parts[parts.length - 1] = String(Number(last) + 1);
  } else {
    parts.push("1");
  }
  return `${p.major}.${p.minor}.${p.patch}-${parts.join(".")}`;
}

function computePromoteStable(verStr) {
  const p = parseSemver(verStr);
  if (!p) return null;
  if (p.prerelease.length > 0) {
    return `${p.major}.${p.minor}.${p.patch}`;
  }
  return `${p.major}.${p.minor}.${p.patch + 1}`;
}

function cmdStatus(root, { offline, json }) {
  const lockstep = evaluateLockstep(root);
  const originMainVersion = readOriginMainVersion(root);
  const { source: tagSource, tags } = collectRemoteTags(root, offline);

  const latestStable = maxBySemver(tags.filter((t) => !t.prerelease));
  const latestPrerelease = maxBySemver(tags.filter((t) => t.prerelease));
  const remoteAnchor = maxBySemver(tags);

  let verdict = "NO_REMOTE_TAGS";
  let recommendation = `keep ${lockstep.expectedVersion} (no release tags found; confirm explicitly before bumping)`;
  let candidateBase = lockstep.expectedVersion;

  if (remoteAnchor && parseSemver(lockstep.expectedVersion)) {
    const cmp = compareSemver(lockstep.expectedVersion, remoteAnchor.version);
    if (cmp > 0) {
      verdict = "AHEAD_OF_REMOTE";
      recommendation = `keep ${lockstep.expectedVersion} (do NOT bump on routine local merge — already ahead of remote tag ${remoteAnchor.tag})`;
      candidateBase = lockstep.expectedVersion;
    } else {
      verdict = "AT_OR_BEHIND_REMOTE";
      candidateBase = cmp < 0 ? remoteAnchor.version : lockstep.expectedVersion;
      recommendation = `bump before starting/merging a new unreleased cycle (at or behind remote tag ${remoteAnchor.tag})`;
    }
  }

  const nextDev = computeNextDev(candidateBase);
  const promoteStable = computePromoteStable(candidateBase);

  const report = {
    localVersion: lockstep.expectedVersion,
    protocol: lockstep.expectedProtocol,
    lockstepOk: lockstep.ok,
    lockstepErrors: lockstep.errors,
    originMainVersion,
    tagSource,
    latestStableTag: latestStable ? `${latestStable.tag} (${latestStable.version})` : null,
    latestPrereleaseTag: latestPrerelease
      ? `${latestPrerelease.tag} (${latestPrerelease.version})`
      : null,
    remoteAnchor: remoteAnchor ? `${remoteAnchor.tag} (${remoteAnchor.version})` : null,
    verdict,
    recommendation,
    candidates: {
      nextDev,
      promoteStable,
    },
  };

  if (json) {
    console.log(JSON.stringify(report, null, 2));
    if (!lockstep.ok) process.exit(1);
    return;
  }

  console.log(`local version   : ${report.localVersion} (protocol ${report.protocol})`);
  console.log(`lockstep        : ${report.lockstepOk ? `ok (${lockstep.manifestCount} manifests)` : "DRIFT DETECTED"}`);
  if (!report.lockstepOk) {
    for (const err of report.lockstepErrors) console.log(`  ! ${err}`);
  }
  console.log(`origin/main     : ${report.originMainVersion ?? "unavailable"}`);
  console.log(`tag source      : ${report.tagSource}`);
  console.log(`latest stable   : ${report.latestStableTag ?? "none"}`);
  console.log(`latest pre      : ${report.latestPrereleaseTag ?? "none"}`);
  console.log(`remote anchor   : ${report.remoteAnchor ?? "none"}`);
  console.log(`verdict         : ${report.verdict}`);
  console.log(`recommendation  : ${report.recommendation}`);
  console.log(`if user bumps   : next_dev=${nextDev}, promote_stable=${promoteStable}`);

  if (!lockstep.ok) process.exit(1);
}

function writeWorkspacePackageVersion(root, nextVersion) {
  const cargoPath = path.join(root, "Cargo.toml");
  const raw = fs.readFileSync(cargoPath, "utf8");
  const parsed = parseWorkspacePackageVersion(raw);
  if (!parsed) {
    throw new Error("Could not locate [workspace.package] version in Cargo.toml");
  }
  const localDeps = parseWorkspaceLocalDeps(raw);
  const eol = raw.includes("\r\n") ? "\r\n" : "\n";
  const lines = raw.split(/\r?\n/);
  lines[parsed.lineIndex] = `${parsed.prefix}"${nextVersion}"${parsed.suffix}`;
  for (const dep of localDeps) {
    if (!dep.version) {
      throw new Error(`Missing version field on [workspace.dependencies].${dep.name} in Cargo.toml`);
    }
    lines[dep.lineIndex] = lines[dep.lineIndex].replace(
      /(\bversion\s*=\s*")([^"]+)(")/,
      `$1=${nextVersion}$3`,
    );
  }
  fs.writeFileSync(cargoPath, lines.join(eol));
}

function writeJsonVersion(absPath, nextVersion) {
  const raw = fs.readFileSync(absPath, "utf8");
  const data = JSON.parse(raw);
  if (typeof data.version !== "string") {
    throw new Error(`Missing string "version" field in ${absPath}`);
  }
  data.version = nextVersion;
  if (data.asyncapi && typeof data.asyncapi === "object" && data.asyncapi.info && typeof data.asyncapi.info === "object") {
    data.asyncapi.info.version = nextVersion;
  }
  if (Array.isArray(data.packages)) {
    for (const dep of data.packages) {
      if (dep && typeof dep.package === "string" && dep.package.startsWith("ghcr.io/sheason2019/ride-std")) {
        dep.version = nextVersion;
      }
    }
  }
  const trailingNewline = raw.endsWith("\n") ? "\n" : "";
  fs.writeFileSync(absPath, `${JSON.stringify(data, null, 2)}${trailingNewline}`);
}

function cmdSet(root, nextVersion) {
  if (!nextVersion || !parseSemver(nextVersion)) {
    console.error(`Invalid SemVer: "${nextVersion ?? ""}"`);
    console.error("Usage: node scripts/version.mjs set <semver>");
    process.exit(1);
  }

  writeWorkspacePackageVersion(root, nextVersion);
  for (const relPath of [...JSON_PACKAGE_PATHS, ...MODULE_MANIFEST_PATHS]) {
    writeJsonVersion(path.join(root, relPath), nextVersion);
  }

  execFileSync("cargo", ["metadata", "--format-version", "1"], {
    cwd: root,
    stdio: ["ignore", "ignore", "pipe"],
  });

  const verify = evaluateLockstep(root);
  if (!verify.ok) {
    for (const err of verify.errors) console.error(err);
    process.exit(1);
  }

  console.log(
    `updated ${verify.manifestCount} manifests + Cargo.lock to ${verify.expectedVersion} (protocol ${verify.expectedProtocol} untouched)`
  );
}

const { positionals, values } = parseArgs({
  args: process.argv.slice(2),
  options: {
    offline: { type: "boolean", default: false },
    json: { type: "boolean", default: false },
    help: { type: "boolean", short: "h", default: false },
  },
  allowPositionals: true,
});

const subcmd = positionals[0];
const root = repoRoot();

if (values.help || !subcmd) {
  console.log("Usage:");
  console.log("  node scripts/version.mjs check");
  console.log("  node scripts/version.mjs status [--offline] [--json]");
  console.log("  node scripts/version.mjs set <semver>");
  process.exit(values.help ? 0 : 1);
}

if (subcmd === "check") {
  cmdCheck(root);
} else if (subcmd === "status") {
  cmdStatus(root, { offline: values.offline, json: values.json });
} else if (subcmd === "set") {
  cmdSet(root, positionals[1]);
} else {
  console.error(`Unknown subcommand: ${subcmd}`);
  process.exit(1);
}
