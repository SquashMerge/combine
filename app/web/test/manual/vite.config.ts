import { fileURLToPath } from 'node:url';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

/** The manual page for what jsdom can't show about a diff, a list, a log of events, the approval sheet, the menu of worktrees, the Plugins screen, the Tracker, a terminal's images, a web page's place, charts and tables that a stream updates, an app URL, an agent's test of a page or About Combine. It isn't part of the app's build. */
export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  plugins: [react()],
  resolve: {
    alias: ['node:fs', 'node:path'].map((find) => ({ find, replacement: fileURLToPath(new URL('noNode.ts', import.meta.url)) })),
  },
  build: { rollupOptions: { input: ['approve.html', 'diff.html', 'events.html', 'lists.html', 'markdown-changes.html', 'passages.html', 'plugins.html', 'popups.html', 'record-sheet.html', 'tracker.html', 'terminal-images.html', 'worktrees.html', 'web-pages.html', 'streams.html', 'app-urls.html', 'about.html', 'agent-tests.html'].map((page) => fileURLToPath(new URL(page, import.meta.url))) } },
});
