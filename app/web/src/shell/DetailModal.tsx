import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import type { DetailPanelPort, OpenUrlPort } from '../ipc/port';
import { parseDecimalU64 } from '../model/ids';
import type { DiffSubject, PopupAnchor } from '../model/panelThreads';
import type { DetailScope, DetailView, PanelEntry } from '../model/panels';
import { DataPanel, type DataPanelProps } from '../panels/DataPanel';
import { createPageAttempts } from '../panels/laterPages';
import { PopupSites } from '../panels/panelViewMemory';
import { composing } from '../panels/RequestThread';
import { viewElementIsLive } from '../renderers/view/viewEvents';
import type { ApprovalNames } from './ApprovalSummary';
import { ApproveSheet, trapDialogTab } from './ApproveSheet';
import { ApproveTabsSheet, type SheetTab } from './ApproveTabsSheet';
import { NAME_MAX } from './ApprovalSummary';
import { distinctNames } from '../model/approvalSummary';
import { CloseQuestion, CommentStrip } from './DetailComments';
import { giveFocusTo } from './dialogFocus';
import { PopupHandles } from './PopupHandles';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import { type DetailCommentsOffer, type DetailKey, unsent, useDetailEntry, usePopupComments } from './useDetailComments';

interface DetailModalProps {
  scope: DetailScope;
  views: readonly DetailView[];
  port: DetailPanelPort;
  openUrlPort?: OpenUrlPort;
  relatedDetail?: DataPanelProps['relatedDetail'];
  onReviewSources?: DataPanelProps['onReviewSources'];
  relatedNotice?: string | null;
  /** The comments on what popups show. Without it there is no commenting. */
  comments?: DetailCommentsOffer | undefined;
  /** Where the user left the popup. Without it the popup can't be moved. */
  placement?: PopupPlacement;
  /** What the approval sheet over the popup calls the host and the space's panels. */
  names?: ApprovalNames;
  /** Claim immediately before moving focus. The activating gesture may have lost the race. */
  claim(): boolean;
  ownerIsLive?(): boolean;
  onClose(): void;
}

const PRIVATE_REVISION = parseDecimalU64('0');

function viewEntry(view: DetailView): PanelEntry {
  return {
    kind: 'listed',
    summary: {
      id: view.panel, renderer: 'records', title: view.title, revision: PRIVATE_REVISION,
      state: view.state, error: view.error, plugin: view.plugin, createdBy: null, lifetime: 'scratch',
    },
  };
}

function DetailViewBody({ scope, view, port, sites, openUrlPort, relatedDetail, comments, commentKey, onTouch, onReviewSources, onReviewPrivateApprove }: {
  scope: DetailScope; view: DetailView; port: DetailPanelPort; sites: PopupSites; openUrlPort?: OpenUrlPort;
  relatedDetail?: DataPanelProps['relatedDetail'];
  comments: DetailCommentsOffer | undefined;
  commentKey: DetailKey | null;
  /** The user picked lines or pressed a comment's button. */
  onTouch(): void;
  onReviewSources?: DataPanelProps['onReviewSources'];
  onReviewPrivateApprove(invoker: HTMLButtonElement): void;
}) {
  const latest = useRef<DetailView | null>(view);
  latest.current = view;
  useLayoutEffect(() => {
    return () => { latest.current = null; };
  }, []);
  const attempts = useMemo(() => createPageAttempts(
    () => latest.current !== null,
    (offer) => {
      const current = latest.current?.plugin.announcement;
      return current?.resultId === offer.base && (current.laterPages?.at(-1) ?? current.resultId) === offer.tail;
    },
    () => latest.current?.plugin.announcement ?? null,
  ), []);
  const { diff, texts } = usePopupComments(
    comments, view.plugin.announcement?.subject?.id === commentKey?.subject.id ? commentKey : null, onTouch,
  );
  return <DataPanel
    hostId={scope.hostId} space={scope.space} panelId={view.panel} nativeSession={scope.nativeSession}
    session={0} entry={viewEntry(view)} port={port} focused connected privateView popupSites={sites} pageAttempts={attempts}
    comments={diff} textComments={texts} relatedDetail={relatedDetail} {...(onReviewSources === undefined ? {} : { onReviewSources })}
    onReviewPrivateApprove={onReviewPrivateApprove} {...(openUrlPort === undefined ? {} : { openUrlPort })}
  />;
}

/** What the comments on it are on, by the kind that draws it. */
const DRAWS: Readonly<Record<string, PopupAnchor['type']>> = {
  'combine/issue-detail': 'passage', 'combine/pr-detail': 'passage', 'combine/diff': 'diff',
};

export function DetailModal({ scope, views, port, openUrlPort, relatedDetail, onReviewSources, relatedNotice, comments, placement, names, claim, ownerIsLive, onClose }: DetailModalProps) {
  const id = useId();
  const [title] = useState(() => views[0]?.title || 'Detail');
  // The next popup starts with its files unfolded, at the top, and the reviewers' threads shown and closed.
  const [sites] = useState(() => new PopupSites());
  const [tabs] = useState(() => views.map((view) => view.title || 'Detail'));
  const pr = useRef(views.map(({ plugin }) => plugin.kind?.id).join() === 'combine/pr-detail,combine/checks,combine/diff');
  const multi = tabs.length > 1;
  const [index, setIndex] = useState(0);
  const [tabStop, setTabStop] = useState(0);
  const [review, setReview] = useState<{ panel: string; tabs: readonly SheetTab[]; invoker: HTMLButtonElement } | null>(null);
  const [ownsFocus, setOwnsFocus] = useState(false);
  const reviewing = review !== null && views.some((view) => view.panel === review.panel) ? review : null;
  const returnFromReview = useRef<typeof review>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const popup = usePopupBox('detail', dialog, placement);
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const backdrop = useRef<{ pointer: number; released: boolean } | null>(null);
  const claimRef = useRef(claim);
  // What the popup is of, from the first of its views that says so, and still once they have ended.
  const [subject, setSubject] = useState<DiffSubject | null>(null);
  const announced = views.find(({ plugin }) => plugin.announcement?.subject !== undefined)?.plugin.announcement?.subject;
  if (subject === null && announced !== undefined) setSubject(announced);
  const { hostId, space } = scope;
  // A popup that didn't get the page shows no comments: they are left as they were.
  const commentKey = useMemo(() => (!ownsFocus || subject === null ? null : { space: { hostId, path: space }, subject }), [hostId, ownsFocus, space, subject]);
  const store = comments?.store;
  useLayoutEffect(() => (commentKey === null ? undefined : store?.show(commentKey)), [commentKey, store]);
  const count = useDetailEntry(comments, commentKey, unsent);
  const unsure = useDetailEntry(comments, commentKey, (entry) => entry.unsure !== null);
  const [closing, setClosing] = useState(false);
  const asking = closing && count > 0;
  if (closing && !asking) setClosing(false);
  const lastFocus = useRef<Element | null>(null);
  const wasAsking = useRef(false);
  useLayoutEffect(() => {
    if (wasAsking.current && !asking) {
      // Back to the text being written, else to where the user was.
      const back = dialog.current?.querySelector('.detail-comments textarea') ?? lastFocus.current;
      giveFocusTo(dialog.current, back !== null && viewElementIsLive(back) ? back : heading.current);
    }
    wasAsking.current = asking;
  }, [asking]);
  const keepOpen = useCallback(() => setClosing(false), []);
  function requestClose(): void {
    const entry = commentKey === null ? undefined : store?.entry(commentKey);
    if (asking) dialog.current?.querySelector<HTMLElement>('[data-testid="detail-close-question"] button')?.focus();
    else if (entry !== undefined && !entry.out && unsent(entry) > 0) setClosing(true);
    else onClose();
  }
  /** Escape goes back one step: from the question, from the box, whose words become a draft, then out. */
  function escape(): void {
    if (asking) setClosing(false);
    else if (commentKey !== null && store !== undefined && store.entry(commentKey).box !== null) store.leave(commentKey);
    else requestClose();
  }
  const latestEscape = useRef(escape);
  latestEscape.current = escape;
  useLayoutEffect(() => {
    if (claimRef.current()) {
      heading.current?.focus();
      setOwnsFocus(true);
    }
  }, []);
  useLayoutEffect(() => {
    if (reviewing !== null) return;
    if (review !== null) setReview(null); // Passive retirement does not restore the invoker.
    const returned = returnFromReview.current;
    returnFromReview.current = null;
    if (returned !== null && ownerIsLive?.() !== false && views.some((view) => view.panel === returned.panel)) {
      giveFocusTo(dialog.current, viewElementIsLive(returned.invoker) ? returned.invoker : heading.current);
    }
  }, [ownerIsLive, review, reviewing, views]);
  useEffect(() => {
    if (!ownsFocus || reviewing !== null) return;
    // Passive retirement can remove the focused View or sheet. Do not take focus back
    // automatically, but let the user's next Escape or Tab reach this top layer.
    function onKey(event: globalThis.KeyboardEvent) {
      if (event.defaultPrevented || (event.target instanceof Node && dialog.current?.contains(event.target))) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        if (!event.repeat) latestEscape.current();
      } else trapDialogTab(event, dialog.current, heading.current);
    }
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [ownsFocus, reviewing]);

  function moveTab(event: KeyboardEvent<HTMLButtonElement>, at: number) {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      if (!event.repeat && !event.nativeEvent.isComposing) choose(at);
      return;
    }
    const next = event.key === 'ArrowRight' ? (at + 1) % tabs.length
      : event.key === 'ArrowLeft' ? (at + tabs.length - 1) % tabs.length
        : event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    setTabStop(next);
    buttons.current[next]?.focus();
  }

  const open = (at: number): void => {
    setTabStop(at);
    setIndex(at);
  };
  /** The user's own choice of a tab, which a place still to come from the list doesn't change again. */
  function choose(at: number): void {
    if (commentKey !== null) store?.stay(commentKey);
    open(at);
  }
  /** Opens the tab where a comment's place is, if there is one. */
  const openTab = (type: PopupAnchor['type']): (() => void) | undefined => {
    const at = views.findIndex(({ plugin }) => DRAWS[plugin.kind?.id ?? ''] === type);
    return at < 0 ? undefined : () => open(at);
  };

  const view = views[index];
  const tabName = (at: number): string => (pr.current ? ['Detail', 'Checks', 'Diff'][at] : tabs[at]) ?? 'Detail';
  /** The tabs that wait for the user's approval. */
  const waiting = (): SheetTab[] => {
    const told = distinctNames(views.map((_view, at) => tabName(at)), NAME_MAX);
    return views.flatMap(({ panel, state }, at) => (state === 'untrusted' ? [{ panel, name: told[at]! }] : []));
  };
  const approval = reviewing === null ? null : {
    hostId: scope.hostId, space: scope.space, port,
    names: {
      host: names?.host ?? scope.hostId,
      panel: (panel: string) => views.find((other) => other.panel === panel)?.title || (names?.panel(panel) ?? null),
      type: (reference: string) => names?.type(reference) ?? null,
      spaces: names?.spaces ?? [],
    },
    onClose: () => {
      returnFromReview.current = reviewing;
      setReview(null);
    },
  };
  return (
    <>
      <div
        className="confirm-backdrop detail-modal-backdrop"
        inert={reviewing !== null}
        onPointerDown={(event) => {
          backdrop.current = event.button === 0 && event.target === event.currentTarget
            ? { pointer: event.pointerId, released: false } : null;
        }}
        onPointerUp={(event) => {
          const attempt = backdrop.current;
          if (attempt !== null) attempt.released = attempt.pointer === event.pointerId && event.target === event.currentTarget;
        }}
        onPointerCancel={() => { backdrop.current = null; }}
        onClick={(event) => {
          if (event.target !== event.currentTarget) return;
          const close = backdrop.current?.released === true;
          backdrop.current = null;
          event.preventDefault();
          event.stopPropagation();
          if (close && reviewing === null) requestClose();
        }}
      >
        <div className="detail-modal" ref={dialog} {...popup.props} role="dialog" aria-modal={reviewing === null}
          aria-labelledby={`${id}-title`} data-testid="detail-modal"
          onFocus={(event) => {
            if (!asking) lastFocus.current = event.target;
          }}
          onKeyDown={(event) => {
            if (reviewing !== null || event.defaultPrevented) return;
            if (event.key === 'Escape') {
              event.stopPropagation();
              // This one ends a composition, not the box.
              if (composing(event)) return;
              event.preventDefault();
              if (!event.repeat) escape();
            } else trapDialogTab(event, dialog.current, heading.current);
          }}
        >
          <header className="detail-modal-header" data-popup-header>
            <h2 ref={heading} id={`${id}-title`} tabIndex={-1}>{title}</h2>
            <button type="button" className="popup-close" aria-label="Close" title="Close" data-testid="detail-close" onClick={requestClose}>×</button>
          </header>
          {relatedNotice != null && (
            <p className="layout-notice" role="status" data-testid="related-detail-notice">{relatedNotice}</p>
          )}
          {multi && (
            <div className="detail-modal-tabs" role="tablist" aria-label="Detail views" data-popup-header>
              {tabs.map((_tab, at) => (
                <button key={at} ref={(button) => { buttons.current[at] = button; }}
                  type="button" role="tab" id={`${id}-tab-${at}`} aria-controls={`${id}-view-${at}`}
                  aria-selected={at === index} tabIndex={at === tabStop ? 0 : -1}
                  onKeyDown={(event) => moveTab(event, at)}
                  onClick={() => choose(at)}
                >
                  {tabName(at)}
                </button>
              ))}
            </div>
          )}
          {!ownsFocus ? null : view === undefined ? (
            <p className="detail-modal-body" role="status">This detail is no longer available.</p>
          ) : tabs.map((_tab, at) => (
            <div key={at} className="detail-modal-body" id={`${id}-view-${at}`} hidden={index !== at}
              data-testid={index === at ? 'detail-body' : undefined} role={multi ? 'tabpanel' : undefined}
              aria-labelledby={multi ? `${id}-tab-${at}` : undefined} tabIndex={multi && index === at ? 0 : undefined}>
              {index === at && <DetailViewBody key={view.panel} scope={scope} view={view} port={port} sites={sites}
                relatedDetail={reviewing === null ? relatedDetail : undefined}
                comments={comments} commentKey={commentKey} onTouch={keepOpen}
                {...(onReviewSources === undefined ? {} : { onReviewSources })}
                onReviewPrivateApprove={(invoker) => setReview({ panel: view.panel, tabs: waiting(), invoker })}
                {...(openUrlPort === undefined ? {} : { openUrlPort })} />}
            </div>
          ))}
          {comments !== undefined && commentKey !== null && (
            <CommentStrip offer={comments} at={commentKey} hidden={asking} next={() => heading.current} openTab={openTab} />
          )}
          {asking && <CloseQuestion count={count} unsure={unsure} onKeep={keepOpen} onDiscard={() => {
            store?.discard(commentKey!);
            onClose();
          }} />}
          <PopupHandles onKeyDown={popup.onGripKeyDown} />
        </div>
      </div>
      {reviewing !== null && approval !== null && (reviewing.tabs.length > 1
        ? <ApproveTabsSheet {...approval} tabs={reviewing.tabs} />
        : <ApproveSheet {...approval} panel={reviewing.panel} detail />)}
    </>
  );
}
