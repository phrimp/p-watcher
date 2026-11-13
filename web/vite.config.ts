/// <reference types="vitest/config" />
import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// The website (docs/specs/web.md). Built static files; nginx serves them and forwards /v1.
export default defineConfig({
  plugins: [svelte()],
  build: { outDir: 'dist', sourcemap: false }, // none shipped to readers
  test: { include: ['src/**/*.test.ts'], environment: 'node' },
});
