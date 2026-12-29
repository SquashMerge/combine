/**
 * One web page in a tile (#458): what it is and may reach, the place its native view is drawn at, and
 * what stands there while it isn't. The page can draw none of this, so it can't pass for Combine.
 */
import { memo, useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent } from 'react';
import type { OpenUrlPort } from '../ipc/port';
import type { PanelSummary } from '../model/panels';
import type { PageConsoleLine, PageRef } from '../model/webPage';
import {
  anySite, canAllow, changesText, claimOf, filesText, madeBy, pageFace, sitesInShort, whyAsked, type PageOffer, type PagePhase,
} from '../model/webPanel';
import type { PageTile, WebPages } from '../panels/webPages';
import { ConfirmDialog } from './ConfirmDialog';
import { InsteadOfPage, PluginApproval, PluginName, PluginPageAside, PluginPageRun, type PluginPageActions } from './PluginPage';
import { shownError } from '../panels/dataPanelView';
import './webPage.css';

export interface WebPageProps {
  pages: WebPages;
  page: PageRef;
  summary: PanelSummary;
  host: { name: string; connected: boolean };
  /** The user pressed the page: its tile becomes the focused one. */
  onFocusTile: () => void;
  onModal?: ((open: boolean) => void) | undefined;
  openUrlPort?: OpenUrlPort | undefined;
  /** Set for a plugin's page, which is approved with its panel. */
  plugin?: PluginPageActions;
}

const OFFERS: Record<Exclude<PageOffer, null>, string> = { load: 'Load', reload: 'Reload', retry: 'Try again' };

export function Globe() {
  return (
    <svg className="web-globe" aria-hidden="true" width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.3">
      <circle cx="7" cy="7" r="5.6" />
      <ellipse cx="7" cy="7" rx="2.5" ry="5.6" />
      <path d="M1.4 7h11.2" />
    </svg>
  );
}

/** The tab that shows the page, which has the keyboard while the page doesn't. */
const tabOf = (hole: Element): HTMLElement | null =>
  (hole.closest('.web-tile') ?? hole.closest('.tile'))?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ?? null;

/**
 * Leaves the focus of Combine's page at the page's tab. While a page has the keyboard, no terminal may
 * keep it: when the page ends, the next key goes to whatever has it here.
 */
function restFocus(hole: Element): void {
  const tab = tabOf(hole);
  if (tab !== null) tab.focus({ preventScroll: true });
  else if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
}

/** The next item of an open menu, for its arrow keys. */
function moveInMenu(event: KeyboardEvent<HTMLElement>): void {
  const step = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
  if (step === 0) return;
  event.preventDefault();
  const items = [...event.currentTarget.querySelectorAll('button')];
  const at = items.findIndex((item) => item === document.activeElement);
  items[(at + step + items.length) % items.length]?.focus();
}

const EDGE = 8;

/** Puts a menu at its button, on the side with room for it. It lies over the tile, which may be lower. */
function placeMenu(menu: HTMLElement, button: HTMLElement): void {
  const { top, bottom, right } = button.getBoundingClientRect();
  const [above, below] = [top - EDGE, window.innerHeight - bottom - EDGE];
  const up = menu.scrollHeight > below && above > below;
  menu.style.top = up ? 'auto' : `${bottom}px`;
  menu.style.bottom = up ? `${window.innerHeight - top}px` : 'auto';
  menu.style.right = `${Math.max(EDGE, document.documentElement.clientWidth - right)}px`;
  menu.style.maxHeight = `${Math.max(0, up ? above : below)}px`;
}

interface MenuItem {
  label: string;
  title?: string | undefined;
  disabled?: boolean;
  act: () => void;
}

/** A button with a short menu under it. The menu lies over the page, which goes below for it. */
export function WebMenu({ label, text, items }: { label: string; text: string; items: readonly MenuItem[] }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!open) return;
    if (menu.current !== null && button.current !== null) placeMenu(menu.current, button.current);
    menu.current?.querySelector('button')?.focus();
    const outside = (event: Event): void => {
      if (event.target instanceof Node && root.current?.contains(event.target) !== true) setOpen(false);
    };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside);
    // A press on a page of its own view reaches no element here; Combine's page loses the focus.
    const left = (): void => setOpen(false);
    window.addEventListener('blur', left);
    window.addEventListener('resize', left);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside);
      window.removeEventListener('blur', left);
      window.removeEventListener('resize', left);
    };
  }, [open]);
  return (
    // A press moves no focus: WebKit would take it from the menu to what lies around it, which
    // closes the menu before the button is let go.
    <div className="web-menu" ref={root} onMouseDown={(event) => event.preventDefault()}>
      <button ref={button} type="button" aria-label={label} title={label} aria-haspopup="menu" aria-expanded={open} onClick={() => {
        if (open) button.current?.focus();
        setOpen(!open);
      }}>{text}</button>
      {open && (
        <div
          ref={menu}
          role="menu"
          aria-label={label}
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.preventDefault();
              event.stopPropagation();
              setOpen(false);
              button.current?.focus();
            } else moveInMenu(event);
          }}
        >
          {items.map(({ label: name, title, disabled = false, act }) => (
            <button key={name} type="button" role="menuitem" title={title} aria-disabled={disabled || undefined} onClick={() => {
              // Not `disabled`: WebKit tells no element of a press on such a button, and moves the focus.
              if (disabled) return;
              setOpen(false);
              button.current?.focus();
              act();
            }}>{name}</button>
          ))}
        </div>
      )}
    </div>
  );
}

function Sites({ hosts, fresh = [] }: { hosts: readonly string[]; fresh?: readonly string[] }) {
  if (anySite(hosts)) return <p className="web-sites" data-any="true">It may reach <strong>any site</strong> on the internet.</p>;
  if (hosts.length === 0) return <p className="web-sites">It has no internet.</p>;
  return (
    <div className="web-sites">
      <p>It may reach these sites:</p>
      <ul>
        {hosts.map((host) => <li key={host}><code>{host}</code>{fresh.includes(host) && <span className="web-new"> new</span>}</li>)}
      </ul>
    </div>
  );
}

/** How long a card is on screen before its button takes a press. */
export const CARD_READ_MS = 1000;

function ApprovalCard({ summary, deciding, problem, connected, onAllow }: {
  summary: PanelSummary;
  deciding: boolean;
  problem: string | null;
  connected: boolean;
  onAllow: (version: string, changes: boolean) => void;
}) {
  const id = useId();
  const { page } = summary;
  // The version on the card: a click approves this one, and none that came in meanwhile.
  const version = page?.version ?? null;
  // Every change of what the card says is another question, also one that brings back an earlier
  // answer: nothing is ticked, and the button waits until the user has had the time to look, since
  // the press may have been meant for the one before.
  const says = JSON.stringify([summary.createdBy, page]);
  const [asked, setAsked] = useState({ says, turn: 0 });
  const [changes, setChanges] = useState(false);
  const [read, setRead] = useState(-1);
  const { turn } = asked;
  if (says !== asked.says) {
    setAsked({ says, turn: turn + 1 });
    setChanges(false);
  }
  useEffect(() => {
    const timer = setTimeout(() => setRead(turn), CARD_READ_MS);
    return () => clearTimeout(timer);
  }, [turn]);
  if (page === undefined || page.ask === null) return null;
  const changed = changesText(page);
  const unread = read !== turn;
  return (
    <section className="web-card" aria-labelledby={id}>
      <h2 id={id}>Open this page?</h2>
      <p className="web-changed" role="status">{turn > 0 ? 'This page changed while this card was open.' : ''}</p>
      <p>{whyAsked(page.ask)}</p>
      <p className="web-card-by">{claimOf(summary.createdBy, page)} {filesText(page)}.</p>
      {changed !== null && <p>Changed: {changed}</p>}
      <Sites hosts={page.hosts} fresh={page.newHosts} />
      {canAllow(page) && (
        <label>
          <input type="checkbox" checked={changes} disabled={deciding} onChange={(event) => setChanges(event.target.checked)} />
          Allow changes: later versions open without asking
        </label>
      )}
      {page.problem !== null && <p role="alert">{page.problem}</p>}
      {problem !== null && <p role="alert">{problem}</p>}
      {canAllow(page) && (
        <div className="confirm-actions">
          <button
            type="button"
            disabled={deciding || !connected}
            aria-disabled={unread || undefined}
            onClick={() => version !== null && !unread && onAllow(version, changes)}
          >
            {deciding ? 'Opening…' : 'Open page'}
          </button>
        </div>
      )}
    </section>
  );
}

/** Has the page drawn in the element `hole` is given to, for as long as that is there. */
export function usePageHole(pages: WebPages, { hostId, space, panel }: PageRef, onFocusTile: () => void) {
  const hole = useRef<HTMLDivElement>(null);
  const tile = useRef<PageTile | null>(null);
  const focusTile = useRef(onFocusTile);
  focusTile.current = onFocusTile;
  useLayoutEffect(() => {
    if (hole.current === null) return;
    const place = hole.current;
    const mine: PageTile = {
      hole: place,
      onPress: () => {
        focusTile.current();
        restFocus(place);
      },
      onLeave: () => restFocus(place),
    };
    tile.current = mine;
    return pages.attach({ hostId, space, panel }, mine);
  }, [pages, hostId, space, panel]);
  return { hole, tile };
}

/** Tells the window while a question or a dialog is open here, which no shortcut may go past. */
export function useModal(open: boolean, onModal: ((open: boolean) => void) | undefined): void {
  const tell = useRef(onModal);
  useLayoutEffect(() => { tell.current = onModal; });
  useLayoutEffect(() => {
    if (!open) return;
    tell.current?.(true);
    return () => tell.current?.(false);
  }, [open]);
}

export function PageHangs({ pages, page }: { pages: WebPages; page: PageRef }) {
  return (
    <div className="web-row" role="status">
      <span>Not responding.</span>
      <button type="button" onClick={() => pages.reload(page)}>Reload</button>
      <button type="button" onClick={() => pages.stop(page)}>Stop</button>
    </div>
  );
}

/** A link that leads out of the page. Only the user opens it. */
export function PageLink({ pages, page, link, openUrlPort }: {
  pages: WebPages;
  page: PageRef;
  link: string | null;
  openUrlPort: OpenUrlPort | undefined;
}) {
  const [failed, setFailed] = useState(false);
  useLayoutEffect(() => setFailed(false), [link]);
  if (link === null) return null;
  return (
    <div className="web-row" role="status">
      <span className="web-link" title={link}>{failed ? "Couldn't open " : 'A link leads to '}<code>{link}</code></span>
      {openUrlPort !== undefined && (
        <button type="button" onClick={() => {
          void openUrlPort.openUrl(link).then((opened) => {
            if (opened === false) setFailed(true);
            else if (pages.view(page).link === link) pages.dismissLink(page);
          });
        }}>Open in browser</button>
      )}
      <button type="button" aria-label="Dismiss the link" onClick={() => pages.dismissLink(page)}>×</button>
    </div>
  );
}

export function PageConsole({ lines }: { lines: readonly PageConsoleLine[] }) {
  const [open, setOpen] = useState(false);
  const errors = lines.filter(({ level }) => level === 'error').length;
  const last = lines.at(-1);
  if (last === undefined) return null;
  return (
    <div className="web-console">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span>Console: {lines.length}{errors > 0 && <span className="web-errors">, {errors} {errors === 1 ? 'error' : 'errors'}</span>}</span>
      </button>
      {open ? (
        <ol aria-label="The page's console">
          {lines.map((line, at) => <li key={at} data-level={line.level}>{line.text}</li>)}
        </ol>
      ) : <span className="web-last" data-level={last.level}>{last.text}</span>}
    </div>
  );
}

export const isUnsandboxed = (phase: PagePhase): boolean => phase.type === 'loaded' && phase.unsandboxed === true;

/** Says in the page's line that WebKit's sandbox isn't there. A press explains it. */
export function Unsandboxed({ open, onOpen }: { open: boolean; onOpen: (open: boolean) => void }) {
  return <button type="button" className="web-reach" aria-expanded={open} onClick={() => onOpen(!open)}>without sandbox</button>;
}

export const WebPage = memo(function WebPage({ pages, page, summary, host, onFocusTile, openUrlPort, onModal, plugin }: WebPageProps) {
  const { hostId, space, panel } = page;
  const view = useSyncExternalStore(pages.subscribe, () => pages.view(page));
  const { hole, tile } = usePageHole(pages, page, onFocusTile);
  const [sites, setSites] = useState(false);
  const [sandbox, setSandbox] = useState(false);
  const [clearing, setClearing] = useState(false);
  useModal(clearing, onModal);
  const ref: PageRef = { hostId, space, panel };

  const info = summary.page ?? null;
  const here = view.tile === null || view.tile === tile.current;
  const face = pageFace(view.phase, info, host);
  const agent = here ? view.agent : null;
  // The page that is shown may be an older version, with other sites than the panel names by now.
  const hosts = view.sites ?? info?.hosts ?? [];
  const unsandboxed = here && isUnsandboxed(view.phase);
  const offer = (what: Exclude<PageOffer, null>): void => {
    if (what === 'load') pages.load(ref);
    else pages.reload(ref);
  };
  // Why a plugin's page can't be opened yet is said of its panel.
  const waits = plugin !== undefined && host.connected && view.phase.type === 'waiting' && summary.error !== null;
  const body = !here ? (
    <div className="web-words" role="status">
      <p>This page is shown in another tile.</p>
      <button type="button" onClick={() => tile.current !== null && pages.showHere(ref, tile.current)}>Show here</button>
    </div>
  ) : face.type === 'card' && plugin !== undefined ? (
    <PluginApproval summary={summary} connected={host.connected} onReviewApprove={plugin.onReviewApprove} />
  ) : face.type === 'card' ? (
    <ApprovalCard
      summary={summary}
      deciding={view.deciding}
      problem={view.problem}
      connected={host.connected}
      onAllow={(version, changes) => pages.decide(ref, { type: 'approve', version, changes })}
    />
  ) : face.type === 'words' ? (
    <div className="web-words" role="status">
      <p className={face.type === 'words' && view.phase.type === 'loading' ? 'web-loading' : undefined}>{face.text}</p>
      {face.detail !== null && <p className="web-detail">{face.detail}</p>}
      {face.detail === null && waits && <p className="web-detail">{shownError(summary.error?.message ?? '')}</p>}
      {face.offer !== null && <button type="button" onClick={() => offer(face.offer!)}>{OFFERS[face.offer]}</button>}
      {plugin !== undefined && view.phase.type === 'failed' && (
        <InsteadOfPage summary={summary} problem={view.phase.problem} actions={plugin} />
      )}
    </div>
  ) : null;

  return (
    <div className="web-page" data-panel-id={panel} data-drawn={here && view.drawn ? 'true' : undefined}>
      <div className="web-head">
        <Globe />
        <span className="web-title" title={summary.title ?? panel}>{summary.title ?? panel}</span>
        {/* In place of what stands here else, so that the page keeps its size under the agent's steps. */}
        <span className="web-by" role="status" data-agent={agent !== null ? 'true' : undefined} title={agent ?? undefined}>
          {agent !== null ? `${agent} is using this page` : ''}
        </span>
        {agent !== null && (
          <button type="button" className="web-agent-stop" title="The agent leaves the page to you" onClick={() => pages.stopAgent(ref)}>Stop</button>
        )}
        {agent === null && (plugin === undefined ? <span className="web-by">{madeBy(summary.createdBy, info)}</span>
          : <PluginName reference={summary.plugin?.reference ?? ''} />)}
        {agent === null && info !== null && (
          <button type="button" className="web-reach" data-any={anySite(hosts) ? 'true' : undefined} aria-expanded={sites}
            title="The sites this page may reach" onClick={() => setSites(!sites)}>{sitesInShort(hosts)}</button>
        )}
        {agent === null && unsandboxed && <Unsandboxed open={sandbox} onOpen={setSandbox} />}
        <WebMenu label="Page actions" text="⋯" items={[
          { label: 'Reload', act: () => pages.reload(ref) },
          { label: 'Stop the page', act: () => pages.stop(ref) },
          ...(plugin !== undefined ? [] : [{
            label: 'Stop allowing this page',
            disabled: !host.connected || info === null || info.ask !== null,
            title: host.connected ? undefined : `${host.name} isn't connected`,
            act: () => pages.decide(ref, { type: 'revoke' }),
          }]),
          { label: 'Clear page data…', act: () => setClearing(true) },
        ]} />
      </div>
      {sites && <div className="web-row"><Sites hosts={hosts} /></div>}
      {sandbox && unsandboxed && (
        <div className="web-row"><span>WebKit&apos;s extra sandbox isn&apos;t available here. The page is held to its sites all the same.</span></div>
      )}
      {here && view.hangs && <PageHangs pages={pages} page={ref} />}
      {here && view.newer && (
        <div className="web-row" role="status">
          <span>New version.</span>
          <button type="button" onClick={() => pages.reload(ref)}>Reload</button>
        </div>
      )}
      {here && view.phase.type === 'loaded' && info !== null && info.problem !== null && (
        <div className="web-row" role="status"><span>The page&apos;s files can&apos;t be used, so it stays as it was: {info.problem}</span></div>
      )}
      {here && plugin !== undefined && view.phase.type === 'loaded' && <PluginPageAside summary={summary} host={host} unsettled={view.unsettled} />}
      {here && plugin !== undefined && view.phase.type === 'loaded' && host.connected && <PluginPageRun summary={summary} actions={plugin} />}
      {here && <PageLink pages={pages} page={ref} link={view.link} openUrlPort={openUrlPort} />}
      {here && face.type !== 'card' && view.problem !== null && (
        <div className="web-row" role="alert"><span>{view.problem}</span></div>
      )}
      {view.cleared && <div className="web-row" role="status"><span>The page&apos;s data was cleared.</span></div>}
      {view.notCleared !== null && (
        <div className="web-row" role="alert"><span>The page&apos;s data may still be there: {view.notCleared}</span></div>
      )}
      <div className="web-hole" ref={hole}>{here && view.drawn ? null : body}</div>
      {here && <PageConsole lines={view.lines} />}
      {clearing && (
        <ConfirmDialog
          title="Clear page data?"
          text={`What ${summary.title ?? panel} keeps in this app is deleted. Its files stay, and so does what it saved on its host.`}
          confirmLabel="Clear"
          danger
          onCancel={() => setClearing(false)}
          onConfirm={() => {
            setClearing(false);
            pages.clearData(ref);
          }}
        />
      )}
    </div>
  );
});
