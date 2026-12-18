import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { outDir: 'dist', assetsInlineLimit: 0 },
  test: {
    environment: 'jsdom',
    include: ['test/**/*.test.ts', 'test/**/*.test.tsx'],
    setupFiles: ['test/setup.ts'],
    // The App suites mount the whole shell in jsdom. On a loaded machine (the self-hosted
    // runner shares the host with other projects' builds) the 5 s default is too tight.
    testTimeout: 15_000,
  },
});
