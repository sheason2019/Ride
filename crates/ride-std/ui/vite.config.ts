import path from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { createSharedDepsPlugin } from './vite.shared.mjs';

const repoRoot = path.resolve(import.meta.dirname, '../../..');

export default defineConfig({
  plugins: [createSharedDepsPlugin(import.meta.dirname), react(), tailwindcss()],
  clearScreen: false,
  resolve: {
    dedupe: ['react', 'react-dom'],
  },
  optimizeDeps: {
    entries: [
      'entries/chat/index.html',
    ],
  },
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    cors: true,
    fs: {
      allow: [repoRoot],
    },
  },
});
