import { notices } from '../tools/licenses/web.mjs';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';
import { mockKernel } from './mock/plugin.ts';

export default defineConfig(({ command }) => ({
  // The kernel serves the panel from its own origin; relative URLs keep the
  // build independent of the path it is mounted at.
  base: './',
  plugins: [
    notices(),
    svelte(),
    command === 'serve' && !process.env.RIVULET_PANEL_PROXY ? mockKernel() : null,
  ],
  server: {
    // `RIVULET_PANEL_PROXY=http://127.0.0.1:9090 npm run dev` talks to a real kernel instead.
    proxy: process.env.RIVULET_PANEL_PROXY
      ? { '/api': { target: process.env.RIVULET_PANEL_PROXY, ws: true, changeOrigin: false } }
      : undefined,
  },
  build: {
    target: 'es2023',
    outDir: 'dist',
    emptyOutDir: true,
    assetsInlineLimit: 0,
  },
  test: {
    environment: 'jsdom',
    include: ['src/**/*.test.ts', 'mock/**/*.test.ts'],
    setupFiles: ['src/test-setup.ts'],
  },
  resolve: process.env.VITEST ? { conditions: ['browser'] } : undefined,
}));
