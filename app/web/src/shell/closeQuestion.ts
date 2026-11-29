import type { DecimalU64 } from '../model/ids';
import { type PanelLifetime, type PanelList, panelEntry } from '../model/panels';
import type { SpaceKey } from '../model/space';

/** The "Close panel?" question, as it was asked: about the panel at the revision the list showed. */
export interface CloseQuestion {
  space: SpaceKey;
  panel: string;
  label: string;
  lifetime: PanelLifetime;
  revision: DecimalU64;
}

/**
 * Whether the panel a close question names is still the one it describes: listed, with the same
 * lifetime and the same revision. An ID removed and made again, as either kind, is another panel
 * even when no list between the two was drawn, and a scratch close deletes.
 */
export function questionStillMatches(list: PanelList | null, question: CloseQuestion): boolean {
  const entry = panelEntry(list, question.panel);
  return (
    entry.kind === 'listed' &&
    entry.summary.lifetime === question.lifetime &&
    entry.summary.revision === question.revision
  );
}
