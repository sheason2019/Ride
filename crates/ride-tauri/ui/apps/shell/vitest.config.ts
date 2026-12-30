import fs from 'node:fs';
import path from 'node:path';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

const packagesDir = path.resolve(import.meta.dirname, '../../packages');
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
  ],
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/__tests__/setup.ts'],
  },
});
