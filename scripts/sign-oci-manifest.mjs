#!/usr/bin/env node
/**
 * Generate or verify a `RideBundleSignature` JSON document (`application/vnd.ride.signature.v1+json`)
 * over an OCI manifest digest (`sha256:<64hex>`) using Ed25519 via Node.js `node:crypto`.
 */

import { createPrivateKey, createPublicKey, sign, verify } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const ED25519_PKCS8_PREFIX = Buffer.from("302e020100300506032b657004220420", "hex");
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function decodeKeyBytes(raw, expectedLen) {
  const trimmed = raw.trim().replace(/^ed25519:/, "");
  if (/^[0-9a-fA-F]+$/.test(trimmed) && trimmed.length === expectedLen * 2) {
    return Buffer.from(trimmed, "hex");
  }
  const buf = Buffer.from(trimmed, "base64");
  if (buf.length === expectedLen) {
    return buf;
  }
  if (expectedLen === 32 && buf.length === 64) {
    return buf.subarray(0, 32);
  }
  throw new Error(`invalid key material: expected ${expectedLen} bytes`);
}

function parsePrivateKey(raw) {
  const trimmed = raw.trim();
  if (trimmed.includes("-----BEGIN ")) {
    return createPrivateKey(trimmed);
  }
  const seed = decodeKeyBytes(trimmed, 32);
  return createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, seed]),
    format: "der",
    type: "pkcs8",
  });
}

function parsePublicKey(raw) {
  const trimmed = raw.trim();
  if (trimmed.includes("-----BEGIN ")) {
    return createPublicKey(trimmed);
  }
  const pub = decodeKeyBytes(trimmed, 32);
  return createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, pub]),
    format: "der",
    type: "spki",
  });
}

function main() {
  const { values } = parseArgs({
    options: {
      digest: { type: "string" },
      "key-id": { type: "string", default: process.env.RIDE_BUNDLE_SIGNING_KEY_ID || "ride-std-ci-2026" },
      key: { type: "string" },
      "key-file": { type: "string" },
      out: { type: "string" },
      verify: { type: "string" },
      "public-key": { type: "string" },
      "public-key-file": { type: "string" },
      help: { type: "boolean", short: "h", default: false },
    },
    strict: true,
    allowPositionals: false,
  });

  if (values.help) {
    process.stdout.write(
      "Usage: node scripts/sign-oci-manifest.mjs --digest sha256:<hex> [--key-id ID] [--key HEX|B64 | --key-file PATH] [--out PATH] | --verify SIG.json (--public-key HEX|B64 | --public-key-file PATH)\n",
    );
    return;
  }

  if (values.verify) {
    const payload = JSON.parse(fs.readFileSync(values.verify, "utf8"));
    const pubRaw = values["public-key-file"]
      ? fs.readFileSync(values["public-key-file"], "utf8")
      : (values["public-key"] ?? process.env.RIDE_BUNDLE_PUBLIC_KEY);
    if (!pubRaw) throw new Error("--public-key, --public-key-file, or RIDE_BUNDLE_PUBLIC_KEY is required with --verify");
    if (values.digest && payload.subject_digest !== values.digest) {
      throw new Error(`subject_digest mismatch: ${payload.subject_digest} !== ${values.digest}`);
    }
    const pubKey = parsePublicKey(pubRaw);
    const sigBytes = decodeKeyBytes(payload.signature, 64);
    const ok = verify(null, Buffer.from(payload.subject_digest, "utf8"), pubKey, sigBytes);
    if (!ok) {
      throw new Error("Ed25519 signature verification failed");
    }
    process.stdout.write(`verified ${payload.subject_digest} (key_id=${payload.key_id})\n`);
    return;
  }

  const digest = values.digest?.trim();
  if (!digest || !/^sha256:[0-9a-f]{64}$/.test(digest)) {
    throw new Error("--digest must be a valid sha256:<64hex> manifest digest");
  }
  const keyRaw = values["key-file"]
    ? fs.readFileSync(values["key-file"], "utf8")
    : (values.key ?? process.env.RIDE_BUNDLE_SIGNING_KEY);
  if (!keyRaw || !keyRaw.trim()) {
    throw new Error("--key, --key-file, or RIDE_BUNDLE_SIGNING_KEY is required");
  }
  const privateKey = parsePrivateKey(keyRaw);
  const sig = sign(null, Buffer.from(digest, "utf8"), privateKey);
  const payload = {
    subject_digest: digest,
    key_id: values["key-id"],
    signature: sig.toString("base64"),
  };
  const body = `${JSON.stringify(payload, null, 2)}\n`;
  if (values.out) {
    fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
    fs.writeFileSync(values.out, body, "utf8");
  } else {
    process.stdout.write(body);
  }
}

main();
