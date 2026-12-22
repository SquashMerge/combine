import { type MouseEvent, type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import type { PluginManagementPort } from '../ipc/port';
import type { HostsSnapshot } from '../model/hosts';
import type { HostId } from '../model/ids';
import {
  type InstalledPlugin, type PluginHome, type PluginOutcome, type PluginPreview, type PluginRefusalCode,
  type PluginReview, type RemovedSource, type SourceReview,
  isPluginFolder, pluginHostTarget,
} from '../model/pluginManagement';
import { ManagementFailure } from '../model/spaceManagement';
import { trapDialogTab } from './ApproveSheet';
import './plugins.css';

/*
 * Every string from a host is shown through `visible`. Paths, file and skipped paths, panel
 * titles, names, labels, kinds, `env_names`, `bearer_env`, guidance and messages arrive raw.
 * A source's `command`, `url`, `cwd`, `details` and tool names, a removed source's included, arrive
 * as the terminal prints them, which `visible` leaves unchanged.
 */
const HIDDEN = /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Zl}\p{Zp}\u115F\u1160\u3164\uFFA0\u2800]|(?! )\p{Zs}/gu;

/** `value` with its control, direction-changing and blank characters written out. */
function visible(value: string, multiline = false): string {
  return value.replace(HIDDEN, (ch) => {
    if (ch === '\n') return multiline ? ch : '\\n';
    if (ch === '\r') return '\\r';
    if (ch === '\t') return '\\t';
    return `\\u{${(ch.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, '0')}}`;
  });
}

function Host({ value }: { value: string }) {
  return <bdi>{visible(value)}</bdi>;
}

function Names({ values }: { values: readonly string[] }) {
  return values.map((value, index) => (
    <span key={index}>{index > 0 && ', '}<Host value={value} /></span>
  ));
}

const busyText = (host: string) => `Another plugin change is in progress on ${host}. Try again in a moment.`;
const outdatedText = (host: string) =>
  `Combine's command line on ${host} is missing or out of date. Install the current release there, then try again.`;
const unavailableText = (host: string) => `Combine couldn't read plugins on ${host}. Nothing was changed. Try again.`;
const unknownText = (host: string) =>
  `Combine lost contact before ${host} answered. The change may or may not have been made. Check the list.`;
const unclearText = (host: string) =>
  `Combine didn't get a clear answer from ${host}. The change may or may not have been made. Check the list.`;
const reconnectedText = (host: string) => `${host}'s connection changed. Nothing was sent. Review it again.`;

function tooLargeText(host: string, uninstall: boolean, confirmed: boolean): string {
  const commands = uninstall ? 'combine plugin uninstall' : 'combine plugin install or combine approvals';
  return `This is too large to show here.${confirmed ? ' Nothing was done.' : ''} On ${host}, use ${commands} instead.`;
}

function refusalLines(
  host: string, code: PluginRefusalCode, message: string | null, heading: string, uninstall = false,
): string[] {
  switch (code) {
    case 'changed':
      return [`Something changed on ${host} since you opened this. Nothing was done. Review it again.`];
    case 'expired':
      return ['This review is out of date. Nothing was done. Review it again.'];
    case 'busy':
      return [busyText(host)];
    case 'too_large':
      return [tooLargeText(host, uninstall, false)];
    case 'unavailable':
      return [unavailableText(host)];
    case 'update_combine':
      return [outdatedText(host)];
    case 'refused':
      return message === null ? [heading] : [heading, message];
  }
}

/** A refused confirm. `unavailable` and `update_combine` were sent to change something and didn't. */
function confirmRefusalLines(
  host: string, code: PluginRefusalCode, message: string | null, uninstall: boolean,
): string[] {
  if (code === 'too_large') return [tooLargeText(host, uninstall, true)];
  const heading = `Can't do that on ${host}.`;
  if (code === 'unavailable') return [heading, 'Nothing was done. Try again.'];
  if (code === 'update_combine') return [heading, `Nothing was done. ${outdatedText(host)}`];
  return refusalLines(host, code, message, heading);
}

/** A list or preview that got no answer. It changes nothing, whatever reached the host. */
function readFailureLines(host: string, error: unknown): string[] {
  if (!(error instanceof ManagementFailure) || error.effect !== 'not_sent') return [unavailableText(host)];
  return error.code === 'busy' ? [busyText(host)] : notSentLines(host, error);
}

function notSentLines(host: string, error: ManagementFailure): string[] {
  return [error.code === 'host_changed' ? reconnectedText(host) : `Nothing was sent. ${error.message}`];
}

export interface PluginsNotice {
  hostId: HostId;
  lines: readonly string[];
  error: boolean;
  /** Offered with the lines: the review of an installed folder's sources. */
  review?: PluginPreview;
}

/** `pinned` lines stay out of the scrolling text, so no scroll position can hide them. */
function Lines({ lines, error, pinned = false, children }: {
  lines: readonly string[]; error: boolean; pinned?: boolean; children?: ReactNode;
}) {
  const className = [pinned && 'plugins__notice', error && 'plugins__problem'].filter(Boolean).join(' ');
  return (
    <div className={className || undefined} role={error ? 'alert' : 'status'} tabIndex={pinned ? 0 : undefined}>
      {lines.map((line, index) => <p key={index} className="plugins__prose">{visible(line, true)}</p>)}
      {children}
    </div>
  );
}

/** The keys that activate a focused button. */
const isActivationKey = (key: string) => key === 'Enter' || key === ' ';

const ARROW_SCROLL_PX = 40;

/** The arrows move between the list's actions, and otherwise scroll the dialog's text. */
function onArrow(event: KeyboardEvent, frame: HTMLElement, asking: boolean): void {
  const target = event.target as HTMLElement;
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  // These take the arrows themselves; a focused notice does when it has text to scroll.
  if (target.matches('input, select, textarea')) return;
  if (target.matches('.plugins__notice') && target.scrollHeight > target.clientHeight) return;
  const down = event.key === 'ArrowDown';
  const options = asking ? [] : [...frame.querySelectorAll<HTMLElement>('[data-plugins-option]')];
  if (options.length > 0) {
    event.preventDefault();
    const at = options.indexOf(target);
    const next = at < 0 ? (down ? 0 : options.length - 1)
      : (at + (down ? 1 : options.length - 1)) % options.length;
    options[next]?.focus();
    return;
  }
  const scroll = [...frame.querySelectorAll<HTMLElement>('[data-plugins-scroll]')]
    .find((region) => region.closest('[hidden]') === null);
  // A focused scroll region scrolls by itself.
  if (scroll === undefined || target === scroll) return;
  event.preventDefault();
  scroll.scrollTop += down ? ARROW_SCROLL_PX : -ARROW_SCROLL_PX;
  if (target === frame || !frame.contains(target)) scroll.focus();
}

function Frame({ title, description, onEscape, children }: {
  title: ReactNode;
  /** Set while a review is asked: the dialog is then an alert dialog that this describes. */
  description?: string;
  onEscape(): void;
  children: ReactNode;
}) {
  const titleId = useId();
  const frame = useRef<HTMLElement>(null);
  const asking = description !== undefined;

  function onKey(event: KeyboardEvent) {
    const root = frame.current;
    if (root === null || event.defaultPrevented || event.isComposing) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onEscape();
    } else if (event.key === 'Tab') {
      trapDialogTab(event, root, root);
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      onArrow(event, root, asking);
    } else if (event.repeat && event.target instanceof HTMLButtonElement && isActivationKey(event.key)) {
      event.preventDefault();
    }
  }

  // The focused element can go with a redraw, which leaves the keys on the page's body.
  useEffect(() => {
    function outside(event: KeyboardEvent) {
      if (event.target instanceof Node && !frame.current?.contains(event.target)) onKey(event);
    }
    document.addEventListener('keydown', outside);
    return () => document.removeEventListener('keydown', outside);
  });

  return (
    <div
      className="confirm-backdrop plugins-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) event.preventDefault();
      }}
    >
      <section
        ref={frame}
        className="confirm-close plugins"
        data-testid={asking ? 'plugins-review' : 'plugins-screen'}
        role={asking ? 'alertdialog' : 'dialog'}
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description}
        tabIndex={-1}
        onKeyDown={(event) => onKey(event.nativeEvent)}
      >
        <h2 id={titleId}>{title}</h2>
        {children}
      </section>
    </div>
  );
}

/** A review asked for as the screen opens, by a failed panel's Review sources. */
export interface PluginsOpening {
  preview: PluginPreview;
  keyHeld: boolean;
}

interface PluginsProps {
  initialHost: HostId | null;
  initialReview: PluginsOpening | null;
  snapshot: HostsSnapshot;
  currentHosts(): HostsSnapshot | null;
  isOpen(): boolean;
  enterHeld(): boolean;
  port: PluginManagementPort;
  onDismiss(): void;
}

/** The folder field, kept while a reconnect replaces the screen around it. */
interface FolderDraft {
  text: string;
  focused: boolean;
  selection: [number, number];
}

/**
 * A click or key press this soon after a failed, partial or unknown result was meant for what was
 * there before the screen changed.
 */
export const LATE_CLICK_MS = 1000;

const noFolder = (): FolderDraft => ({ text: '', focused: false, selection: [0, 0] });

/** The Plugins screen: what a chosen host has installed, and every change to it through a review. */
export function Plugins(props: PluginsProps) {
  const { snapshot, onDismiss } = props;
  const [choice, setChoice] = useState({ hostId: props.initialHost, revision: 0 });
  // At most one for each host. One for a host that isn't chosen hasn't been seen.
  const [notices, setNotices] = useState<readonly PluginsNotice[]>([]);
  // A confirm can end after the choice has moved on, through the functions of an older render.
  const chosen = useRef(choice.hostId);
  chosen.current = choice.hostId;
  const problemAt = useRef(-Infinity);
  // Whether the current run of clicks began after the list's buttons were shown.
  const runBeganOnList = useRef(false);
  const opening = useRef(props.initialReview);
  const hostSelect = useRef<HTMLSelectElement>(null);
  const folder = useRef(noFolder());
  const host = snapshot.hosts.find((entry) => entry.hostId === choice.hostId);
  const target = pluginHostTarget(host);
  const key = JSON.stringify([choice.revision, target?.expected.connectionNumber ?? null]);

  // Declared after the effects of the host's view, which may already have put the focus on a review.
  useLayoutEffect(() => {
    if (document.activeElement?.closest('.plugins') == null) hostSelect.current?.focus();
  }, [key]);
  // A review asked for on a host that isn't there never opens by itself later.
  useLayoutEffect(() => {
    if (target === null) opening.current = null;
  }, []);

  const selector = (
    <label className="plugins__field">
      Host
      <select
        ref={hostSelect}
        data-testid="plugins-host"
        value={choice.hostId ?? ''}
        onChange={(event) => {
          const hostId = snapshot.hosts.find((entry) => entry.hostId === event.target.value)?.hostId ?? null;
          opening.current = null;
          folder.current = noFolder();
          // What the host being left says has been seen.
          if (choice.hostId !== null) showNotice(choice.hostId, null);
          problemAt.current = -Infinity;
          setChoice((current) => ({ hostId, revision: current.revision + 1 }));
        }}
      >
        <option value="">Choose a host</option>
        {snapshot.hosts.map((entry) => entry.hostId === null ? null : (
          <option key={entry.hostId} value={entry.hostId}>{visible(entry.name)}</option>
        ))}
      </select>
    </label>
  );
  const shown = notices.find((notice) => notice.hostId === choice.hostId) ?? null;
  const elsewhere = notices.map((notice) => {
    const where = snapshot.hosts.find((entry) => entry.hostId === notice.hostId);
    if (where === undefined || notice.hostId === choice.hostId) return null;
    return (
      <p key={notice.hostId} className={notice.error ? 'plugins__problem' : undefined} role="status">
        A plugin change on <Host value={where.name} /> ended while you viewed another host. Choose{' '}
        <Host value={where.name} /> to see the result.
      </p>
    );
  });

  function showNotice(hostId: HostId, next: PluginsNotice | null) {
    if (hostId === chosen.current) problemAt.current = next?.error === true ? performance.now() : -Infinity;
    setNotices((current) => {
      const rest = current.filter((notice) => notice.hostId !== hostId);
      return next === null ? rest : [...rest, next];
    });
  }

  // Heard before the click acts, so a click that brings the buttons back does not count for them.
  useEffect(() => {
    const first = (event: globalThis.MouseEvent) => { if (event.detail === 1) runBeganOnList.current = true; };
    document.addEventListener('click', first, true);
    return () => document.removeEventListener('click', first, true);
  }, []);
  const listShown = () => { runBeganOnList.current = false; };
  useLayoutEffect(listShown, [target === null]);

  /**
   * Whether Done or Reload list must not act, which sit where confirm was: for the rest of a
   * double click begun before they were shown, and just after a problem.
   */
  function strayClick(event: MouseEvent): boolean {
    if (event.detail > 1 && !runBeganOnList.current) return true;
    return performance.now() - problemAt.current < LATE_CLICK_MS;
  }

  if (host === undefined || target === null) {
    return (
      <Frame key={key} title="Plugins" onEscape={onDismiss}>
        <div className="plugins__view">
          {shown !== null && <Lines lines={shown.lines} error={shown.error} pinned />}
          {elsewhere}
          <div className="plugins__scroll">
            {selector}
            <div className="plugins__body" data-plugins-scroll="">
              {host !== undefined && <p role="status"><Host value={host.name} /> is not connected.</p>}
              {host !== undefined && (folder.current.focused || folder.current.text !== '') && (
                <FolderForm hostName={host.name} draft={folder.current} connected={null} />
              )}
            </div>
          </div>
          <div className="confirm-actions">
            <button type="button" onClick={(event) => { if (!strayClick(event)) onDismiss(); }}>Done</button>
          </div>
        </div>
      </Frame>
    );
  }
  return (
    <HostPlugins
      key={key}
      {...props}
      hostId={host.hostId!}
      hostName={host.name}
      connectionNumber={target.expected.connectionNumber}
      selector={selector}
      folder={folder.current}
      notice={shown}
      elsewhere={elsewhere}
      onNotice={(next) => showNotice(next?.hostId ?? host.hostId!, next)}
      strayClick={strayClick}
      onListShown={listShown}
      takeOpening={() => {
        const first = opening.current;
        opening.current = null;
        return first;
      }}
    />
  );
}

type Listed = Extract<PluginOutcome, { type: 'listed' }>;

interface Asked {
  serial: number;
  of: PluginPreview;
  reply:
    | null
    | { type: 'ready'; offer: Extract<PluginOutcome, { type: 'review' }>['offer']; review: PluginReview }
    | { type: 'failed'; lines: readonly string[] };
}

type HostPluginsProps = Pick<PluginsProps, 'currentHosts' | 'isOpen' | 'enterHeld' | 'port' | 'onDismiss'> & {
  hostId: HostId;
  hostName: string;
  connectionNumber: string;
  selector: ReactNode;
  folder: FolderDraft;
  notice: PluginsNotice | null;
  /** Says which other hosts have a result waiting. */
  elsewhere: ReactNode;
  /** Null clears this host's notice. */
  onNotice(notice: PluginsNotice | null): void;
  strayClick(event: MouseEvent): boolean;
  onListShown(): void;
  takeOpening(): PluginsOpening | null;
};

function HostPlugins({
  hostId, hostName, connectionNumber, currentHosts, isOpen, enterHeld, port, selector, folder, notice,
  elsewhere, onNotice, strayClick, onListShown, onDismiss, takeOpening,
}: HostPluginsProps) {
  const name = visible(hostName);
  const [list, setList] = useState<Listed | null>(null);
  const [listProblem, setListProblem] = useState<readonly string[] | null>(null);
  const [reading, setReading] = useState(false);
  const [asked, setAsked] = useState<Asked | null>(null);
  const [pending, setPending] = useState(false);
  const [busy, setBusy] = useState(false);
  const live = useRef(true);
  const serial = useRef(0);
  const listRead = useRef<AbortController | null>(null);
  const reviewRead = useRef<AbortController | null>(null);
  const stale = useRef(true);
  const confirming = useRef(false);
  const heldKey = useRef(false);
  const opener = useRef<HTMLElement | null>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const done = useRef<HTMLButtonElement>(null);
  const noticeReview = useRef<HTMLButtonElement>(null);
  const offerFocus = useRef(false);
  const summary = useId();
  const asking = asked !== null;
  const offering = notice?.review !== undefined;
  const isLive = () => live.current && isOpen();

  /** Built as the request is made: a restarted herdr-core changes it under the same connection. */
  function targetNow() {
    const target = pluginHostTarget(currentHosts()?.hosts.find((host) => host.hostId === hostId));
    return target?.expected.connectionNumber === connectionNumber ? target : null;
  }

  function load() {
    const target = targetNow();
    if (target === null || !isLive()) return;
    listRead.current?.abort();
    const controller = new AbortController();
    listRead.current = controller;
    stale.current = false;
    setReading(true);
    setListProblem(null);
    const current = () => isLive() && !controller.signal.aborted;
    port.request(target, { type: 'list' }, { signal: controller.signal, isCurrent: current }).then((outcome) => {
      if (!current()) return;
      listRead.current = null;
      setReading(false);
      if (outcome.type === 'listed') setList(outcome);
      else {
        setList(null);
        if (outcome.type === 'refused') {
          setListProblem(refusalLines(name, outcome.code, outcome.message, `Can't read plugins on ${name}.`));
        }
      }
    }, (error: unknown) => {
      if (!current()) return;
      listRead.current = null;
      setReading(false);
      setList(null);
      setListProblem(readFailureLines(name, error));
    });
  }

  function preview(of: PluginPreview, keyHeld: boolean) {
    const target = targetNow();
    if (target === null || !isLive() || confirming.current) return;
    // Nothing redraws the list under a review: a list still on its way is read again afterwards.
    if (listRead.current !== null) {
      listRead.current.abort();
      listRead.current = null;
      stale.current = true;
      setReading(false);
    }
    reviewRead.current?.abort();
    const controller = new AbortController();
    reviewRead.current = controller;
    const id = ++serial.current;
    heldKey.current = keyHeld;
    setBusy(false);
    setAsked({ serial: id, of, reply: null });
    const current = () => isLive() && !controller.signal.aborted;
    const answer = (reply: Asked['reply']) => setAsked((shown) => shown?.serial === id ? { ...shown, reply } : shown);
    const heading = of.type === 'folder' ? `Can't review that folder on ${name}.`
      : `Can't review ${visible(of.target.name)} on ${name}.`;
    port.request(target, { type: 'preview', of }, { signal: controller.signal, isCurrent: current }).then((outcome) => {
      if (!current()) return;
      if (outcome.type === 'review') answer({ type: 'ready', offer: outcome.offer, review: outcome.review });
      else if (outcome.type === 'refused') {
        // The list may be behind what made the host refuse.
        stale.current = true;
        const lines = refusalLines(name, outcome.code, outcome.message, heading, of.type === 'uninstall');
        answer({ type: 'failed', lines });
      }
    }, (error: unknown) => {
      if (current()) answer({ type: 'failed', lines: readFailureLines(name, error) });
    });
  }

  /** A review asked for by a click in the list. */
  function ask(of: PluginPreview, button: HTMLElement | null, keyHeld: boolean) {
    onNotice(null);
    opener.current = button;
    preview(of, keyHeld);
  }

  const askOn = (of: PluginPreview) => (event: MouseEvent<HTMLButtonElement>) =>
    ask(of, event.currentTarget, event.detail === 0 && enterHeld());

  function closeReview() {
    reviewRead.current?.abort();
    setAsked(null);
    setBusy(false);
    if (stale.current) load();
  }

  /** Ends the review with what happened, and reads the list again. */
  function finish(lines: readonly string[], error: boolean, review?: PluginPreview) {
    onNotice({ hostId, lines, error, ...(review === undefined ? {} : { review }) });
    if (!isLive()) return;
    stale.current = true;
    opener.current = done.current;
    if (review !== undefined) {
      offerFocus.current = true;
      // The key that confirmed, still held, cannot also press the button offered next.
      heldKey.current = enterHeld();
    }
    setAsked(null);
    setBusy(false);
    load();
  }

  function settled(of: PluginPreview, review: PluginReview, outcome: PluginOutcome) {
    switch (outcome.type) {
      case 'done': {
        const release = outcome.release ?? review.release;
        const [line = '', ...rest] = doneLines(review, release, outcome.guidance);
        // A folder install approves nothing. Its source review waits to be asked for, so that it
        // never takes the place of the button just clicked.
        if (of.type === 'folder' && outcome.needs_approval) {
          finish([`${line} Its sources need your attention.`, ...rest], false, { type: 'sources', target: review.target });
        } else finish([line, ...rest], false);
        return;
      }
      case 'partial':
        finish([outcome.message, 'Check the list below.'], true);
        return;
      case 'refused':
        if (outcome.code === 'busy') setBusy(true);
        else finish(confirmRefusalLines(name, outcome.code, outcome.message, review.type === 'uninstall'), true);
        return;
      default:
        finish([targetNow() === null ? unknownText(name) : unclearText(name)], true);
    }
  }

  function confirm(event: MouseEvent<HTMLButtonElement>) {
    // Nor the second click of a double click, nor the key that opened the review.
    if (event.detail > 1 || (heldKey.current && event.detail === 0)) return;
    if (asked?.reply?.type !== 'ready' || asked.reply.offer === null || confirming.current) return;
    const { of, reply: { offer, review } } = asked;
    const target = targetNow();
    if (target === null) {
      finish([reconnectedText(name)], true);
      return;
    }
    confirming.current = true;
    setPending(true);
    setBusy(false);
    const settle = () => {
      confirming.current = false;
      if (live.current) setPending(false);
    };
    port.request(target, { type: 'confirm', offer }, { isCurrent: () => isLive() }).then((outcome) => {
      settle();
      settled(of, review, outcome);
    }, (error: unknown) => {
      settle();
      if (!(error instanceof ManagementFailure) || error.effect === 'unknown') {
        const lost = (error instanceof ManagementFailure && error.code === 'disconnected') || targetNow() === null;
        finish([lost ? unknownText(name) : unclearText(name)], true);
      } else if (error.code === 'busy') setBusy(true);
      else finish(notSentLines(name, error), true);
    });
  }

  useLayoutEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      listRead.current?.abort();
      reviewRead.current?.abort();
    };
  }, []);

  useEffect(() => {
    const first = takeOpening();
    if (first === null) load();
    else {
      opener.current = done.current;
      preview(first.preview, first.keyHeld);
    }
  }, []);

  useLayoutEffect(() => {
    if (asked !== null) cancel.current?.focus();
    else if (opener.current !== null) {
      const button = opener.current;
      opener.current = null;
      if (offerFocus.current) {
        offerFocus.current = false;
        const focused = document.activeElement;
        if (focused === null || focused === document.body) noticeReview.current?.focus();
      } else if (button.isConnected) button.focus();
      else done.current?.focus();
    }
  }, [asked?.serial]);

  useLayoutEffect(() => {
    if (!asking) onListShown();
  }, [asking]);

  // A reload can take away the focused row. The focus moves only if it is then nowhere.
  useLayoutEffect(() => {
    if (asking || list === null) return;
    const focused = document.activeElement;
    if (focused === document.body) done.current?.focus();
    // The rows arrive above the folder field, which a reconnect may have left focused.
    else if (focused?.matches('[data-testid="plugins-folder"]')) focused.scrollIntoView?.({ block: 'nearest' });
  }, [list]);

  // As in ConfirmDialog, the key that opened the question cannot answer it.
  useEffect(() => {
    if (!asking && !offering) return;
    const release = () => { heldKey.current = false; };
    const down = (event: KeyboardEvent) => {
      if (!event.repeat && isActivationKey(event.key)) release();
    };
    const up = (event: KeyboardEvent) => { if (event.key === 'Enter') release(); };
    document.addEventListener('keydown', down, true);
    document.addEventListener('keyup', up, true);
    window.addEventListener('blur', release);
    return () => {
      document.removeEventListener('keydown', down, true);
      document.removeEventListener('keyup', up, true);
      window.removeEventListener('blur', release);
    };
  }, [asking, offering]);

  const view = asked === null ? null : reviewView(asked, name, pending);
  return (
    <Frame
      title={view === null ? 'Plugins' : view.title}
      {...(asking ? { description: summary } : {})}
      onEscape={asked === null ? onDismiss : () => { if (!confirming.current) closeReview(); }}
    >
      <div className="plugins__view" hidden={asking}>
        {notice !== null && !asking && (
          <Lines lines={notice.lines} error={notice.error} pinned>
            {notice.review !== undefined && (
              <div className="plugins__actions">
                <button
                  ref={noticeReview}
                  type="button"
                  data-testid="plugins-notice-review"
                  data-plugins-option=""
                  onClick={(event) => {
                    // Nor a second click or a held key carried over from the install.
                    if (event.detail > 1 || (heldKey.current && event.detail === 0)) return;
                    // The button goes with the notice, so the focus comes back to Done.
                    ask(notice.review!, done.current, event.detail === 0 && enterHeld());
                  }}
                >
                  Review sources
                </button>
              </div>
            )}
          </Lines>
        )}
        {!asking && elsewhere}
        <div className="plugins__scroll">
          {selector}
          <div className="plugins__body" data-plugins-scroll="" role="region" aria-label="Plugin list" tabIndex={0}>
            {reading && <p role="status">Reading plugins on <Host value={hostName} />…</p>}
            {listProblem !== null && <Lines lines={listProblem} error />}
            {list !== null && <PluginList list={list} hostName={hostName} askOn={askOn} />}
            <FolderForm
              hostName={hostName}
              draft={folder}
              connected={{ enterHeld, review: (path, button, keyHeld) => ask({ type: 'folder', folder: path }, button, keyHeld) }}
            />
          </div>
        </div>
        <div className="confirm-actions">
          <button
            type="button"
            data-testid="plugins-reload"
            onClick={(event) => {
              if (strayClick(event)) return;
              onNotice(null);
              load();
            }}
          >
            Reload list
          </button>
          <button ref={done} type="button" onClick={(event) => { if (!strayClick(event)) onDismiss(); }}>Done</button>
        </div>
      </div>
      {view !== null && asked !== null && (
        <div className="plugins__view" key={asked.serial}>
          {notice !== null && <Lines lines={notice.lines} error={notice.error} pinned />}
          {elsewhere}
          <div className="plugins__body" data-plugins-scroll="" role="region" aria-label="Review details" tabIndex={0}>
            <div id={summary}>{view.summary}</div>
            {view.body}
          </div>
          {busy && <Lines lines={[busyText(name)]} error pinned />}
          <div className="confirm-actions plugins__review-actions">
            <button
              ref={cancel}
              type="button"
              aria-disabled={pending || undefined}
              onClick={(event) => {
                if (confirming.current || (heldKey.current && event.detail === 0)) return;
                closeReview();
              }}
            >
              {view.confirm === null && asked.reply !== null ? 'Close' : 'Cancel'}
            </button>
            {view.confirm !== null && (
              <button
                type="button"
                data-testid="plugins-confirm"
                className={view.danger ? 'button-danger' : undefined}
                aria-disabled={pending || undefined}
                onClick={confirm}
              >
                {view.confirm}
              </button>
            )}
          </div>
        </div>
      )}
    </Frame>
  );
}

function FolderForm({ hostName, draft, connected }: {
  hostName: string;
  draft: FolderDraft;
  /** Null while the host is not connected: the field stays, with nothing to ask. */
  connected: {
    enterHeld(): boolean;
    review(path: string, button: HTMLElement | null, keyHeld: boolean): void;
  } | null;
}) {
  const [folder, setFolder] = useState(draft.text);
  const [bad, setBad] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const problem = useId();

  useLayoutEffect(() => {
    const input = field.current!;
    if (draft.focused) {
      input.focus();
      input.setSelectionRange(...draft.selection);
    }
    return () => { draft.selection = [input.selectionStart ?? 0, input.selectionEnd ?? 0]; };
  }, []);

  function review(button: HTMLElement | null, keyHeld: boolean) {
    if (connected === null) return;
    const path = folder.trim();
    setBad(!isPluginFolder(path));
    if (isPluginFolder(path)) connected.review(path, button, keyHeld);
  }

  return (
    <form
      className="plugins__folder"
      onSubmit={(event) => {
        event.preventDefault();
        review(event.currentTarget.querySelector('button'), false);
      }}
    >
      <h3>Install from a folder</h3>
      <label className="plugins__field">
        <span>Folder on <Host value={hostName} /></span>
        <input
          ref={field}
          data-testid="plugins-folder"
          placeholder="/path/to/plugin"
          value={folder}
          aria-invalid={bad}
          aria-describedby={bad ? problem : undefined}
          onFocus={() => { draft.focused = true; }}
          onBlur={(event) => {
            // A window that goes to the background blurs the field but leaves it focused.
            if (event.target !== document.activeElement) draft.focused = false;
          }}
          onChange={(event) => {
            draft.text = event.target.value;
            setFolder(event.target.value);
            setBad(false);
          }}
          onKeyDown={(event) => {
            if (event.key !== 'Enter' || event.nativeEvent.isComposing) return;
            event.preventDefault();
            if (!event.repeat) review(event.currentTarget, true);
          }}
        />
      </label>
      {connected !== null && (
        <button
          type="button"
          data-testid="plugins-folder-review"
          onClick={(event) => review(event.currentTarget, event.detail === 0 && connected.enterHeld())}
        >
          Review
        </button>
      )}
      {bad && (
        <p className="plugins__problem" role="alert" id={problem}>
          Enter the full path of a folder on <Host value={hostName} />, starting with /.
        </p>
      )}
    </form>
  );
}

function doneLines(review: PluginReview, release: string, guidance: string | null): string[] {
  const plugin = `${visible(review.target.name)} ${visible(release)}`;
  const approved = 'Approved. Retry the panel if it still shows an error.';
  if (review.type === 'sources') return [approved];
  if (review.type === 'uninstall') return [`Uninstalled ${plugin}.`];
  if (review.action.type === 'up_to_date') return [approved];
  const line = review.action.type === 'repair' ? `Repaired ${plugin}.` : `Installed ${plugin}.`;
  return guidance === null ? [line] : [line, guidance];
}

type AskOn = (of: PluginPreview) => (event: MouseEvent<HTMLButtonElement>) => void;

function PluginList({ list, hostName, askOn }: { list: Listed; hostName: string; askOn: AskOn }) {
  return (
    <>
      {list.settings_unusable && (
        <p role="status">
          Combine can't use settings.json on <Host value={hostName} />, so it can't tell which sources are approved. Run
          combine approvals list there to see why.
        </p>
      )}
      {list.starters_missing && (
        <p role="status">
          The plugins that ship with Combine aren't on <Host value={hostName} />. Install the full release there to add or
          update them.
        </p>
      )}
      {list.installed.length === 0 ? <p>No plugins installed.</p> : (
        <ul className="plugins__list" aria-label="Installed plugins">
          {list.installed.map((plugin) => (
            <PluginRow key={JSON.stringify(plugin.target)} plugin={plugin} hostName={hostName} askOn={askOn} />
          ))}
        </ul>
      )}
      {list.starters.length > 0 && (
        <>
          <h3>Available</h3>
          <ul className="plugins__list" aria-label="Available">
            {list.starters.map((starter) => (
              <StarterItem key={starter.name} name={starter.name} release={starter.release} askOn={askOn} />
            ))}
          </ul>
        </>
      )}
    </>
  );
}

function StarterItem({ name, release, askOn }: { name: string; release: string; askOn: AskOn }) {
  const id = useId();
  return (
    <li className="plugins__row" data-starter={name}>
      <b id={id}><Host value={name} /> <Host value={release} /></b>
      <div className="plugins__actions">
        <button type="button" data-plugins-option="" aria-describedby={id}
          onClick={askOn({ type: 'starter', target: { name, scope: { type: 'host' } } })}>Review</button>
      </div>
    </li>
  );
}

function PluginRow({ plugin, hostName, askOn }: { plugin: InstalledPlugin; hostName: string; askOn: AskOn }) {
  const id = useId();
  const { target, copy, update, project } = plugin;
  const orphan = project === 'missing';
  const action = (label: string, type: 'starter' | 'sources' | 'uninstall') => (
    <button type="button" data-plugins-option="" aria-describedby={id} onClick={askOn({ type, target })}>{label}</button>
  );
  const unnamed = plugin.needs_approval_count - plugin.needs_approval.length;
  return (
    <li className="plugins__row" data-plugin={target.name}>
      <b id={id}>
        <Host value={target.name} /> <Host value={plugin.release} /> ·{' '}
        {target.scope.type === 'host' ? 'Whole host' : <>Only <Host value={target.scope.path} /></>}
      </b>
      {orphan && <p>The project folder wasn't found. It may have been deleted, or its disk isn't connected.</p>}
      {project === 'unknown' && <p>Combine can't check the project folder.</p>}
      {!orphan && copy.type === 'differs' && <p>This copy differs from the one that ships with Combine.</p>}
      {!orphan && copy.type === 'unusable' && (
        <p className="plugins__problem">
          The installed copy can't be used.
          {copy.fix === 'reinstall' && ' Uninstall it, then install it again.'}
        </p>
      )}
      {!orphan && update !== null && <p>Version <Host value={update} /> is available.</p>}
      {!orphan && plugin.needs_approval_count > 0 && (
        <p>
          Needs your attention: <Names values={plugin.needs_approval} />
          {unnamed > 0 && ` and ${unnamed} more`}
        </p>
      )}
      <div className="plugins__actions">
        {!orphan && copy.type === 'unusable' && copy.fix === 'repair' && action('Repair', 'starter')}
        {!orphan && update !== null && action('Review update', 'starter')}
        {!orphan && plugin.needs_approval_count > 0 && action('Review sources', 'sources')}
        {action('Uninstall', 'uninstall')}
      </div>
    </li>
  );
}

const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? '' : 's'}`;

/** What a click grants: each definition approved, and each tool added to an approved server. */
function grants(sources: readonly SourceReview[]): string {
  let definitions = 0;
  let tools = 0;
  for (const source of sources) {
    if (source.state === 'add_tools') tools += source.tools.filter((tool) => !tool.approved).length;
    else if (source.state !== 'approved' && source.state !== 'missing') definitions++;
  }
  return [
    ...(definitions > 0 ? [plural(definitions, 'source')] : []),
    ...(tools > 0 ? [plural(tools, 'tool')] : []),
  ].join(' and ');
}

interface ReviewView {
  title: ReactNode;
  summary: ReactNode;
  body: ReactNode;
  /** The confirm button's text; null when there is nothing to confirm. */
  confirm: string | null;
  danger: boolean;
}

function reviewView({ of, reply }: Asked, hostName: string, pending: boolean): ReviewView {
  const subject = of.type === 'folder' ? 'folder' : visible(of.target.name);
  if (reply === null || reply.type === 'failed') {
    return {
      title: <>Review {subject}</>,
      summary: reply === null ? <p role="status">Reading plugins on {hostName}…</p> : <Lines lines={reply.lines} error />,
      body: null,
      confirm: null,
      danger: false,
    };
  }
  const { review, offer } = reply;
  const plugin = <><Host value={review.target.name} /> <Host value={review.release} /></>;
  const offered = (label: string, waiting: string) => offer === null ? null : pending ? waiting : label;

  if (review.type === 'uninstall') {
    return {
      title: <>Uninstall {plugin}?</>,
      summary: <UninstallSummary review={review} hostName={hostName} />,
      body: null,
      confirm: offered('Uninstall', 'Uninstalling…'),
      danger: true,
    };
  }

  if (review.type === 'sources') {
    const granted = grants(review.sources);
    const nothing = offer === null && review.sources.every((source) => source.state === 'approved');
    return {
      title: <>Approve sources for <Host value={review.target.name} />?</>,
      summary: nothing
        ? <p>Nothing here needs your approval. Retry the panel if it still shows an error.</p>
        : <p>Its panels need these on {hostName}:</p>,
      body: (
        <Sources sources={review.sources} scope={review.target.scope} hostName={hostName} installsOnly={false} />
      ),
      confirm: offered(`Approve ${granted}`.trim(), 'Approving…'),
      danger: false,
    };
  }

  // A folder install approves no source.
  const installsOnly = of.type === 'folder';
  const action = review.action;
  const granted = installsOnly ? '' : grants(review.sources);
  const verb = {
    install: ['Install', 'Installing…'], update: ['Update', 'Updating…'], replace: ['Replace', 'Installing…'],
    repair: ['Repair', 'Repairing…'], up_to_date: ['Approve', 'Approving…'],
  }[action.type] as [string, string];
  const name = <Host value={review.target.name} />;
  const release = <Host value={review.release} />;
  const title = action.type === 'update' ? <>Update {name} from <Host value={action.from} /> to {release}?</>
    : action.type === 'replace' ? <>Replace {name} <Host value={action.from} /> with {release}?</>
      : action.type === 'repair' ? <>Repair {plugin}?</>
        : action.type === 'install' ? <>Install {plugin}?</>
          : offer !== null ? <>Approve sources for {name}?</> : plugin;
  const label = action.type !== 'up_to_date' ? (granted === '' ? verb[0] : `${verb[0]} and approve ${granted}`)
    : `${verb[0]} ${granted}`.trim();
  const unapproved = review.sources.some((source) => source.state !== 'approved');
  return {
    title,
    summary: (
      <>
        {review.target.scope.type === 'host' ? <p>For the whole host {hostName}.</p>
          : <p>Only for <Host value={review.target.scope.path} />.</p>}
        {action.type === 'up_to_date' && <p>{plugin} is already installed.</p>}
        {action.type === 'repair' && <p>This puts back the files of the installed version. It approves nothing.</p>}
        {review.old_copy_unusable && <p>The installed copy can't be read, so Combine can't say what this changes.</p>}
      </>
    ),
    body: (
      <>
        {review.panels.length > 0 && (
          <>
            <p>Panels:</p>
            <ul>
              {review.panels.map((panel, index) => (
                <li key={index}><Host value={panel.title} />{panel.added && action.type !== 'install' && <b> · New</b>}</li>
              ))}
            </ul>
          </>
        )}
        {review.removed_panels.length > 0 && <p>Removed: <Names values={review.removed_panels} /></p>}
        {review.sources.length > 0 && (
          <>
            <p>What it runs on {hostName} ({plural(review.sources.length, 'source')}):</p>
            <Sources
              sources={review.sources}
              scope={review.target.scope}
              hostName={hostName}
              installsOnly={installsOnly}
            />
          </>
        )}
        {installsOnly && unapproved && (
          <p>
            {offer === null ? "Its sources aren't approved yet. Use Review sources in the list."
              : "Sources aren't approved here. You can review them after installing."}
          </p>
        )}
        {review.removed_sources.map((source) => (
          <Removed
            key={`${source.kind} ${source.label}`}
            source={source}
            kept={review.sources.some((now) => now.kind === source.kind && now.label === source.label)}
          />
        ))}
        <Unchecked names={review.unchecked} />
        {review.notes.map((note, index) => (
          <p key={index} className="plugins__note">
            {note.type === 'new_major' ? (
              <>This is {note.to > note.from ? 'a new' : 'an older'} major version. Panels made with{' '}
                <Host value={`${review.target.name}@${note.from}`} /> will show "Plugin missing" until you add them again.</>
            ) : note.type === 'pins_may_break' ? (
              <>Projects that pin {name} <Host value={note.from} /> in .workspace/plugins.lock.json will stop running it
                until the pin is changed.</>
            ) : 'Panels already placed may ask for your approval again.'}
          </p>
        ))}
        <Files review={review} />
      </>
    ),
    confirm: offered(label, verb[1]),
    danger: false,
  };
}

/** What an update stops using: a source, or only tools of one it keeps. */
function Removed({ source, kept }: { source: RemovedSource; kept: boolean }) {
  const { kind, label, tools } = source;
  if (kept) return <p>No longer uses these <Host value={label} /> tools: <Names values={tools} />.</p>;
  return (
    <p>
      No longer uses the {kind === 'cli' ? 'CLI source' : 'MCP server'} <Host value={label} />
      {tools.length > 0 && <> (tools: <Names values={tools} />)</>}. Its approval, if it has one, stays.
    </p>
  );
}

function Unchecked({ names }: { names: readonly string[] }) {
  if (names.length === 0) return null;
  return (
    <p>
      Combine couldn't check <Names values={names} />, because {names.length === 1 ? 'its installed copy' : 'their installed copies'}{' '}
      can't be read.
    </p>
  );
}

function UninstallSummary({ review, hostName }: {
  review: Extract<PluginReview, { type: 'uninstall' }>; hostName: string;
}) {
  const { target, kept_sources: kept } = review;
  return (
    <>
      {target.scope.type === 'host'
        ? (
          <p>
            This removes it from the whole host {hostName} and deletes the installed copy, unless another install uses it.
          </p>
        )
        : <p>This removes it from <Host value={target.scope.path} />.</p>}
      {review.falls_back === null ? <p>Panels already placed stay where they are and show "Plugin missing".</p> : (
        <p>
          This project will use <Host value={target.name} /> <Host value={review.falls_back} /> from the whole host
          instead. Its panels ask for approval first.
        </p>
      )}
      {review.dependents.length > 0 && <p>These plugins use it and may stop working: <Names values={review.dependents} />.</p>}
      {review.refreshes.length > 0 && (
        <p>These plugins have a panel that refreshes on its events: <Names values={review.refreshes} />.</p>
      )}
      <Unchecked names={review.unchecked} />
      {kept.type === 'known' ? kept.labels.length > 0 && (
        <p>Still set up and approved on {hostName}: <Names values={kept.labels} />.</p>
      ) : kept.type === 'copy_unusable' ? (
        <p>Combine can't read the installed copy, so it can't list the sources it used. They stay as they are.</p>
      ) : (
        <p>
          Combine can't use settings.json on {hostName}, so it can't say which sources stay approved. Uninstalling doesn't
          change that file.
        </p>
      )}
      <p>If you install the same files again, panels you approved before run without asking.</p>
    </>
  );
}

function Sources({ sources, scope, hostName, installsOnly }: {
  sources: readonly SourceReview[]; scope: PluginHome; hostName: string; installsOnly: boolean;
}) {
  return sources.map((source) => (
    <SourceBlock key={`${source.kind} ${source.label}`} source={source} scope={scope} hostName={hostName}
      installsOnly={installsOnly} />
  ));
}

function EnvNames({ source, hostName, approving }: { source: SourceReview; hostName: string; approving: boolean }) {
  const names = source.env_names.map((value) => visible(value));
  const last = names.pop();
  if (last === undefined) return null;
  const one = names.length === 0;
  // `mcp approve` prints a definition only while it has one to approve.
  const command = source.kind === 'cli' ? 'combine approvals list'
    : source.state === 'approve' || source.state === 'approve_changed'
      ? `combine approvals mcp approve ${visible(source.label)}` : null;
  // A source to be added or replaced gets new values, so the saved ones aren't what is approved.
  const saved = source.state !== 'add' && source.state !== 'replace';
  return (
    <p>
      Also sets <bdi>{one ? last : `${names.join(', ')} and ${last}`}</bdi>. Combine doesn't show{' '}
      {one ? 'its value' : 'their values'} here.
      {saved && (
        <>
          {' '}To see {one ? 'it' : 'them'},{' '}
          {command === null ? 'open settings.json' : <>run <code>{command}</code></>} on {hostName}.
        </>
      )}
      {saved && approving && ' Approving covers the values saved there now.'}
    </p>
  );
}

/** A word to paste into a shell: bare when plain, else in single quotes, where nothing is special. */
function shellWord(word: string): string {
  return /^[A-Za-z0-9_./-]+$/.test(word) ? word : `'${word.replaceAll("'", "'\\''")}'`;
}

/** One source as every review shows it. `installsOnly` is a review that grants nothing. */
function SourceBlock({ source, scope, hostName, installsOnly }: {
  source: SourceReview; scope: PluginHome; hostName: string; installsOnly: boolean;
}) {
  const id = useId();
  const { kind, state, label } = source;
  const project = scope.type === 'project' ? ` --project ${visible(shellWord(scope.path))}` : '';
  const missing = state === 'missing';
  const all = source.tools.map((tool) => tool.name);
  const approved = source.tools.filter((tool) => tool.approved).map((tool) => tool.name);
  const unapproved = source.tools.filter((tool) => !tool.approved).map((tool) => tool.name);
  // Every tool of a new source is new, which its heading says.
  const added = source.added ? [] : source.tools.filter((tool) => tool.added).map((tool) => tool.name);
  const tools = (text: string, names: readonly string[]) =>
    names.length > 0 && <p>{text}: <Names values={names} />.</p>;
  const raw = (text: string, key?: number) => <p key={key} className="plugins__command" dir="ltr">{visible(text)}</p>;
  return (
    <section className="plugins__source" data-source={label} aria-labelledby={id}>
      <h4 id={id}>
        <Host value={label} /> · {kind === 'cli' ? 'CLI source' : 'MCP server'}
        {source.added && <b> · New</b>}
      </h4>
      {tools('New tools', added)}
      {source.command !== null && raw(source.command)}
      {source.url !== null && raw(source.url)}
      {source.details.map((line, index) => raw(line, index))}
      {source.command !== null && (
        <p>
          {kind === 'mcp' && source.cwd !== null ? <>Runs in <Host value={source.cwd} />.</> : "Runs in the space's folder."}
        </p>
      )}
      {source.bearer_env !== null && <p>Uses the key in <Host value={source.bearer_env} />.</p>}
      <EnvNames source={source} hostName={hostName} approving={!installsOnly && state !== 'approved' && !missing} />
      {missing ? (
        <>
          <p>
            <Host value={label} /> isn't set up on {hostName}.{' '}
            {kind === 'cli' ? 'Add it to settings.json there, then review again.'
              // Without --project the command looks only where it is run for a project's own servers.
              : <>Run combine approvals mcp approve &lt;name&gt; --proposal{project} there, then review again.</>}
          </p>
          {tools('Its tools', all)}
        </>
      ) : state === 'approved' ? (
        <>
          <p>Already approved.</p>
          {tools('Approved tools', approved)}
        </>
      ) : state === 'add_tools' ? (
        <>
          <p>The server is already approved.</p>
          {tools(installsOnly ? 'Tools not approved yet' : "You're approving these tools", unapproved)}
          {tools('Already approved tools', approved)}
        </>
      ) : installsOnly ? (
        <>
          <p>
            {state === 'approve_changed' ? 'It changed since it was approved, so it needs your approval again.'
              : 'Not approved.'}
          </p>
          {tools('Its tools', all)}
        </>
      ) : (
        <>
          <p>
            {state === 'approve' ? "You're approving this."
              : state === 'approve_changed' ? "It changed since it was approved. You're approving it as shown."
                : state === 'add' ? <>This adds it to {hostName} and approves it.</>
                  : <>This replaces the version saved on {hostName}, including any changes made to it, and approves it.</>}
          </p>
          {tools("You're approving these tools", all)}
        </>
      )}
      {!installsOnly && source.dropped_tools.length > 0 && tools('This drops the approval of these tools', source.dropped_tools)}
      {source.used_by.length > 0 && (
        <p>Also used by <Names values={source.used_by} />, which will run the new version too.</p>
      )}
    </section>
  );
}

const FILE_CHANGE = { same: 'Unchanged', added: 'Added', changed: 'Changed', removed: 'Removed' };

function Files({ review }: { review: Extract<PluginReview, { type: 'install' }> }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const kinds = review.notes.flatMap((note) => note.type === 'kinds_changed' ? note.kinds : []);
  return (
    <div className="plugins__files">
      <button type="button" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
        {open ? 'Hide files' : `Show files (${review.files.length})`}
      </button>
      <p className="plugins__hint">Every file with its hash and what changed, the skipped files and the plugin hash.</p>
      <div id={id} hidden={!open}>
        {open && (
          <>
            <ul aria-label="Files">
              {review.files.map((file) => (
                <li key={file.path}>
                  {FILE_CHANGE[file.change]} · <Host value={file.path} /> · <code><Host value={file.hash} /></code>
                </li>
              ))}
            </ul>
            {review.skipped.length > 0 && (
              <>
                <p>Skipped files, not installed:</p>
                <ul aria-label="Skipped files">
                  {review.skipped.map((path, index) => <li key={index}><Host value={path} /></li>)}
                </ul>
              </>
            )}
            {kinds.length > 0 && <p>Changed kinds: <Names values={kinds} /></p>}
            <p>Plugin hash: <code><Host value={review.plugin_hash} /></code></p>
          </>
        )}
      </div>
    </div>
  );
}
