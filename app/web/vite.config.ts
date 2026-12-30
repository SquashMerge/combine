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
    // Only there for a test that hangs. The App suites mount the whole shell in jsdom, and on a machine
    // busy with other projects' builds (the self-hosted runner's too) a sound one can take over 15 s.
    // One that is cut off goes on in the background and takes the rest of its file with it: its `act`
    // overlaps with theirs, and React then renders nothing more there.
    testTimeout: 60_000,
  },
});
