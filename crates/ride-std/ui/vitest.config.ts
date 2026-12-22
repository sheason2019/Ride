import path from 'node:path';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import { createSharedDepsPlugin, createTokensCssRawPlugin } from './vite.shared.mjs';

const packagesDir = path.resolve(import.meta.dirname, '../../ride-tauri/ui/packages');

export default defineConfig({
  plugins: [
    createTokensCssRawPlugin(packagesDir),
    createSharedDepsPlugin(import.meta.dirname),
    react(),
  ],
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/__tests__/setup.ts'],
  },
});
