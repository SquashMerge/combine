import { fileURLToPath } from 'node:url';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

/** The manual page for what jsdom can't show about a diff or a list. It isn't part of the app's build. */
export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  plugins: [react()],
  resolve: {
    alias: ['node:fs', 'node:path'].map((find) => ({ find, replacement: fileURLToPath(new URL('noNode.ts', import.meta.url)) })),
  },
  build: { rollupOptions: { input: ['diff.html', 'lists.html'].map((page) => fileURLToPath(new URL(page, import.meta.url))) } },
});
