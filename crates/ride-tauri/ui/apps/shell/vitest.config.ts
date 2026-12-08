import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

const shellDir = __dirname;
const packagesDir = path.resolve(shellDir, '../../packages');
const stdUiDir = path.resolve(shellDir, '../../../../ride-std/ui');
const stdReq = createRequire(path.join(stdUiDir, 'package.json'));

function resolveStdPkgDir(name: string): string {
  return path.join(stdUiDir, 'node_modules', name);
}

const TOKENS_CSS_RAW_ID = '\0virtual:tokens-css-raw';

export default defineConfig({
  plugins: [
    react(),
    {
      name: 'tokens-css-raw-vitest',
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
    },
    {
      name: 'ride-std-test-deps',
      enforce: 'pre',
      resolveId(source, importer) {
        if (!importer || !importer.includes('crates/ride-std/ui')) return null;
        if (source.startsWith('.') || source.startsWith('/') || source.startsWith('\0')) {
          return null;
        }
        if (source === '@ride/sdk') return path.join(packagesDir, 'sdk/src/index.ts');
        if (source === '@ride/ui') return path.join(packagesDir, 'ui/src/index.ts');
        if (source === '@ride/tokens') return path.join(packagesDir, 'tokens/src/index.ts');
        // Keep a single React instance shared with @ride/shell tests.
        if (source === 'react' || source === 'react-dom' || source.startsWith('react/') || source.startsWith('react-dom/')) {
          return null;
        }
        if (source === 'react-i18next') {
          return fs.realpathSync(path.join(resolveStdPkgDir('react-i18next'), 'dist/es/index.js'));
        }
        if (source === 'i18next') {
          return fs.realpathSync(path.join(resolveStdPkgDir('i18next'), 'dist/esm/i18next.js'));
        }
        if (source === 'lucide-react') {
          return fs.realpathSync(path.join(resolveStdPkgDir('lucide-react'), 'dist/esm/lucide-react.js'));
        }
        if (source === '@tanstack/react-virtual') {
          return fs.realpathSync(path.join(resolveStdPkgDir('@tanstack/react-virtual'), 'dist/esm/index.js'));
        }
        if (source === 'streamdown') {
          return fs.realpathSync(path.join(resolveStdPkgDir('streamdown'), 'dist/index.js'));
        }
        if (source.startsWith('@streamdown/')) {
          return fs.realpathSync(path.join(resolveStdPkgDir(source), 'dist/index.js'));
        }
        try {
          return stdReq.resolve(source);
        } catch {
          return null;
        }
      },
    },
  ],
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/__tests__/setup.ts'],
  },
});
