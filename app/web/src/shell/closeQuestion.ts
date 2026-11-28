import { type PanelList, panelEntry } from '../model/panels';
import type { SpaceKey } from '../model/space';

/** The "Close panel?" question, as it was asked. */
export interface CloseQuestion {
  space: SpaceKey;
  panel: string;
  label: string;
  lifetime: 'scratch' | 'persistent';
}

/**
 * Whether the panel a close question names is still the one it describes: listed, with the same
 * lifetime. An ID removed and made again as the other kind would make the question's text wrong,
 * and a scratch close deletes.
 */
export function questionStillMatches(list: PanelList | null, question: CloseQuestion): boolean {
  const entry = panelEntry(list, question.panel);
  return entry.kind === 'listed' && entry.summary.lifetime === question.lifetime;
}
