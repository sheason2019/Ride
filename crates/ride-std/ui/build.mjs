#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const uiDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(uiDir, '../../..');
const packagesDir = path.join(repoRoot, 'crates/ride-tauri/ui/packages');

const uiRequire = createRequire(path.join(uiDir, 'package.json'));
const anchorDirs = [
  uiDir,
  path.join(packagesDir, 'ui'),
  path.join(packagesDir, 'tokens'),
];

function importFromUi(pkg) {
  return import(pathToFileURL(uiRequire.resolve(pkg)).href);
}

const { build } = await importFromUi('vite');
const { default: react } = await importFromUi('@vitejs/plugin-react');
const { default: tailwindcss } = await importFromUi('@tailwindcss/vite');

function splitPackageSpecifier(source) {
  if (source.startsWith('@')) {
    const parts = source.split('/');
    if (parts.length < 2) return null;
    const pkgName = `${parts[0]}/${parts[1]}`;
    const subpath = parts.length > 2 ? `./${parts.slice(2).join('/')}` : '.';
    return { pkgName, subpath };
  }
  const idx = source.indexOf('/');
  if (idx === -1) return { pkgName: source, subpath: '.' };
  return { pkgName: source.slice(0, idx), subpath: `./${source.slice(idx + 1)}` };
}

function pickExportTarget(entry) {
  if (typeof entry === 'string') return entry;
  if (!entry || typeof entry !== 'object') return null;
  for (const key of ['browser', 'import', 'module', 'default']) {
    if (key in entry) {
      const hit = pickExportTarget(entry[key]);
      if (hit) return hit;
    }
  }
  return null;
}

function resolveFromBaseDir(baseDir, pkgName, subpath) {
  const pkgDir = path.join(baseDir, 'node_modules', pkgName);
  const pkgJsonPath = path.join(pkgDir, 'package.json');
  if (!fs.existsSync(pkgJsonPath)) return null;

  const pkg = JSON.parse(fs.readFileSync(pkgJsonPath, 'utf8'));
  let relTarget = null;
  if (pkg.exports && typeof pkg.exports === 'object') {
    if (subpath in pkg.exports) {
      relTarget = pickExportTarget(pkg.exports[subpath]);
    } else if (subpath === '.' && !('.' in pkg.exports)) {
      relTarget = pickExportTarget(pkg.exports);
    }
  }
  if (!relTarget && subpath === '.') {
    relTarget = pkg.module || pkg.main || 'index.js';
  }
  if (!relTarget && subpath !== '.') {
    relTarget = subpath;
  }
  if (!relTarget) return null;

  const candidates = [
    path.resolve(pkgDir, relTarget),
    path.resolve(pkgDir, `${relTarget}.js`),
    path.resolve(pkgDir, `${relTarget}.mjs`),
    path.resolve(pkgDir, relTarget, 'index.js'),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return fs.realpathSync(candidate);
    }
  }
  return null;
}

function resolvePackageEsm(source, importer) {
  const parsed = splitPackageSpecifier(source);
  if (!parsed) return null;
  const { pkgName, subpath } = parsed;

  // Dedupe react/react-dom/scheduler to a single canonical instance from uiDir.
  if (pkgName === 'react' || pkgName === 'react-dom' || pkgName === 'scheduler') {
    const hit = resolveFromBaseDir(uiDir, pkgName, subpath);
    if (hit) return hit;
  }

  // Let Vite's native resolver handle all other imports inside node_modules (e.g. #subpath imports, browser fields).
  if (importer && importer.includes('node_modules')) {
    return null;
  }

  for (const baseDir of anchorDirs) {
    const hit = resolveFromBaseDir(baseDir, pkgName, subpath);
    if (hit) return hit;
  }
  return null;
}

// Resolve workspace & @ride/std-ui npm dependencies cleanly.
function resolveSharedDepsPlugin() {
  return {
    name: 'ride-std-shared-deps',
    enforce: 'pre',
    resolveId(source, importer) {
      if (
        !source ||
        source.startsWith('.') ||
        source.startsWith('/') ||
        source.startsWith('\0') ||
        source.startsWith('virtual:') ||
        source.startsWith('node:') ||
        source.startsWith('vite/') ||
        source.startsWith('#')
      ) {
        return null;
      }
      if (source === '@ride/sdk') {
        return path.join(packagesDir, 'sdk/src/index.ts');
      }
      if (source === '@ride/ui') {
        return path.join(packagesDir, 'ui/src/index.ts');
      }
      if (source === '@ride/ui/styles.css') {
        return path.join(packagesDir, 'ui/src/styles/ui.css');
      }
      if (source === '@ride/tokens') {
        return path.join(packagesDir, 'tokens/src/index.ts');
      }
      if (source === '@ride/tokens/tailwind.css') {
        return path.join(packagesDir, 'tokens/src/tailwind.css');
      }
      if (source === '@ride/tokens/tokens.css') {
        return path.join(packagesDir, 'tokens/src/tokens.css');
      }
      if (source === '@ride/tokens/glass.css') {
        return path.join(packagesDir, 'tokens/src/glass.css');
      }
      if (source === '@ride/tokens/motion.css') {
        return path.join(packagesDir, 'tokens/src/motion.css');
      }

      const esmHit = resolvePackageEsm(source, importer);
      if (esmHit) return esmHit;

      if (importer && importer.includes('node_modules')) {
        return null;
      }

      if (importer && !importer.startsWith('\0')) {
        try {
          return createRequire(importer).resolve(source);
        } catch {
          // fall through
        }
      }
      try {
        return uiRequire.resolve(source);
      } catch {
        return null;
      }
    },
  };
}

const ALL_TARGETS = ['chat', 'provider', 'dispatch'];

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
    plugins: [resolveSharedDepsPlugin(), react(), tailwindcss()],
    build: {
      outDir,
      emptyOutDir: true,
      target: 'es2022',
      // The L2 sandbox CSP is `connect-src 'none'`; Vite's modulepreload
      // polyfill fetches preloads and trips that policy on every load.
      // Modern target WebViews support native modulepreload, and older
      // ones gracefully fall back to normal ESM loading without tripping
      // `connect-src 'none'`, so the polyfill is dead weight either way.
      modulePreload: { polyfill: false },
      rollupOptions: {
        output: {
          manualChunks(id) {
            if (!id.includes('node_modules')) return undefined;
            if (id.includes('/react/') || id.includes('/react-dom/') || id.includes('/scheduler/')) {
              return 'vendor-react';
            }
            if (
              id.includes('/streamdown/') ||
              id.includes('/unified/') ||
              id.includes('/remark') ||
              id.includes('/micromark') ||
              id.includes('/mdast')
            ) {
              return 'vendor-markdown';
            }
            if (id.includes('/lucide-react/')) {
              return 'vendor-icons';
            }
            return undefined;
          },
        },
      },
    },
  });

  const indexHtml = path.join(outDir, 'index.html');
  if (!fs.existsSync(indexHtml)) {
    throw new Error(`Missing built entry ${indexHtml}`);
  }
}

console.log('[ride-std/ui] all L2 module UIs built cleanly.');
