import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import { createSharedDepsPlugin } from './vite.shared.mjs';

export default defineConfig({
  plugins: [createSharedDepsPlugin(import.meta.dirname), react()],
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/__tests__/setup.ts'],
  },
});
