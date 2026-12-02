import './shell/fonts';
import './shell/tokens.css';
import { createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { withCspProbe } from './ipc/cspProbe';
import { createTauriPanelPort } from './ipc/panels';
import { createTauriSpawnPort } from './ipc/spawn';
import { createTauriTerminalActionPort } from './ipc/terminalActions';
import {
  createTauriClientStatePort,
  createTauriHostsPort,
  createTauriLayoutPort,
  createTauriOpenUrlPort,
} from './ipc/tauri';
import { createTauriTerminalPort, startTerminalPage } from './ipc/tauriTerminal';
import { App } from './shell/App';
import { renderAfterFonts } from './shell/fontLoad';

// First, before anything waits: this document's page ID, so Rust can tell its terminal streams
// from an earlier document's (SPEC, terminal panels, page loads).
const terminalPage = startTerminalPage();
const panelPort = withCspProbe(createTauriPanelPort());
// One port answers both: it is the terminal-action port and the prompt port.
const terminalActions = createTauriTerminalActionPort();
const root = document.getElementById('root');
if (root === null) throw new Error('missing #root');
// Not wrapped in React.StrictMode: a terminal panel's controller is created once and stop() is permanent.
// Rendering waits for the bundled fonts so xterm measures its cell in the real face.
void renderAfterFonts(document.fonts, () => {
  createRoot(root).render(
    createElement(App, {
      port: createTauriHostsPort(),
      clientStatePort: createTauriClientStatePort(),
      layoutPort: createTauriLayoutPort(),
      spawnPort: createTauriSpawnPort(),
      terminalActionPort: terminalActions,
      promptPort: terminalActions,
      terminalPort: createTauriTerminalPort(terminalPage),
      panelPort,
      openUrlPort: createTauriOpenUrlPort(),
    }),
  );
});
