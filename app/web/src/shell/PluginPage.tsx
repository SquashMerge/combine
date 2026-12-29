/** What a web page's tile says when a plugin draws the page (#554): whose it is, and what its panel still needs. */
import { shownError, UNTRUSTED_COPY } from '../panels/dataPanelView';
import type { PanelSummary, SpacePlugins } from '../model/panels';
import type { PageProblem } from '../model/webPage';
import { typeToPlace } from '../model/pluginPicker';
import { whyAsked } from '../model/webPanel';

/** What a plugin's page needs of the window. */
export interface PluginPageActions {
  /** Asked for by the Review and approve button, as on any panel of a plugin. */
  onReviewApprove?: (() => void) | undefined;
  /** The space's plugins as the host last listed them. */
  plugins: SpacePlugins | null;
  /** Makes another panel of the plugin in this tile, given by its reference. Null while no panel can be made. */
  onShowInstead: ((reference: string) => void) | null;
}

const reasonOf = ({ error }: PanelSummary): string | null => (error === null ? null : shownError(error.message));

export function PluginName({ reference }: { reference: string }) {
  return <span className="web-by" title={reference}>Plugin {reference.split('@')[0]}</span>;
}

/** The page may not run: its panel isn't approved, and that is said and offered as on any panel. */
export function PluginApproval({ summary, connected, onReviewApprove }: {
  summary: PanelSummary;
  connected: boolean;
  onReviewApprove: (() => void) | undefined;
}) {
  if (summary.page?.ask === 'no_identity') return <div className="web-words" role="status"><p>{whyAsked('no_identity')}</p></div>;
  const reason = reasonOf(summary);
  const asks = summary.state === 'untrusted';
  return (
    <div className="web-words" role="status">
      <p>{asks ? 'Needs your approval' : "This panel isn't approved."}</p>
      {asks && <p>{UNTRUSTED_COPY}</p>}
      {!asks && reason !== null && <p className="web-detail">{reason}</p>}
      {asks && (
        <button type="button" disabled={!connected || onReviewApprove === undefined} onClick={() => onReviewApprove?.()}>
          Review and approve
        </button>
      )}
    </div>
  );
}

/**
 * Why an open page of a plugin may be out of date. It stays as it was meanwhile. Only `unsettled`,
 * what the host said last of the page itself, decides that while the host is there: the panel list
 * may be older, and gives the reason.
 */
export function PluginPageAside({ summary, host, unsettled }: {
  summary: PanelSummary;
  host: { name: string; connected: boolean };
  unsettled: boolean;
}) {
  if (host.connected && !unsettled) return null;
  const reason = reasonOf(summary);
  return (
    <div className="web-row" role="status">
      <span>
        {host.connected
          ? `It can't be told just now whether this page may run, so it stays as it was${reason === null ? '.' : `: ${reason}`}`
          : `${host.name} isn't connected, so the page stays as it was.`}
      </span>
    </div>
  );
}

/** Where no page can be shown, the panel that the plugin names for that, if it does. */
export function InsteadOfPage({ summary, problem, actions }: {
  summary: PanelSummary;
  problem: PageProblem;
  actions: PluginPageActions;
}) {
  const name = summary.page?.plugin?.withoutPages ?? null;
  if (name === null || problem.type === 'page') return null;
  const reference = `${summary.plugin?.reference.split('/')[0] ?? ''}/${name}`;
  const listed = actions.plugins?.plugins.flatMap(({ types }) => types).find((type) => type.reference === reference);
  const { onShowInstead } = actions;
  return (
    <button type="button" disabled={typeToPlace(actions.plugins, reference) === null || onShowInstead === null} onClick={() => onShowInstead?.(reference)}>
      Show &quot;{listed?.title ?? name}&quot; instead
    </button>
  );
}
