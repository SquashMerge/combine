import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import type { DetailPanelPort, OpenUrlPort } from '../ipc/port';
import { parseDecimalU64 } from '../model/ids';
import type { DetailScope, DetailView, PanelEntry } from '../model/panels';
import { DataPanel, type DataPanelProps } from '../panels/DataPanel';
import { createPageAttempts } from '../panels/laterPages';
import { viewElementIsLive } from '../renderers/view/viewEvents';
import { ApproveSheet, trapDialogTab } from './ApproveSheet';
import { giveFocusTo } from './dialogFocus';

interface DetailModalProps {
  scope: DetailScope;
  views: readonly DetailView[];
  port: DetailPanelPort;
  openUrlPort?: OpenUrlPort;
  relatedDetail?: DataPanelProps['relatedDetail'];
  onReviewSources?: DataPanelProps['onReviewSources'];
  relatedNotice?: string | null;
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

function DetailViewBody({ scope, view, port, openUrlPort, relatedDetail, onReviewSources, onReviewPrivateApprove }: {
  scope: DetailScope; view: DetailView; port: DetailPanelPort; openUrlPort?: OpenUrlPort;
  relatedDetail?: DataPanelProps['relatedDetail'];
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
  return <DataPanel
    hostId={scope.hostId} space={scope.space} panelId={view.panel} nativeSession={scope.nativeSession}
    session={0} entry={viewEntry(view)} port={port} focused connected privateView pageAttempts={attempts}
    relatedDetail={relatedDetail} {...(onReviewSources === undefined ? {} : { onReviewSources })}
    onReviewPrivateApprove={onReviewPrivateApprove} {...(openUrlPort === undefined ? {} : { openUrlPort })}
  />;
}

export function DetailModal({ scope, views, port, openUrlPort, relatedDetail, onReviewSources, relatedNotice, claim, ownerIsLive, onClose }: DetailModalProps) {
  const id = useId();
  const [title] = useState(() => views[0]?.title || 'Detail');
  const [tabs] = useState(() => views.map((view) => view.title || 'Detail'));
  const pr = useRef(views.map(({ plugin }) => plugin.kind?.id).join() === 'combine/pr-detail,combine/checks,combine/diff');
  const multi = tabs.length > 1;
  const [index, setIndex] = useState(0);
  const [tabStop, setTabStop] = useState(0);
  const [review, setReview] = useState<{ panel: string; invoker: HTMLButtonElement } | null>(null);
  const [ownsFocus, setOwnsFocus] = useState(false);
  const reviewing = review !== null && views.some((view) => view.panel === review.panel) ? review : null;
  const returnFromReview = useRef<typeof review>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const backdrop = useRef<{ pointer: number; released: boolean } | null>(null);
  const claimRef = useRef(claim);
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
        onClose();
      } else trapDialogTab(event, dialog.current, heading.current);
    }
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose, ownsFocus, reviewing]);

  function moveTab(event: KeyboardEvent<HTMLButtonElement>, at: number) {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      if (!event.repeat && !event.nativeEvent.isComposing) setIndex(at);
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

  const view = views[index];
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
          if (close && reviewing === null) onClose();
        }}
      >
        <div className="detail-modal" ref={dialog} role="dialog" aria-modal={reviewing === null}
          aria-labelledby={`${id}-title`} data-testid="detail-modal"
          onKeyDown={(event) => {
            if (reviewing !== null || event.defaultPrevented) return;
            if (event.key === 'Escape') {
              event.preventDefault();
              event.stopPropagation();
              onClose();
            } else trapDialogTab(event, dialog.current, heading.current);
          }}
        >
          <header className="detail-modal-header">
            <h2 ref={heading} id={`${id}-title`} tabIndex={-1}>{title}</h2>
            <button type="button" data-testid="detail-close" onClick={onClose}>Close</button>
          </header>
          {relatedNotice != null && (
            <p className="layout-notice" role="status" data-testid="related-detail-notice">{relatedNotice}</p>
          )}
          {multi && (
            <div className="detail-modal-tabs" role="tablist" aria-label="Detail views">
              {tabs.map((tab, at) => (
                <button key={at} ref={(button) => { buttons.current[at] = button; }}
                  type="button" role="tab" id={`${id}-tab-${at}`} aria-controls={`${id}-view-${at}`}
                  aria-selected={at === index} tabIndex={at === tabStop ? 0 : -1}
                  onKeyDown={(event) => moveTab(event, at)}
                  onClick={() => { setTabStop(at); setIndex(at); }}
                >
                  {pr.current ? ['Detail', 'Checks', 'Diff'][at] : tab}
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
              {index === at && <DetailViewBody key={view.panel} scope={scope} view={view} port={port}
                relatedDetail={reviewing === null ? relatedDetail : undefined}
                {...(onReviewSources === undefined ? {} : { onReviewSources })}
                onReviewPrivateApprove={(invoker) => setReview({ panel: view.panel, invoker })}
                {...(openUrlPort === undefined ? {} : { openUrlPort })} />}
            </div>
          ))}
        </div>
      </div>
      {reviewing !== null && (
        <ApproveSheet hostId={scope.hostId} space={scope.space} panel={reviewing.panel} port={port} detail
          onClose={() => {
            returnFromReview.current = reviewing;
            setReview(null);
          }}
        />
      )}
    </>
  );
}
