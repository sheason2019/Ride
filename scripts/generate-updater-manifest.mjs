#!/usr/bin/env node
/**
 * Generate Tauri v2 + Android unified updater manifest (latest.json) and
 * monotonically update stable.json / beta.json channel manifests.
 *
 * Usage:
 *   node scripts/generate-updater-manifest.mjs \
 *     --dist dist \
 *     --tag v0.1.2-rc.3 \
 *     --repo sheason2019/Ride \
 *     --pub-date 2026-12-29T14:00:00Z \
 *     --notes-file /tmp/release-notes.md \
 *     --out dist/latest.json \
 *     [--channels-dir /tmp/updater-channels] \
 *     [--require-desktop-signatures]
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const SEMVER_RE =
  /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?$/;

export function parseSemver(raw) {
  const m = SEMVER_RE.exec(String(raw ?? "").trim());
  if (!m) return null;
  const prerelease = m[4] ? m[4].split(".") : [];
  return {
    normalized: `${m[1]}.${m[2]}.${m[3]}${m[4] ? `-${m[4]}` : ""}`,
    major: Number(m[1]),
    minor: Number(m[2]),
    patch: Number(m[3]),
    prerelease,
    isPrerelease: prerelease.length > 0,
  };
}

export function compareSemver(aRaw, bRaw) {
  const a = parseSemver(aRaw);
  const b = parseSemver(bRaw);
  if (!a || !b) {
    throw new Error(`Invalid SemVer comparison: "${aRaw}" vs "${bRaw}"`);
  }
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;

  if (a.prerelease.length === 0 && b.prerelease.length === 0) return 0;
  if (a.prerelease.length === 0) return 1;
  if (b.prerelease.length === 0) return -1;

  const len = Math.min(a.prerelease.length, b.prerelease.length);
  for (let i = 0; i < len; i++) {
    const ai = a.prerelease[i];
    const bi = b.prerelease[i];
    if (ai === bi) continue;
    const aNum = /^\d+$/.test(ai);
    const bNum = /^\d+$/.test(bi);
    if (aNum && bNum) return Number(ai) - Number(bi);
    if (aNum) return -1;
    if (bNum) return 1;
    return ai < bi ? -1 : 1;
  }
  return a.prerelease.length - b.prerelease.length;
}

function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

function assetDownloadUrl(repo, tag, filename) {
  return `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(filename)}`;
}

function findSignedArtifact(distDir, files, predicate, requireSig, label) {
  const match = files.find(predicate);
  if (!match) return null;
  const sigName = `${match}.sig`;
  if (!files.includes(sigName)) {
    if (requireSig) {
      throw new Error(`Missing updater signature file "${sigName}" for ${label} (${match})`);
    }
    return null;
  }
  const signature = fs.readFileSync(path.join(distDir, sigName), "utf8").trim();
  if (!signature) {
    throw new Error(`Empty updater signature file "${sigName}" for ${label}`);
  }
  return { filename: match, signature };
}

export function buildUpdaterManifest({
  distDir,
  tag,
  repo,
  pubDate = new Date().toISOString(),
  notes = "",
  requireDesktopSignatures = false,
}) {
  const parsed = parseSemver(tag);
  if (!parsed) {
    throw new Error(`Release tag "${tag}" is not valid SemVer`);
  }

  const files = fs
    .readdirSync(distDir)
    .filter((name) => fs.statSync(path.join(distDir, name)).isFile())
    .sort();

  const platforms = {};

  const macos = findSignedArtifact(
    distDir,
    files,
    (f) => f.endsWith(".app.tar.gz"),
    requireDesktopSignatures,
    "darwin-aarch64",
  );
  if (macos) {
    platforms["darwin-aarch64"] = {
      signature: macos.signature,
      url: assetDownloadUrl(repo, tag, macos.filename),
    };
  }

  const windows = findSignedArtifact(
    distDir,
    files,
    (f) => f.endsWith("-setup.exe"),
    requireDesktopSignatures,
    "windows-x86_64",
  );
  if (windows) {
    platforms["windows-x86_64"] = {
      signature: windows.signature,
      url: assetDownloadUrl(repo, tag, windows.filename),
    };
  }

  const linux = findSignedArtifact(
    distDir,
    files,
    (f) => f.endsWith(".AppImage"),
    requireDesktopSignatures,
    "linux-x86_64",
  );
  if (linux) {
    platforms["linux-x86_64"] = {
      signature: linux.signature,
      url: assetDownloadUrl(repo, tag, linux.filename),
    };
  }

  const androidApk =
    files.find((f) => f.endsWith("-android-arm64.apk")) ??
    files.find((f) => f.endsWith(".apk") && !f.endsWith("-debugsigned.apk"));
  if (androidApk) {
    platforms["android-aarch64"] = {
      signature: "",
      url: assetDownloadUrl(repo, tag, androidApk),
      sha256: sha256File(path.join(distDir, androidApk)),
    };
  }

  return {
    version: parsed.normalized,
    notes: String(notes ?? "").trim(),
    pub_date: pubDate,
    platforms,
  };
}

function readExistingVersion(manifestPath) {
  if (!fs.existsSync(manifestPath)) return null;
  let data;
  try {
    data = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  } catch (err) {
    throw new Error(`Corrupted existing channel manifest "${manifestPath}": ${err.message}`);
  }
  if (typeof data?.version !== "string" || !parseSemver(data.version)) {
    throw new Error(
      `Existing channel manifest "${manifestPath}" is missing a valid SemVer "version" field`,
    );
  }
  return data.version;
}

export function updateChannelManifests({ channelsDir, manifest }) {
  fs.mkdirSync(channelsDir, { recursive: true });
  const parsed = parseSemver(manifest.version);
  if (!parsed) {
    throw new Error(`Invalid manifest version "${manifest.version}"`);
  }

  const updated = [];
  const targets = parsed.isPrerelease ? ["beta"] : ["stable", "beta"];
  for (const channel of targets) {
    const targetPath = path.join(channelsDir, `${channel}.json`);
    const existing = readExistingVersion(targetPath);
    if (existing && compareSemver(manifest.version, existing) < 0) {
      continue;
    }
    fs.writeFileSync(targetPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");
    updated.push(channel);
  }
  return updated;
}

function main() {
  const { values } = parseArgs({
    options: {
      dist: { type: "string" },
      tag: { type: "string" },
      repo: { type: "string" },
      "pub-date": { type: "string" },
      "notes-file": { type: "string" },
      out: { type: "string" },
      "channels-dir": { type: "string" },
      "require-desktop-signatures": { type: "boolean", default: false },
    },
  });

  if (!values.dist || !values.tag || !values.repo || !values.out) {
    console.error(
      "Usage: generate-updater-manifest.mjs --dist <dir> --tag <tag> --repo <owner/repo> --out <file> [--pub-date <iso>] [--notes-file <file>] [--channels-dir <dir>] [--require-desktop-signatures]",
    );
    process.exit(2);
  }

  const notes =
    values["notes-file"] && fs.existsSync(values["notes-file"])
      ? fs.readFileSync(values["notes-file"], "utf8")
      : "";

  const manifest = buildUpdaterManifest({
    distDir: values.dist,
    tag: values.tag,
    repo: values.repo,
    pubDate: values["pub-date"] || new Date().toISOString(),
    notes,
    requireDesktopSignatures: Boolean(values["require-desktop-signatures"]),
  });

  fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
  fs.writeFileSync(values.out, JSON.stringify(manifest, null, 2) + "\n", "utf8");

  let updatedChannels = [];
  if (values["channels-dir"]) {
    updatedChannels = updateChannelManifests({
      channelsDir: values["channels-dir"],
      manifest,
    });
  }

  console.log(
    JSON.stringify(
      {
        version: manifest.version,
        platforms: Object.keys(manifest.platforms),
        updated_channels: updatedChannels,
      },
      null,
      2,
    ),
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main();
}
