import path from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

const tokensCssPath = path.resolve(import.meta.dirname, '../../packages/tokens/src/tokens.css');

// Set by the Tauri CLI for `dev --host <lan-ip>` (real-device debugging);
// unset on desktop, where Vite keeps its default localhost bind.
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      name: 'ride-tokens-raw-reload',
      configureServer(server) {
        server.watcher.add(tokensCssPath);
      },
      handleHotUpdate({ file, server }) {
        if (path.resolve(file) === tokensCssPath) {
          server.ws.send({ type: 'full-reload' });
          return [];
        }
        return undefined;
      },
    },
  ],
  clearScreen: false,
  server: {
    host: host || false,
    port: 1420,
    strictPort: true,
    hmr: host
      ? {
          protocol: 'ws',
          host,
          port: 1421,
        }
      : undefined,
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (!id.includes('node_modules')) return undefined;
          if (id.includes('/react/') || id.includes('/react-dom/') || id.includes('/scheduler/')) {
            return 'vendor-react';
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
