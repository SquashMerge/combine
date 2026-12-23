import { createContext } from 'react';
import type { SiteAccess } from '../../model/panelView';
import type { TableToolbarSlot } from '../../model/tableSession';

/** What the panel drawing a View keeps for its tables and lists across its draws. */
export interface ViewSites {
  /** Where the table or list at this node path keeps how it was left; undefined to keep nothing. */
  site(path: string): SiteAccess | undefined;
  /** The key of the panel record drawn at this pointer. */
  keyAt(at: string): string | null;
  /** The panel's status slot, for the table that draws the panel's records. */
  status?: TableToolbarSlot;
}

/** The View's sites, and the node path of the list or table that draws the panel's records, if any. */
export const ViewSitesContext = createContext<{ sites: ViewSites; root: string | null } | undefined>(undefined);
