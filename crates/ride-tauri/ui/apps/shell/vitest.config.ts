import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

const shellDir = __dirname;
const packagesDir = path.resolve(shellDir, '../../packages');
const shellReq = createRequire(path.join(shellDir, 'package.json'));

function resolvePkgDir(name: string): string {
  return path.join(shellDir, 'node_modules', name);
}

export default defineConfig({
  plugins: [
    react(),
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
        if (source === 'react-i18next') {
          return fs.realpathSync(path.join(resolvePkgDir('react-i18next'), 'dist/es/index.js'));
        }
        if (source === 'i18next') {
          return fs.realpathSync(path.join(resolvePkgDir('i18next'), 'dist/esm/i18next.js'));
        }
        if (source === 'lucide-react') {
          return fs.realpathSync(path.join(resolvePkgDir('lucide-react'), 'dist/esm/lucide-react.js'));
        }
        if (source === '@tanstack/react-virtual') {
          return fs.realpathSync(path.join(resolvePkgDir('@tanstack/react-virtual'), 'dist/esm/index.js'));
        }
        if (source === 'streamdown') {
          return fs.realpathSync(path.join(resolvePkgDir('streamdown'), 'dist/index.js'));
        }
        if (source.startsWith('@streamdown/')) {
          return fs.realpathSync(path.join(resolvePkgDir(source), 'dist/index.js'));
        }
        try {
          return shellReq.resolve(source);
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
