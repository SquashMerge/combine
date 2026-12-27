import type { HostId } from '../../src/model/ids';
import { PanelSites } from '../../src/panels/panelViewMemory';
import type { ViewSites } from '../../src/renderers/view/viewSites';

let panels = 0;

/** The sites of one panel, kept in memory under a name no other test has, with nothing saved. */
export function panelSites(stored: unknown = null) {
  panels += 1;
  const panel = new PanelSites('host-1' as HostId, `/site-access-${panels}`, 'p', () => undefined, stored);
  /** A new `ViewSites` over the same memory, as a panel makes one after late client state. */
  const view = (keyAt: ViewSites['keyAt'] = () => null): ViewSites => (
    { site: (path) => panel.site(null, path), pending: () => panel.pending, keyAt }
  );
  return { panel, view };
}
