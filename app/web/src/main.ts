import './shell/fonts';
import './shell/tokens.css';
import { createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { withCspProbe } from './ipc/cspProbe';
import { createTauriAboutPort } from './ipc/about';
import { createTauriLookPort } from './ipc/look';
import { createTauriPanelPort } from './ipc/panels';
import { createTauriPluginManagementPort } from './ipc/pluginManagement';
import { createTauriQuitPort } from './ipc/quit';
import { createTauriSetupPort } from './ipc/setup';
import { createTauriSpaceManagementPort } from './ipc/spaceManagement';
import { createTauriSpawnPort } from './ipc/spawn';
import { createTauriTerminalActionPort } from './ipc/terminalActions';
import {
  createTauriClientStatePort,
  createTauriHostsPort,
  createTauriLayoutPort,
  createTauriOpenUrlPort,
} from './ipc/tauri';
import { createTauriTerminalPort, startTerminalPage } from './ipc/tauriTerminal';
import { createTauriAppUrlPort } from './ipc/appUrls';
import { createTauriAgentTestPort } from './ipc/agentTests';
import { createTauriWebPagePort } from './ipc/webPage';
import { fontLoadSpecs } from './model/look';
import { App } from './shell/App';
import { renderAfterFonts } from './shell/fontLoad';
import { createFontProbe } from './shell/fontProbe';
import { createLookController } from './shell/lookController';

// First, before anything waits: this document's page ID, so Rust can tell its terminal streams
// from an earlier document's (SPEC, terminal panels, page loads).
const terminalPage = startTerminalPage();
const panelPort = withCspProbe(createTauriPanelPort());
// One port answers both: it is the terminal-action port and the prompt port.
const terminalActions = createTauriTerminalActionPort();
const root = document.getElementById('root');
if (root === null) throw new Error('missing #root');
// The look is loaded before the first render so the window never paints in the wrong theme: the root
// holds the default look from the start, and the saved settings and herdr's look replace it. The
// controller resolves `ready` at its own timeout if a load hangs.
const look = createLookController({
  port: createTauriLookPort(),
  media: typeof window.matchMedia === 'function' ? window.matchMedia('(prefers-color-scheme: dark)') : null,
  root: document.documentElement,
  isFontAvailable: createFontProbe(document),
});
// Not wrapped in React.StrictMode: a terminal panel's controller is created once and stop() is permanent.
// Rendering waits for the look and then for its fonts, so xterm measures its cell in the real face.
void look.ready.then(() =>
  renderAfterFonts(
    document.fonts,
    () => {
      createRoot(root).render(
        createElement(App, {
          port: createTauriHostsPort(),
          clientStatePort: createTauriClientStatePort(),
          layoutPort: createTauriLayoutPort(),
          spawnPort: createTauriSpawnPort(),
          spaceManagementPort: createTauriSpaceManagementPort(),
          pluginManagementPort: createTauriPluginManagementPort(),
          terminalActionPort: terminalActions,
          promptPort: terminalActions,
          terminalPort: createTauriTerminalPort(terminalPage),
          panelPort,
          openUrlPort: createTauriOpenUrlPort(),
          quitPort: createTauriQuitPort(),
          aboutPort: createTauriAboutPort(),
          setupPort: createTauriSetupPort(),
          webPagePort: createTauriWebPagePort(),
          agentTestPort: createTauriAgentTestPort(),
          appUrlPort: createTauriAppUrlPort(),
          lookController: look,
        }),
      );
    },
    undefined,
    fontLoadSpecs(look.getLook()),
  ),
);
