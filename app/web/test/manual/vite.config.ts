import { fileURLToPath } from 'node:url';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

/** The manual page for what jsdom can't show about a diff. It isn't part of the app's build. */
export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  plugins: [react()],
  build: { rollupOptions: { input: fileURLToPath(new URL('diff.html', import.meta.url)) } },
});
