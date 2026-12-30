#!/usr/bin/env node
/**
 * Generate the Tauri v2 + Android unified updater manifest (latest.json)
 * attached directly to each GitHub Release.
 *
 * Usage:
 *   node scripts/generate-updater-manifest.mjs \
 *     --dist dist \
 *     --tag v0.1.2-rc.3 \
 *     --repo-url https://github.com/sheason2019/Ride \
 *     --pub-date 2026-12-29T14:00:00Z \
 *     --notes-file /tmp/release-notes.md \
 *     --out dist/latest.json \
 *     [--require-desktop-signatures]
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const SEMVER_RE =
  /^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?$/;

export function normalizeSemverTag(raw) {
  const m = SEMVER_RE.exec(String(raw ?? "").trim());
  if (!m) return null;
  return `${m[1]}.${m[2]}.${m[3]}${m[4] ? `-${m[4]}` : ""}`;
}

function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

function assetDownloadUrl(repoUrl, tag, filename) {
  const base = String(repoUrl)
    .trim()
    .replace(/\/+$/, "")
    .replace(/\.git$/, "");
  if (!/^https:\/\/.+/.test(base)) {
    throw new Error(`Invalid repository URL "${repoUrl}" (must use https://)`);
  }
  return `${base}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(filename)}`;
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
  repoUrl,
  pubDate = new Date().toISOString(),
  notes = "",
  requireDesktopSignatures = false,
}) {
  const version = normalizeSemverTag(tag);
  if (!version) {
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
      url: assetDownloadUrl(repoUrl, tag, macos.filename),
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
      url: assetDownloadUrl(repoUrl, tag, windows.filename),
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
      url: assetDownloadUrl(repoUrl, tag, linux.filename),
    };
  }

  const androidApk =
    files.find((f) => f.endsWith("-android-arm64.apk")) ??
    files.find((f) => f.endsWith(".apk") && !f.endsWith("-debugsigned.apk"));
  if (androidApk) {
    platforms["android-aarch64"] = {
      signature: "",
      url: assetDownloadUrl(repoUrl, tag, androidApk),
      sha256: sha256File(path.join(distDir, androidApk)),
    };
  }

  return {
    version,
    notes: String(notes ?? "").trim(),
    pub_date: pubDate,
    platforms,
  };
}

function main() {
  const { values } = parseArgs({
    options: {
      dist: { type: "string" },
      tag: { type: "string" },
      "repo-url": { type: "string" },
      "pub-date": { type: "string" },
      "notes-file": { type: "string" },
      out: { type: "string" },
      "require-desktop-signatures": { type: "boolean", default: false },
    },
  });

  if (!values.dist || !values.tag || !values["repo-url"] || !values.out) {
    console.error(
      "Usage: generate-updater-manifest.mjs --dist <dir> --tag <tag> --repo-url <https://host/owner/repo> --out <file> [--pub-date <iso>] [--notes-file <file>] [--require-desktop-signatures]",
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
    repoUrl: values["repo-url"],
    pubDate: values["pub-date"] || new Date().toISOString(),
    notes,
    requireDesktopSignatures: Boolean(values["require-desktop-signatures"]),
  });

  fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
  fs.writeFileSync(values.out, JSON.stringify(manifest, null, 2) + "\n", "utf8");

  console.log(
    JSON.stringify(
      {
        version: manifest.version,
        platforms: Object.keys(manifest.platforms),
      },
      null,
      2,
    ),
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main();
}
