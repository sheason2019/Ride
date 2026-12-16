#!/usr/bin/env node
/**
 * Stage or package the ride-std bundle (bundle.json, *.wasm, and module ui/ assets)
 * as a deterministic OCI Image Layout v1.1 and .oci.tar.gz archive.
 * Pure Node.js ESM using built-in modules only.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { gzipSync } from "node:zlib";

const BUNDLE_CONFIGS = {
  "ride-std": {
    manifestPath: "crates/ride-std/bundle.json",
    description: "Ride standard pure agent, workspace, chat, and dispatch bundle",
    buildUi: true,
    uiSources: {
      "ride-std-chat": "crates/ride-std/ui/dist/chat",
      "ride-std-workspace": "crates/ride-std/ui/dist/workspace",
    },
  },
  "ride-std-ext": {
    manifestPath: "crates/ride-std-ext/bundle.json",
    description: "Ride optional extension bundle: persona, sources, time, and subagents",
    buildUi: false,
    uiSources: {
      "ride-std-ext-persona": "crates/ride-std-ext/ride-std-ext-persona/ui",
    },
  },
};

const OCI_MANIFEST_MEDIA_TYPE = "application/vnd.oci.image.manifest.v1+json";
const OCI_INDEX_MEDIA_TYPE = "application/vnd.oci.image.index.v1+json";
const RIDE_BUNDLE_ARTIFACT_TYPE = "application/vnd.ride.bundle.v1";
const RIDE_BUNDLE_CONFIG_MEDIA_TYPE = "application/vnd.ride.bundle.config.v1+json";
const RIDE_WASM_MEDIA_TYPE = "application/wasm";
const RIDE_ASSETS_LAYER_MEDIA_TYPE = "application/vnd.ride.assets.v1.tar+gzip";

function buildModuleUis(root, onlyUi = "") {
  const buildScript = path.join(root, "crates/ride-std/ui/build.mjs");
  if (!fs.existsSync(buildScript)) return;
  const args = [buildScript];
  if (onlyUi) {
    args.push("--only", onlyUi);
  }
  execFileSync(process.execPath, args, {
    cwd: root,
    stdio: "inherit",
  });
}

function sha256Hex(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function walkFilesSorted(dir) {
  const results = [];
  function walk(current) {
    const entries = fs.readdirSync(current, { withFileTypes: true });
    for (const entry of entries) {
      const fullPath = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (entry.isFile()) {
        results.push(fullPath);
      }
    }
  }
  walk(dir);
  results.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  return results;
}

function collectModuleUiPackages(root, manifest, bundleCfg) {
  const packages = [];
  const allFiles = [];
  for (const mod of manifest.modules ?? []) {
    if (!mod.assets) continue;
    const modName = mod.name;
    const relSource =
      bundleCfg.uiSources[modName] ?? path.join(path.dirname(bundleCfg.manifestPath), modName, "ui");
    const srcDir = path.resolve(root, relSource);
    let stat;
    try {
      stat = fs.statSync(srcDir);
    } catch {
      stat = null;
    }
    if (!stat || !stat.isDirectory()) {
      throw new Error(`missing assets directory for ${modName}: ${srcDir}`);
    }
    const assetsRel = String(mod.assets).replace(/^\/+|\/+$/g, "");
    const modFiles = [];
    for (const filePath of walkFilesSorted(srcDir)) {
      const rel = path.relative(srcDir, filePath).split(path.sep).join("/");
      const arcname = `${assetsRel}/${rel}`;
      modFiles.push({ rel, src: filePath, data: fs.readFileSync(filePath) });
      allFiles.push({ src: filePath, arcname });
    }
    modFiles.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
    packages.push({
      moduleName: modName,
      assetsPrefix: assetsRel,
      files: modFiles,
    });
  }
  return { packages, allFiles };
}

function splitUstarPath(relPath) {
  const bytes = Buffer.from(relPath, "utf8");
  if (bytes.length <= 100) {
    return { name: bytes, prefix: Buffer.alloc(0) };
  }
  const slashIdx = relPath.indexOf("/", Math.max(0, relPath.length - 101));
  if (slashIdx > 0) {
    const prefixStr = relPath.slice(0, slashIdx);
    const nameStr = relPath.slice(slashIdx + 1);
    const prefix = Buffer.from(prefixStr, "utf8");
    const name = Buffer.from(nameStr, "utf8");
    if (prefix.length <= 155 && name.length <= 100) {
      return { name, prefix };
    }
  }
  throw new Error(`tar entry path exceeds POSIX USTAR limits: ${relPath}`);
}

function buildDeterministicTar(entries) {
  const sorted = [...entries].sort((a, b) =>
    a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0,
  );
  const chunks = [];
  for (const { rel, data } of sorted) {
    const header = Buffer.alloc(512, 0);
    const { name, prefix } = splitUstarPath(rel);
    name.copy(header, 0);
    header.write("0000644\0", 100, "ascii");
    header.write("0000000\0", 108, "ascii");
    header.write("0000000\0", 116, "ascii");
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124, "ascii");
    header.write("00000000000\0", 136, "ascii");
    header.fill(0x20, 148, 156);
    header.write("0", 156, "ascii");
    header.write("ustar\0", 257, "ascii");
    header.write("00", 263, "ascii");
    prefix.copy(header, 345);

    let sum = 0;
    for (let i = 0; i < 512; i += 1) {
      sum += header[i];
    }
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, "ascii");
    chunks.push(header, data);
    const rem = data.length % 512;
    if (rem !== 0) {
      chunks.push(Buffer.alloc(512 - rem, 0));
    }
  }
  chunks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(chunks);
}

function buildDeterministicTarGz(entries) {
  const tarBuf = buildDeterministicTar(entries);
  const gz = gzipSync(tarBuf, { level: 9 });
  // Zero gzip MTIME[4..8] and fix OS byte[9] = 0x03 (Unix) for cross-host reproducibility.
  gz.writeUInt32LE(0, 4);
  gz[9] = 0x03;
  return gz;
}

function readManifest(root, bundleCfg) {
  const manifestPath = path.join(root, bundleCfg.manifestPath);
  const raw = fs.readFileSync(manifestPath);
  const manifest = JSON.parse(raw.toString("utf8"));
  return { manifestPath, raw, manifest };
}

function resolveWasmSource(wasmDir, wasmRel) {
  const flat = path.join(wasmDir, path.basename(wasmRel));
  const direct = path.join(wasmDir, wasmRel);
  const src = fs.existsSync(direct) ? direct : flat;
  let stat;
  try {
    stat = fs.statSync(src);
  } catch {
    stat = null;
  }
  if (!stat || !stat.isFile()) {
    throw new Error(`missing compiled wasm artifact: ${direct}`);
  }
  return src;
}

function collectWasmMetadata(wasmDir, manifest) {
  const byArcname = new Map();
  for (const mod of manifest.modules ?? []) {
    if (!mod.wasm) continue;
    const arcname = mod.wasm;
    const src = resolveWasmSource(wasmDir, arcname);
    const entry = byArcname.get(arcname) ?? {
      arcname,
      src,
      role: "module-wasm",
      modules: [],
    };
    if (!entry.modules.includes(mod.name)) entry.modules.push(mod.name);
    byArcname.set(arcname, entry);
  }
  return [...byArcname.values()];
}

function stageDir(root, targetDir, bundleCfg) {
  const { manifestPath, manifest } = readManifest(root, bundleCfg);
  fs.mkdirSync(targetDir, { recursive: true });
  for (const { arcname, src } of collectWasmMetadata(targetDir, manifest)) {
    const dest = path.join(targetDir, arcname);
    if (path.resolve(src) !== path.resolve(dest)) {
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(src, dest);
    }
  }
  fs.rmSync(path.join(targetDir, "ui"), { recursive: true, force: true });
  fs.copyFileSync(manifestPath, path.join(targetDir, "bundle.json"));
  const { allFiles } = collectModuleUiPackages(root, manifest, bundleCfg);
  for (const { src, arcname } of allFiles) {
    const dest = path.join(targetDir, arcname);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
}

function normalizeTag(rawTag, fallbackVersion, bundleName) {
  const trimmed = String(rawTag ?? "").trim();
  if (!trimmed || trimmed === "dev") return fallbackVersion;
  const prefix = `${bundleName}-v`;
  return trimmed.startsWith(prefix) ? trimmed.slice(prefix.length) : trimmed;
}

function packageOciRelease(
  root,
  wasmDir,
  distDir,
  gitSha,
  builtAt,
  repoUrl,
  emitOciTar,
  rawTag,
  bundleCfg,
  writeMetadata = true,
) {
  const { raw: configBytes, manifest } = readManifest(root, bundleCfg);
  const name = manifest.name;
  const version = manifest.version;
  const refName = normalizeTag(rawTag, version, name);
  const protocol = manifest.protocol;
  const dangerous = [
    ...new Set(
      (manifest.modules ?? []).flatMap((m) => m.permissions?.dangerous ?? []),
    ),
  ].sort();

  const layoutDir = path.join(distDir, `${name}.oci`);
  fs.rmSync(layoutDir, { recursive: true, force: true });
  const blobsDir = path.join(layoutDir, "blobs", "sha256");
  fs.mkdirSync(blobsDir, { recursive: true });

  const tarEntries = [];
  const seenBlobRels = new Set();
  const writeBlob = (bytes) => {
    const hex = sha256Hex(bytes);
    const rel = `blobs/sha256/${hex}`;
    fs.writeFileSync(path.join(blobsDir, hex), bytes);
    if (!seenBlobRels.has(rel)) {
      seenBlobRels.add(rel);
      tarEntries.push({ rel, data: bytes });
    }
    return { digest: `sha256:${hex}`, size: bytes.length };
  };

  const configDesc = writeBlob(configBytes);
  const layers = [];

  for (const wasm of collectWasmMetadata(wasmDir, manifest)) {
    const bytes = fs.readFileSync(wasm.src);
    const desc = writeBlob(bytes);
    layers.push({
      mediaType: RIDE_WASM_MEDIA_TYPE,
      digest: desc.digest,
      size: desc.size,
      annotations: {
        "org.opencontainers.image.title": wasm.arcname,
        "dev.ride.role": wasm.role,
        "dev.ride.modules": wasm.modules.join(","),
      },
    });
  }

  const { packages } = collectModuleUiPackages(root, manifest, bundleCfg);
  for (const pkg of packages) {
    const gzBytes = buildDeterministicTarGz(pkg.files);
    const desc = writeBlob(gzBytes);
    layers.push({
      mediaType: RIDE_ASSETS_LAYER_MEDIA_TYPE,
      digest: desc.digest,
      size: desc.size,
      annotations: {
        "org.opencontainers.image.title": `${pkg.assetsPrefix}.tar.gz`,
        "dev.ride.role": "module-assets",
        "dev.ride.modules": pkg.moduleName,
        "dev.ride.assets.prefix": pkg.assetsPrefix,
      },
    });
  }

  const manifestAnnotations = {
    "org.opencontainers.image.title": name,
    "org.opencontainers.image.description": bundleCfg.description,
    "org.opencontainers.image.version": version,
    "org.opencontainers.image.created": builtAt,
    "org.opencontainers.image.revision": gitSha,
    "org.opencontainers.image.licenses": "MIT OR Apache-2.0",
    "dev.ride.bundle.name": name,
    "dev.ride.bundle.essential": String(Boolean(manifest.essential)),
    "dev.ride.protocol": protocol,
    "dev.ride.permissions.dangerous": dangerous.join(","),
    "dev.ride.modules.count": String((manifest.modules ?? []).length),
  };
  if (repoUrl) {
    manifestAnnotations["org.opencontainers.image.source"] = repoUrl;
  }

  const ociManifest = {
    schemaVersion: 2,
    mediaType: OCI_MANIFEST_MEDIA_TYPE,
    artifactType: RIDE_BUNDLE_ARTIFACT_TYPE,
    config: {
      mediaType: RIDE_BUNDLE_CONFIG_MEDIA_TYPE,
      digest: configDesc.digest,
      size: configDesc.size,
      annotations: {
        "org.opencontainers.image.title": "bundle.json",
      },
    },
    layers,
    annotations: manifestAnnotations,
  };

  const manifestBytes = Buffer.from(
    `${JSON.stringify(ociManifest, null, 2)}\n`,
    "utf8",
  );
  const manifestDesc = writeBlob(manifestBytes);

  const ociLayoutBytes = Buffer.from(
    `${JSON.stringify({ imageLayoutVersion: "1.0.0" })}\n`,
    "utf8",
  );
  fs.writeFileSync(path.join(layoutDir, "oci-layout"), ociLayoutBytes);
  tarEntries.push({ rel: "oci-layout", data: ociLayoutBytes });

  const index = {
    schemaVersion: 2,
    mediaType: OCI_INDEX_MEDIA_TYPE,
    manifests: [
      {
        mediaType: OCI_MANIFEST_MEDIA_TYPE,
        digest: manifestDesc.digest,
        size: manifestDesc.size,
        annotations: {
          "org.opencontainers.image.ref.name": refName,
          "dev.ride.bundle.name": name,
          "dev.ride.protocol": protocol,
        },
      },
    ],
  };
  const indexBytes = Buffer.from(`${JSON.stringify(index, null, 2)}\n`, "utf8");
  fs.writeFileSync(path.join(layoutDir, "index.json"), indexBytes);
  tarEntries.push({ rel: "index.json", data: indexBytes });

  let tarPath = null;
  if (emitOciTar) {
    tarPath = path.join(distDir, `${name}-${refName}.oci.tar.gz`);
    fs.writeFileSync(tarPath, buildDeterministicTarGz(tarEntries));
  }
  const metadata = {
    name,
    version,
    protocol,
    refName,
    manifestDigest: manifestDesc.digest,
    layoutDir,
    tarPath,
  };
  if (writeMetadata) {
    fs.writeFileSync(
      path.join(distDir, `${name}-metadata.json`),
      `${JSON.stringify(metadata, null, 2)}\n`,
      "utf8",
    );
  }
  return metadata;
}

function assertDeterministicOutputs(firstDir, secondDir) {
  const firstFiles = walkFilesSorted(firstDir);
  const secondFiles = walkFilesSorted(secondDir);
  const relFirst = firstFiles.map((f) => path.relative(firstDir, f));
  const relSecond = secondFiles.map((f) => path.relative(secondDir, f));
  if (JSON.stringify(relFirst) !== JSON.stringify(relSecond)) {
    throw new Error(
      `determinism check failed: file lists differ (${relFirst.length} vs ${relSecond.length})`,
    );
  }
  for (let i = 0; i < firstFiles.length; i += 1) {
    const h1 = sha256Hex(fs.readFileSync(firstFiles[i]));
    const h2 = sha256Hex(fs.readFileSync(secondFiles[i]));
    if (h1 !== h2) {
      throw new Error(
        `determinism check failed for ${relFirst[i]}: ${h1} !== ${h2}`,
      );
    }
  }
}

function main() {
  const defaultBuiltAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      bundle: { type: "string", default: "ride-std" },
      "wasm-dir": { type: "string", default: "target/wasm32-wasip2/release" },
      "stage-only": { type: "boolean", default: false },
      "skip-ui-build": { type: "boolean", default: false },
      "dist-dir": { type: "string", default: "dist" },
      format: { type: "string", default: "oci" },
      "oci-tar": { type: "boolean", default: true },
      "no-oci-tar": { type: "boolean", default: false },
      "only-ui": { type: "string", default: "" },
      "verify-determinism": { type: "boolean", default: false },
      "repo-url": { type: "string", default: "" },
      tag: { type: "string", default: "dev" },
      "git-sha": { type: "string", default: "00000000" },
      "built-at": { type: "string", default: defaultBuiltAt },
      help: { type: "boolean", short: "h", default: false },
    },
    strict: true,
    allowPositionals: false,
  });

  if (values.help) {
    process.stdout.write(
      "Usage: node scripts/package-ride-std.mjs [--root PATH] [--bundle ride-std|ride-std-ext|all] [--wasm-dir PATH] [--stage-only] [--skip-ui-build] [--only-ui TARGETS] [--dist-dir PATH] [--format oci] [--oci-tar] [--no-oci-tar] [--verify-determinism] [--repo-url URL] [--tag TAG] [--git-sha SHA] [--built-at ISO]\n",
    );
    return;
  }

  if (values.format !== "oci") {
    throw new Error(`unsupported --format: ${values.format} (only \`oci\` is supported)`);
  }

  const bundleNames =
    values.bundle === "all" ? Object.keys(BUNDLE_CONFIGS) : [values.bundle];
  for (const name of bundleNames) {
    if (!BUNDLE_CONFIGS[name]) {
      throw new Error(`unsupported --bundle: ${name} (expected ride-std, ride-std-ext, or all)`);
    }
  }

  const root = path.resolve(values.root);
  if (!values["skip-ui-build"] && bundleNames.some((n) => BUNDLE_CONFIGS[n].buildUi)) {
    buildModuleUis(root, values["only-ui"]);
  }
  const wasmDir = path.resolve(root, values["wasm-dir"]);
  if (values["stage-only"]) {
    for (const name of bundleNames) {
      stageDir(root, wasmDir, BUNDLE_CONFIGS[name]);
    }
    return;
  }

  const distDir = path.resolve(root, values["dist-dir"]);
  const gitSha = String(values["git-sha"]).slice(0, 8);
  const emitOciTar = values["oci-tar"] && !values["no-oci-tar"];
  for (const name of bundleNames) {
    const bundleCfg = BUNDLE_CONFIGS[name];
    const first = packageOciRelease(
      root,
      wasmDir,
      distDir,
      gitSha,
      values["built-at"],
      values["repo-url"],
      emitOciTar,
      values.tag,
      bundleCfg,
      true,
    );
    if (values["verify-determinism"]) {
      const verifyDir = path.join(distDir, ".determinism-check");
      fs.rmSync(verifyDir, { recursive: true, force: true });
      try {
        const second = packageOciRelease(
          root,
          wasmDir,
          verifyDir,
          gitSha,
          values["built-at"],
          values["repo-url"],
          emitOciTar,
          values.tag,
          bundleCfg,
          true,
        );
        assertDeterministicOutputs(first.layoutDir, second.layoutDir);
        if (first.tarPath && second.tarPath) {
          const h1 = sha256Hex(fs.readFileSync(first.tarPath));
          const h2 = sha256Hex(fs.readFileSync(second.tarPath));
          if (h1 !== h2) {
            throw new Error(`determinism check failed for oci.tar.gz: ${h1} !== ${h2}`);
          }
        }
        process.stdout.write(
          `determinism verified (${name}): ${first.refName} (${first.manifestDigest})\n`,
        );
      } finally {
        fs.rmSync(verifyDir, { recursive: true, force: true });
      }
    }
  }
}

main();
