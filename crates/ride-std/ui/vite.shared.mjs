import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';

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

const TOKENS_CSS_RAW_ID = '\0virtual:tokens-css-raw';

export function createTokensCssRawPlugin(packagesDir) {
  return {
    name: 'ride-std-tokens-css-raw',
    enforce: 'pre',
    resolveId(source, importer) {
      if (source === './tokens.css?raw' && importer?.includes('packages/tokens/src')) {
        return TOKENS_CSS_RAW_ID;
      }
      return null;
    },
    load(id) {
      if (id === TOKENS_CSS_RAW_ID) {
        const css = fs.readFileSync(path.join(packagesDir, 'tokens/src/tokens.css'), 'utf8');
        return `export default ${JSON.stringify(css)};`;
      }
      return null;
    },
  };
}

export function createSharedDepsPlugin(uiDir) {
  const repoRoot = path.resolve(uiDir, '../../..');
  const packagesDir = path.join(repoRoot, 'crates/ride-tauri/ui/packages');
  const uiRequire = createRequire(path.join(uiDir, 'package.json'));
  const anchorDirs = [
    uiDir,
    path.join(packagesDir, 'ui'),
    path.join(packagesDir, 'sdk'),
    path.join(packagesDir, 'tokens'),
  ];

  const workspaceMap = {
    '@ride/sdk': path.join(packagesDir, 'sdk/src/index.ts'),
    '@ride/ui': path.join(packagesDir, 'ui/src/index.ts'),
    '@ride/ui/styles.css': path.join(packagesDir, 'ui/src/styles/ui.css'),
    '@ride/tokens': path.join(packagesDir, 'tokens/src/index.ts'),
    '@ride/tokens/theme.css': path.join(packagesDir, 'tokens/src/theme.css'),
    '@ride/tokens/tailwind.css': path.join(packagesDir, 'tokens/src/tailwind.css'),
    '@ride/tokens/tokens.css': path.join(packagesDir, 'tokens/src/tokens.css'),
    '@ride/tokens/glass.css': path.join(packagesDir, 'tokens/src/glass.css'),
    '@ride/tokens/glass-utilities.css': path.join(packagesDir, 'tokens/src/glass-utilities.css'),
    '@ride/tokens/motion.css': path.join(packagesDir, 'tokens/src/motion.css'),
  };

  function resolvePackageEsm(source, importer) {
    const parsed = splitPackageSpecifier(source);
    if (!parsed) return null;
    const { pkgName, subpath } = parsed;

    // Dedupe react/react-dom/scheduler to a single canonical instance from uiDir.
    if (pkgName === 'react' || pkgName === 'react-dom' || pkgName === 'scheduler') {
      const hit = resolveFromBaseDir(uiDir, pkgName, subpath);
      if (hit) return hit;
    }

    if (importer && importer.includes('node_modules')) {
      return null;
    }

    for (const baseDir of anchorDirs) {
      const hit = resolveFromBaseDir(baseDir, pkgName, subpath);
      if (hit) return hit;
    }
    return null;
  }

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
      if (source in workspaceMap) {
        return workspaceMap[source];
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
