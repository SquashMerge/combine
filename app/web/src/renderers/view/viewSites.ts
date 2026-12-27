import { createContext } from 'react';
import type { LinePlace, SiteAccess } from '../../model/panelView';
import type { FocusTooltip } from './viewEvents';
import type { TableToolbarSlot } from '../../model/tableSession';

/** A button or a link of a card in a diff, by its position among them. */
export interface CardFocus {
  id: string;
  kind: 'button' | 'a';
  nth: number;
}

/** Where the focus was in a list that a newer draw replaces. */
export interface FocusPlace {
  /** The row's key, its first diff's or the focused one's, and its position where it has neither. */
  key: string | null;
  file: string | undefined;
  index: number;
  /** On the lines' region, and the line in it. */
  lines: boolean;
  line: LinePlace | undefined;
  /** On a control of a card, which is under that line. */
  card?: CardFocus;
  /** On this row of the file tree instead. */
  tree: string | undefined;
  tooltip: FocusTooltip;
}

/** What the panel drawing a View keeps for its tables and lists across its draws. */
export interface ViewSites {
  /** Where the table or list at this node path keeps how it was left; undefined to keep nothing. */
  site(path: string): SiteAccess | undefined;
  /** Which review threads are shown whole, where that isn't every panel's. */
  opened?: Set<string> | undefined;
  /** What of the panel's records may still come, also where nothing is kept. */
  pending(): ReturnType<SiteAccess['pending']>;
  /** The key of the panel record drawn at this pointer. */
  keyAt(at: string): string | null;
  /** Where the focus was in the lists this draw replaces, by node path. Emptied once it is drawn. */
  focused?: Map<string, FocusPlace>;
  /** The panel's status slot, for the table that draws the panel's records. */
  status?: TableToolbarSlot;
}

/** The View's sites, and the node path of the list or table that draws the panel's records, if any. */
export const ViewSitesContext = createContext<{ sites: ViewSites; root: string | null } | undefined>(undefined);
