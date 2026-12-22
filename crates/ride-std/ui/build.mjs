#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createSharedDepsPlugin } from './vite.shared.mjs';

const uiDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(uiDir, '../../..');
const uiRequire = createRequire(path.join(uiDir, 'package.json'));

function importFromUi(pkg) {
  return import(pathToFileURL(uiRequire.resolve(pkg)).href);
}

const { build } = await importFromUi('vite');
const { default: react } = await importFromUi('@vitejs/plugin-react');
const { default: tailwindcss } = await importFromUi('@tailwindcss/vite');

const ALL_TARGETS = ['chat'];

function parseOnlyTargets(argv) {
  const idx = argv.indexOf('--only');
  if (idx === -1) return ALL_TARGETS;
  const raw = argv[idx + 1] ?? '';
  const selected = raw
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  if (selected.length === 0) {
    throw new Error(`--only requires at least one target: ${ALL_TARGETS.join(', ')}`);
  }
  for (const name of selected) {
    if (!ALL_TARGETS.includes(name)) {
      throw new Error(`Unknown --only target "${name}" (expected one of: ${ALL_TARGETS.join(', ')})`);
    }
  }
  return [...new Set(selected)];
}

const targets = parseOnlyTargets(process.argv.slice(2));

for (const name of targets) {
  const entryDir = path.join(uiDir, 'entries', name);
  const outDir = path.join(uiDir, 'dist', name);
  console.log(`[ride-std/ui] building ${name} -> ${path.relative(repoRoot, outDir)}`);

  await build({
    root: entryDir,
    base: './',
    clearScreen: false,
    logLevel: 'warn',
    plugins: [createSharedDepsPlugin(uiDir), react(), tailwindcss()],
    build: {
      outDir,
      emptyOutDir: true,
      target: 'es2022',
      // The L2 sandbox CSP is `connect-src 'none'`; Vite's modulepreload
      // polyfill fetches preloads and trips that policy on every load.
      modulePreload: { polyfill: false },
    },
  });

  const indexHtml = path.join(outDir, 'index.html');
  if (!fs.existsSync(indexHtml)) {
    throw new Error(`Missing built entry ${indexHtml}`);
  }
}

console.log('[ride-std/ui] all L2 module UIs built cleanly.');
