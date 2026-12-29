/** What a web page's tile says when a plugin draws the page (#554): whose it is, and what its panel still needs. */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { PluginTarget } from '../model/pluginManagement';
import type { PanelRefreshOutcome, PanelRefreshRequest, PanelSummary, SpacePlugins } from '../model/panels';
import { RETRY_SETTLE_MS } from '../panels/DataPanel';
import { RETRYING_COPY, shownError, SOURCE_APPROVAL_COPY, UNTRUSTED_COPY } from '../panels/dataPanelView';
import type { PageProblem, PageRef, Undone } from '../model/webPage';
import type { PageAbout, WebPages } from '../panels/webPages';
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
  /** Asks the panel's host for a run again, if `current` still holds as it is sent. Null while it can't be asked. */
  onRetry: ((run: PageRun, signal: AbortSignal, current?: () => boolean) => Promise<PanelRefreshOutcome>) | null;
  /** Fills the user's request box about the panel, or says why it can't. */
  onAsk?: ((about: PageAbout) => Undone | null) | undefined;
  /** Opens the review of the sources of the panel's plugin. */
  onReviewSources?: ((target: PluginTarget, invoker: HTMLButtonElement) => void) | undefined;
}

/** The run to be made again: of the result there is, or the failed one of a panel without any. */
export type PageRun = Pick<PanelRefreshRequest, 'resultId' | 'revision' | 'targetGeneration'>;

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

/**
 * What `combine.refresh()` does just after the user's input in the page: the same as Refresh of any
 * panel, one at a time. The page isn't told what came of it, and a refusal is in its console. Once
 * `current` holds no more, the page that asked is gone, and so is what it asked and didn't send yet.
 */
export function usePageRefresh(pages: WebPages, page: PageRef, { plugin, revision }: PanelSummary, onRetry: PluginPageActions['onRetry']): (current: () => boolean) => void {
  const going = useRef<{ mine: AbortController; current: () => boolean } | null>(null);
  useEffect(() => () => going.current?.mine.abort(), []);
  const now = useRef({ page, plugin, revision, onRetry });
  now.current = { page, plugin, revision, onRetry };
  return useCallback((current) => {
    const { page: { hostId, space, panel }, plugin: of, revision: at, onRetry: ask } = now.current;
    const announced = of?.announcement ?? null;
    const failed = of?.failedGeneration;
    // It is under way already.
    if (going.current?.current() === true) return;
    going.current?.mine.abort();
    going.current = null;
    const refused = (why: string) => pages.refused({ hostId, space, panel }, `combine.refresh: ${why}`);
    if (ask === null) return refused("The page's host isn't connected.");
    if (announced === null && failed === undefined) return refused('The panel has no result yet.');
    const run: PageRun = announced === null ? { revision: at, targetGeneration: failed! } : {
      resultId: announced.resultId, ...(announced.targetGeneration === undefined ? {} : { targetGeneration: announced.targetGeneration }),
    };
    const mine = new AbortController();
    going.current = { mine, current };
    ask(run, mine.signal, current).then(({ outcome }) => {
      if (outcome === 'ignored' && !mine.signal.aborted && current()) {
        refused('Nothing was run: the host has gone on from what this page was given.');
      }
    }, (cause: unknown) => {
      if (mine.signal.aborted || !current()) return;
      const why = shownError(cause instanceof Error ? cause.message : String(cause));
      refused(why || 'the host did not provide a reason');
    }).finally(() => { if (going.current?.mine === mine) going.current = null; });
  }, [pages]);
}

interface Attempt {
  /** The failure it was pressed on. Any other ends it. */
  of: string;
  going: boolean;
  problem: string | null;
}

/**
 * What came of the panel's last run, under the page's line as in any panel. The page keeps the data
 * it has. Without any, Retry runs the loader again.
 */
export function PluginPageRun({ summary, actions }: { summary: PanelSummary; actions: PluginPageActions }) {
  const { plugin, revision } = summary;
  const [attempt, setAttempt] = useState<Attempt | null>(null);
  const asked = useRef<AbortController | null>(null);
  const has = plugin?.announcement != null;
  const failed = has ? undefined : plugin?.failedGeneration;
  const of = JSON.stringify([revision, summary.state, failed ?? null, reasonOf(summary)]);
  // An answer to what isn't shown any more is nobody's.
  useEffect(() => () => asked.current?.abort(), [of]);
  const now = attempt?.of === of ? attempt : null;
  const going = now?.going ?? false;
  useEffect(() => {
    if (!going) return;
    const timer = setTimeout(() => setAttempt(null), RETRY_SETTLE_MS);
    return () => clearTimeout(timer);
  }, [going]);
  if (summary.state !== 'failed') return null;
  const reason = reasonOf(summary) ?? 'the last run failed';
  const target = plugin?.sourceApproval ?? null;
  const { onRetry, onReviewSources } = actions;
  const retry = (): void => {
    if (failed === undefined || onRetry === null || going) return;
    const mine = new AbortController();
    asked.current = mine;
    setAttempt({ of, going: true, problem: null });
    onRetry({ revision, targetGeneration: failed }, mine.signal).then(({ outcome }) => {
      // The host has moved on from this failure; what it says next is on its way.
      if (outcome === 'ignored' && !mine.signal.aborted) setAttempt(null);
    }, (cause: unknown) => {
      if (mine.signal.aborted) return;
      const text = shownError(cause instanceof Error ? cause.message : String(cause));
      setAttempt({ of, going: false, problem: text || 'The host did not provide a reason.' });
    });
  };
  return (
    <>
      <div className="web-row" role="alert">
        <span>{has ? `Couldn't refresh: ${reason}` : reason}</span>
        {/* It keeps the focus while it waits, and only refuses another press. */}
        {failed !== undefined && (
          <button type="button" aria-disabled={going || onRetry === null || undefined} onClick={retry}>Retry</button>
        )}
      </div>
      {going && <div className="web-row" role="status"><span>{RETRYING_COPY}</span></div>}
      {now?.problem != null && <div className="web-row" role="alert"><span>Couldn&apos;t retry: {now.problem}</span></div>}
      {target !== null && (
        <div className="web-row" role="status">
          <span>{SOURCE_APPROVAL_COPY}</span>
          {onReviewSources !== undefined && (
            <button type="button" onClick={(event) => onReviewSources(target, event.currentTarget)}>Review sources</button>
          )}
        </div>
      )}
    </>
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
