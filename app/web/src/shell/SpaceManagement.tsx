import { type ReactNode, type Ref, type RefObject, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { CloseButton } from '../controls/CloseButton';
import { Select } from '../controls/Select';
import type { SpaceManagementPort } from '../ipc/port';
import { type HostsSnapshot, type TerminalSummary, isConnected } from '../model/hosts';
import type { DecimalU64, HostId, TermId } from '../model/ids';
import {
  type DependentTerminal, type ManagedSpace, type ManagementRead, type ManagementResult, type ManagementTarget,
  type PreviewTerminal,
  type ManagementWrite, type RemainingSession, ManagementFailure,
  isBrowsePath, managementTarget, managementTargetIsCurrent, spaceEnd,
} from '../model/spaceManagement';
import { type SpaceKey, folderName, sameSpace } from '../model/space';
import type { ActionSession } from '../model/terminalActions';
import { moveTab } from './ApproveSheet';
import { type EndQuestion, recoveryEndQuestion } from './endQuestion';
import './spaceManagement.css';

export type ManagementMode = 'new' | 'manage';

interface Origin {
  target: ManagementTarget;
  hostName: string;
}

export interface SpaceNotice extends Origin {
  message: string;
  error: boolean;
  /** A failed list. A newer one for the same host replaces it. */
  list?: true;
  remaining?: readonly RemainingSession[];
}

/** The question alone, for a space of the rail: no list before or after it. */
export interface Closing {
  space: SpaceKey;
  name: string;
  /** The key that asked is still held. */
  keyHeld: boolean;
}

/** What goes with a closed space, or without one: the terminals whose rows go once they have finished. */
export interface SpaceGone {
  hostId: HostId;
  expected: ActionSession;
  /** herdr's ID of the space, null when it had none. */
  space: string | null;
  terminals: readonly TermId[];
  /** Those the question named as ending too, started from one of these: they may be in another row. */
  dependents: readonly TermId[];
  /** The host's finished terminals as the user said so: of these those in the space's row go too. */
  finished: readonly TermId[];
}

export interface RecoveryEnd {
  target: ManagementTarget;
  remaining: RemainingSession;
  question: EndQuestion;
  revision: DecimalU64;
}

export type RecoveryPreview = Extract<ManagementResult, { type: 'end_recovery_preview' }>;

function TerminalEndName({ terminal }: { terminal: PreviewTerminal }) {
  return (
    <>
      {terminal.name}
      {terminal.attention === 'working' && <span className="space-management__working"> · Working</span>}
      {terminal.attention === 'blocked' && <span className="space-management__blocked"> · Blocked</span>}
    </>
  );
}

export function DependentEndList({ dependents, label }: { dependents: readonly DependentTerminal[]; label: string }) {
  if (dependents.length === 0) return null;
  return (
    <>
      <p>{label}</p>
      <ul className="space-management__list" aria-label={label}>
        {dependents.map(({ terminal, space_name }) => (
          <li key={terminal.id}><TerminalEndName terminal={terminal} /> · {space_name || UNNAMED}</li>
        ))}
      </ul>
    </>
  );
}

interface ShellPin {
  instance: string;
  pending: boolean;
}

type StartOutcome = 'started' | 'no_effect' | 'incomplete';

/** Keep recovery authority for the life of the window, separate from dismissible messages. */
export function useShellRecovery() {
  const pins = useRef<ReadonlyMap<string, ShellPin>>(new Map());
  const [, showPins] = useState(pins.current);
  const keyOf = (target: ManagementTarget, space: string) => JSON.stringify([target.hostId, space]);
  function set(key: string, pin: ShellPin | undefined) {
    const next = new Map(pins.current);
    if (pin === undefined) next.delete(key);
    else next.set(key, pin);
    pins.current = next;
    showPins(next);
  }
  return {
    block(target: ManagementTarget, space: string) {
      const pin = pins.current.get(keyOf(target, space));
      if (pin === undefined) return null;
      if (pin.instance !== target.expected.instance) return 'Shell recovery needs the original herdr-core.';
      return pin.pending ? 'Waiting for the previous Start shell result.' : null;
    },
    remember(target: ManagementTarget, space: string) {
      const key = keyOf(target, space);
      if (!pins.current.has(key)) set(key, { instance: target.expected.instance, pending: false });
    },
    beginStart(target: ManagementTarget, space: string): ((outcome: StartOutcome) => void) | null {
      const key = keyOf(target, space);
      const prior = pins.current.get(key);
      if (prior !== undefined && (prior.pending || prior.instance !== target.expected.instance)) return null;
      const pending = { instance: target.expected.instance, pending: true };
      set(key, pending);
      return (outcome) => {
        if (pins.current.get(key) !== pending) return;
        set(key, outcome === 'started' ? undefined : outcome === 'no_effect' ? prior
          : { instance: pending.instance, pending: false });
      };
    },
  };
}

function failureText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

const UNNAMED = 'Unnamed space';

/** As the rail names it: herdr's name, else the folder's. Herdr can store a space with neither. */
function spaceTitle(space: ManagedSpace) {
  return space.name || (space.folder === '' ? UNNAMED : folderName(space.folder));
}

/** What a new space in a folder is called: the folder's last part, for `/` and `~` nothing. */
function nameFrom(folder: string) {
  const last = folderName(folder.replace(/^~/, ''));
  return last === '/' ? '' : last;
}

const spaceFolder = (space: ManagedSpace) => space.folder || 'No folder';

function spaceLabel(space: ManagedSpace) {
  return `${spaceTitle(space)} (${spaceFolder(space)})`;
}

/** Why a space with programs that herdr doesn't know of can't be closed. */
export const END_FIRST = 'End its terminals first';

const refreshAdvice = 'Refresh spaces on this host to check before taking another action.';
const writeVerb = (op: ManagementWrite) => op.type === 'close' ? 'close' : op.type === 'create' ? 'create' : 'start a shell in';

function writeFailure(origin: Origin, op: ManagementWrite, label: string, failure: unknown): SpaceNotice {
  if (failure instanceof ManagementFailure && failure.effect === 'not_sent') {
    return { ...origin, error: true, message: `Could not ${writeVerb(op)} ${label}. Nothing was sent. ${failure.message}` };
  }
  const message = `Could not confirm the outcome for ${label}. ${failureText(failure)} ${
    op.type === 'close' ? 'The space or some of its sessions may remain.' : 'No request will be repeated.'
  } ${refreshAdvice}`;
  return { ...origin, message, error: true };
}

function writeNotice(origin: Origin, op: ManagementWrite, label: string, reply: ManagementResult): SpaceNotice {
  const name = 'space' in reply ? spaceLabel(reply.space) : label;
  const notice = (message: string, error = true): SpaceNotice => ({ ...origin, message, error });
  switch (reply.type) {
    case 'refused':
      return notice(`Could not ${writeVerb(op)} ${label}. No change was made. ${reply.message}`);
    case 'created':
      return notice(`Created space ${spaceTitle(reply.space)} in ${spaceFolder(reply.space)} and started a shell.`, false);
    case 'closed':
      return notice(`Closed ${name}. ${sessionCount(reply.ended_count)} resolved.`, false);
    case 'shell_started':
      return notice(`Started a shell in ${name}.`, false);
    case 'commit_unknown':
      return notice(`Could not confirm the layout change for ${name}. ${reply.message} ${
        op.type === 'close' ? 'The space or some of its sessions may remain.' : 'Combine did not attempt to start a shell.'
      } ${refreshAdvice}`);
    case 'create_incomplete':
    case 'start_shell_incomplete':
      return notice(`${reply.type === 'create_incomplete' ? 'Created' : 'No layout change was made for'} ${name}. ${
        reply.shell === 'not_started' ? 'The shell did not start.' : 'The shell may have started; its outcome is unknown.'
      } ${reply.message} Inspect the space before deciding whether to start a shell.`);
    case 'close_incomplete':
      return {
        ...notice(`Removed ${name}. ${sessionCount(reply.ended_count)} resolved; some sessions may remain. ${reply.message}`),
        remaining: reply.remaining,
      };
    default:
      return writeFailure(origin, op, label, 'The host sent an unexpected reply.');
  }
}

const sessionCount = (count: number): string => `${count} terminal session${count === 1 ? '' : 's'}`;
const OFFER_LIFETIME_MS = 60_000;

function ManagementDialog({
  title, children, description, onEscape, close,
}: {
  title: string;
  children: ReactNode;
  description?: string;
  onEscape(): void;
  /** The ×, which does what Escape does. */
  close?: Ref<HTMLButtonElement>;
}) {
  const titleId = useId();
  const question = description !== undefined;
  return (
    <div className="confirm-backdrop">
      <section
        className="confirm-close space-management"
        data-preview={question || undefined}
        data-testid={question ? 'space-close-preview' : 'space-management'}
        role={question ? 'alertdialog' : 'dialog'}
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            onEscape();
          } else if (event.key === 'Tab') {
            moveTab(event, event.currentTarget);
          } else if (event.repeat && event.target instanceof HTMLButtonElement
                     && (event.key === 'Enter' || event.key === ' ')) {
            event.preventDefault();
          }
        }}
      >
        <header className="detail-modal-header">
          <h2 id={titleId}>{title}</h2>
          <CloseButton buttonRef={close} hidden={question} onClick={onEscape} />
        </header>
        {children}
      </section>
    </div>
  );
}

/** The view's notices, newest first. A new one scrolls its pane back to the top, so it is in sight. */
function NoticePane({ newest, children }: { newest: number | undefined; children: ReactNode }) {
  const pane = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (pane.current !== null) pane.current.scrollTop = 0;
  }, [newest]);
  return <div ref={pane} className="space-management__notices">{children}</div>;
}

interface SpaceManagementProps {
  initialMode: ManagementMode;
  initialHost: HostId | null;
  snapshot: HostsSnapshot;
  currentHosts(): HostsSnapshot | null;
  isOpen(): boolean;
  enterHeld(): boolean;
  port: SpaceManagementPort;
  renderNotices(messageOnly?: boolean): ReactNode;
  newestNotice: number | undefined;
  shellRecovery: ReturnType<typeof useShellRecovery>;
  onNotice(notice: SpaceNotice): void;
  onDismiss(): void;
  closing?: Closing | undefined;
  /** The folder holds several herdr spaces: Manage shows them. */
  onSeveral?: ((host: HostId) => void) | undefined;
  onGone?: ((gone: SpaceGone) => void) | undefined;
}

export function SpaceManagement(props: SpaceManagementProps) {
  const { initialHost, initialMode, snapshot, renderNotices, newestNotice, onDismiss } = props;
  const [choice, setChoice] = useState({ hostId: initialHost, revision: 0 });
  const chosen = useRef(choice);
  const [mode, setMode] = useState(initialMode);
  const hostSelect = useRef<HTMLButtonElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const seenRevision = useRef(choice.revision);
  const choices = snapshot.hosts.flatMap((entry) => entry.hostId === null ? [] : [{ value: entry.hostId, label: entry.name }]);
  const only = choices.length === 1 ? choices[0]!.value : null;
  const host = snapshot.hosts.find((entry) => entry.hostId === choice.hostId);
  const target = managementTarget(host);
  const targetKey = JSON.stringify([choice.revision, target]);
  // The only host there is needs no choosing. It stays chosen when another one comes.
  useLayoutEffect(() => {
    if (choice.hostId !== null || only === null) return;
    chosen.current = { hostId: only, revision: chosen.current.revision };
    setChoice(chosen.current);
  }, [choice.hostId, only]);
  useLayoutEffect(() => {
    const picked = seenRevision.current !== choice.revision;
    seenRevision.current = choice.revision;
    // A user who picked a host is still at that field.
    const start = (picked ? hostSelect.current : null) ?? folderInput.current ?? hostSelect.current ?? closeButton.current;
    start?.focus();
  }, [targetKey, choice.hostId]);

  // The question is about what one session of the host listed. Another one has to be asked anew.
  const asked = useRef({ targetKey, target, name: host?.name ?? '' });
  const sent = useRef(false);
  const outlived = props.closing !== undefined && asked.current.targetKey !== targetKey;
  useEffect(() => {
    if (!outlived) return;
    const { target: origin, name } = asked.current;
    if (origin !== null && !sent.current) {
      props.onNotice({ target: origin, hostName: name, error: true,
        message: `The connection to ${name} changed, so nothing was done to ${props.closing?.name ?? 'the space'}.` });
    }
    onDismiss();
  }, [outlived]);
  if (outlived) return null;

  const selector = only !== null && only === choice.hostId ? null : (
    <label className="space-management__field">
      Host
      <Select
        buttonRef={hostSelect}
        data-testid="space-management-host"
        value={choice.hostId ?? ''}
        placeholder="Choose a host"
        options={choices}
        onChange={(next) => {
          const entry = snapshot.hosts.find((host) => host.hostId === next);
          const hostId = entry?.hostId ?? null;
          if (hostId === chosen.current.hostId) return;
          chosen.current = { hostId, revision: chosen.current.revision + 1 };
          setChoice(chosen.current);
        }}
      />
    </label>
  );
  if (target === null || host === undefined) {
    const status = host === undefined ? 'Choose the host that owns the space.'
      : !isConnected(host) ? `${host.name} is not connected.`
      : host.spacesLive && host.backend !== null && host.backend.id !== 'herdr-core'
        ? `${host.name} does not use herdr-core.`
        : `Waiting for a verified herdr-core instance on ${host.name}.`;
    return (
      <ManagementDialog title={mode === 'new' ? 'New space' : 'Manage spaces'} onEscape={onDismiss} close={closeButton}>
        <NoticePane newest={newestNotice}>{renderNotices()}</NoticePane>
        <div className="space-management__body">
          {selector}
          <p role="status">{status}</p>
        </div>
      </ManagementDialog>
    );
  }
  return (
    <HostManagement
      key={targetKey}
      closeButton={closeButton}
      folderInput={folderInput}
      sent={sent}
      {...props}
      mode={mode}
      setMode={setMode}
      selector={selector}
      origin={{ target, hostName: host.name }}
      isCurrent={() => props.isOpen() && chosen.current === choice
        && managementTargetIsCurrent(props.currentHosts(), target)}
    />
  );
}

type Directory = Extract<ManagementResult, { type: 'directory' }>;
type Preview = Extract<ManagementResult, { type: 'close_preview' }>;
type Inspection = Extract<ManagementResult, { type: 'space_inspection' }>;

interface PreviewState {
  space: ManagedSpace;
  receipt?: Preview;
  /** herdr has no such space: only these finished terminals of the rail are left of it. */
  finished?: readonly TerminalSummary[];
}

function HostManagement({
  origin, mode, setMode, selector, closeButton, folderInput, sent, snapshot, currentHosts, closing, onSeveral, onGone, isCurrent, enterHeld, port, renderNotices, newestNotice, shellRecovery, onNotice, onDismiss,
}: Pick<SpaceManagementProps, 'snapshot' | 'currentHosts' | 'closing' | 'onSeveral' | 'onGone' | 'enterHeld' | 'port' | 'renderNotices' | 'newestNotice' | 'shellRecovery' | 'onNotice' | 'onDismiss'> & {
  origin: Origin;
  mode: ManagementMode;
  setMode(mode: ManagementMode): void;
  /** None while there is only one host. */
  selector: ReactNode;
  closeButton: RefObject<HTMLButtonElement | null>;
  folderInput: RefObject<HTMLInputElement | null>;
  /** Set once a request that changes something is on its way. */
  sent: RefObject<boolean>;
  isCurrent(): boolean;
}) {
  const { target, hostName } = origin;
  const [spaces, setSpaces] = useState<ManagedSpace[] | null>(null);
  /** Null until the user types one: the name is then the folder's. */
  const [ownName, setOwnName] = useState<string | null>(null);
  const [path, setPath] = useState('');
  const [directory, setDirectory] = useState<Directory | null>(null);
  /** The list of folders has its place from the first Browse on, so the window keeps its height. */
  const [listed, setListed] = useState(false);
  const folders = useRef<HTMLDivElement>(null);
  const inFolders = useRef(false);
  const [preview, setPreview] = useState<PreviewState | null>(closing === undefined ? null
    : { space: { id: '', name: closing.name, folder: closing.space.path } });
  const [inspection, setInspection] = useState<Inspection | null>(null);
  const [readType, setReadType] = useState<ManagementRead['type'] | null>(null);
  const [browseError, setBrowseError] = useState<string | null>(null);
  const [nameError, setNameError] = useState<string | null>(null);
  const [writing, setWriting] = useState(false);
  const writePending = useRef(false);
  const read = useRef<AbortController | null>(null);
  /** Counts name edits, ahead of their render: any edit before the send retires a Create, even one undone. */
  const nameEdits = useRef(0);
  const closeOffer = useRef<Preview | null>(null);
  const startOffer = useRef<Inspection | null>(null);
  const offerDeadline = useRef(0);
  const folderProof = useRef<Directory | null>(null);
  const live = useRef(true);
  const opener = useRef<HTMLButtonElement | null>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const closeWarning = useId();
  const browseMessage = useId();
  const nameMessage = useId();
  const heldKey = useRef(closing?.keyHeld ?? false);
  const asking = preview !== null;
  const receipt = preview?.receipt;

  function isLive() {
    return live.current && isCurrent();
  }

  useLayoutEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      read.current?.abort();
    };
  }, []);

  useLayoutEffect(() => {
    if (asking) cancel.current?.focus();
    else if (opener.current !== null) {
      const button = opener.current;
      opener.current = null;
      if (button.isConnected && !button.disabled) button.focus();
      else closeButton.current?.focus();
    }
  }, [asking]);

  // As in ConfirmDialog, the key that opened the question cannot answer it.
  useEffect(() => {
    if (!asking) return;
    const release = () => { heldKey.current = false; };
    const down = (event: KeyboardEvent) => {
      if (!event.repeat && (event.key === 'Enter' || event.key === ' ')) release();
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
  }, [asking]);

  function stopRead() {
    read.current?.abort();
    read.current = null;
    setReadType(null);
  }

  function clearOffers() {
    closeOffer.current = null;
    startOffer.current = null;
    setInspection(null);
  }

  async function load(op: ManagementRead, accept: (reply: ManagementResult) => void, failed: (message: string, refused: string | null) => void) {
    if (!isLive() || writePending.current) return;
    stopRead();
    const controller = new AbortController();
    read.current = controller;
    setReadType(op.type);
    try {
      const reply = await port.request(target, op, { signal: controller.signal, isCurrent: isLive });
      if (!isLive() || controller.signal.aborted) return;
      if (reply.type === 'refused') failed(reply.message, reply.code);
      else accept(reply);
    } catch (error) {
      if (isLive() && !controller.signal.aborted) failed(failureText(error), null);
    } finally {
      if (read.current === controller && isLive()) {
        read.current = null;
        setReadType(null);
      }
    }
  }

  function report(message: string) {
    onNotice({ ...origin, message, error: true });
  }

  function refresh() {
    clearOffers();
    setSpaces(null);
    void load({ type: 'inventory' }, (reply) => {
      if (reply.type === 'inventory') setSpaces(reply.spaces);
    }, (message) => onNotice({ ...origin, message: `Could not list spaces. ${message}`, error: true, list: true }));
  }

  useEffect(() => {
    if (closing !== undefined) {
      // After the palette, which gives the focus back as it goes.
      cancel.current?.focus();
      findSpace(closing);
    } else if (mode === 'manage') refresh();
    // Entering Manage (including after Create) or remounting for a new session starts one inventory.
  }, [mode]);

  const rowOf = (hosts: HostsSnapshot | null, { space }: Closing) =>
    hosts?.hosts.find((host) => host.hostId === space.hostId)?.spaces.find((row) => sameSpace(row.key, space));

  /** Which herdr space the rail's row stands for, read anew: what the menu showed may be old. */
  function findSpace(asked: Closing) {
    const found = (spaces: readonly ManagedSpace[]) => {
      const host = currentHosts()?.hosts.find((entry) => entry.hostId === target.hostId);
      const row = rowOf(currentHosts(), asked);
      if (host === undefined || row === undefined) {
        onDismiss();
        return;
      }
      const end = spaceEnd(host, row, spaces);
      if (end.kind === 'close') previewClose(end.space);
      else if (end.kind === 'several') onSeveral?.(target.hostId);
      else if (end.kind === 'remove' && row.terminals.length !== 0) setPreview({ space: { id: '', name: asked.name, folder: asked.space.path }, finished: row.terminals });
      else {
        onDismiss();
        report(end.kind === 'running' ? `herdr has no space for ${asked.name}, so it can't be closed. ${END_FIRST}.`
          : `herdr has no space for ${asked.name}, and it has no finished terminals to remove.`);
      }
    };
    void load({ type: 'inventory' }, (reply) => {
      if (reply.type === 'inventory') found(reply.spaces);
    }, (message, refused) => {
      // A core that herdr never ran on has no layout, and so no herdr spaces.
      if (refused === 'layout_missing') {
        found([]);
        return;
      }
      onDismiss();
      report(`Could not look up ${asked.name}. ${message}`);
    });
  }

  function changePath(value: string) {
    stopRead();
    clearOffers();
    folderProof.current = null;
    setPath(value);
    // The name follows the folder until the user types one.
    if (ownName === null) setNameError(null);
    setBrowseError(null);
  }

  function failBrowse(message: string) {
    setBrowseError(message);
    setDirectory(null);
  }

  /** The list on show stays until the next one is here. */
  function browse(value: string, found?: (directory: Directory) => void) {
    changePath(value);
    if (isBrowsePath(value)) readFolder(value, failBrowse, found);
    else failBrowse('Enter an absolute folder path on this host (at most 4,096 bytes).');
  }

  function readFolder(value: string, failed: (message: string, refused: string | null) => void, found?: (directory: Directory) => void) {
    void load({ type: 'browse', path: value }, (reply) => {
      if (reply.type === 'directory') {
        folderProof.current = reply;
        // The host answers `~` with the whole path.
        setPath(reply.path);
        if (ownName === null) setNameError(null);
        setDirectory(reply);
        found?.(reply);
      }
    }, failed);
  }

  /** Starts at the home folder, or at `/` on a host that can't say which one that is. */
  function browseHome() {
    changePath('');
    readFolder('~', (message, refused) => {
      if (refused !== null) browse('/');
      else failBrowse(message);
    });
  }

  // A row that was pressed goes with its list: the focus goes on in the next one, or to the field.
  useLayoutEffect(() => {
    if (!inFolders.current) return;
    inFolders.current = false;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    (folders.current?.querySelector('button') ?? folderInput.current)?.focus();
  }, [directory]);

  function cancelPreview() {
    stopRead();
    closeOffer.current = null;
    if (closing !== undefined) onDismiss();
    else setPreview(null);
  }

  function askClose(space: ManagedSpace, button: HTMLButtonElement, keyHeld: boolean) {
    if (!isLive() || writePending.current) return;
    heldKey.current = keyHeld;
    opener.current = button;
    previewClose(space);
  }

  function previewClose(space: ManagedSpace) {
    clearOffers();
    setPreview({ space });
    const deadline = performance.now() + OFFER_LIFETIME_MS;
    void load({ type: 'preview_close', space: space.id }, (reply) => {
      if (reply.type !== 'close_preview') return;
      offerDeadline.current = deadline;
      closeOffer.current = reply;
      setPreview({ space: reply.space, receipt: reply });
    }, (message) => {
      cancelPreview();
      report(`Could not preview closing ${spaceLabel(space)}. ${message}`);
    });
  }

  function inspect(space: ManagedSpace) {
    if (shellRecovery.block(target, space.id) !== null) return;
    clearOffers();
    const deadline = performance.now() + OFFER_LIFETIME_MS;
    void load({ type: 'inspect_space', space: space.id }, (reply) => {
      if (reply.type !== 'space_inspection') return;
      offerDeadline.current = deadline;
      startOffer.current = reply;
      setInspection(reply);
    }, (message) => report(`Could not inspect ${spaceLabel(space)}. ${message}`));
  }

  useEffect(() => {
    if (receipt === undefined && inspection?.offer == null) return;
    // Count from the request, not its reply; the daemon's actual deadline is authoritative.
    const timer = setTimeout(() => {
      if (!isLive() || writePending.current) return;
      if (receipt !== undefined) cancelPreview();
      else clearOffers();
      report(receipt !== undefined ? 'The close preview expired. Open a new preview before closing.'
        : 'The empty-space check expired. Inspect the space again before starting a shell.');
    }, Math.max(0, offerDeadline.current - performance.now()));
    return () => clearTimeout(timer);
  }, [receipt, inspection]);

  async function write(op: ManagementWrite, stillOffered: () => boolean, label: string) {
    if (writePending.current || !isLive() || !stillOffered()) return;
    const settleStart = op.type === 'start_shell' ? shellRecovery.beginStart(target, op.space) : undefined;
    if (settleStart === null) return;
    const ending = op.type === 'close' ? closeOffer.current : null;
    writePending.current = true;
    sent.current = true;
    setWriting(true);
    stopRead();
    if (closing === undefined) setPreview(null);
    // Before it is sent: what comes until the answer is here was not there as the user said so.
    const finishedNow = currentHosts()?.hosts.find((host) => host.hostId === target.hostId)?.spaces
      .flatMap((space) => space.terminals.filter((terminal) => terminal.state === 'exited').map((terminal) => terminal.id)) ?? [];
    let reply: ManagementResult | null = null;
    try {
      reply = await port.request(target, op, { isCurrent: () => isLive() && stillOffered() });
      if (op.type === 'create' && (reply.type === 'create_incomplete' || reply.type === 'commit_unknown')) {
        shellRecovery.remember(target, reply.space.id);
      }
      settleStart?.(reply.type === 'shell_started' ? 'started' : reply.type === 'refused' ? 'no_effect' : 'incomplete');
      onNotice(writeNotice(origin, op, label, reply));
    } catch (error) {
      settleStart?.(error instanceof ManagementFailure && error.effect === 'not_sent' ? 'no_effect' : 'incomplete');
      onNotice(writeFailure(origin, op, label, error));
    } finally {
      writePending.current = false;
      if (reply?.type === 'closed' || reply?.type === 'close_incomplete') {
        onGone?.({ hostId: target.hostId, expected: target.expected, space: reply.space.id,
          terminals: ending?.terminals.map((terminal) => terminal.id) ?? [],
          dependents: ending?.dependents.map(({ terminal }) => terminal.id) ?? [], finished: finishedNow });
      }
      if (closing !== undefined) {
        if (isLive()) onDismiss();
      } else if (isLive()) {
        setWriting(false);
        clearOffers();
        if (op.type === 'create') {
          folderProof.current = null;
        }
        if (reply?.type === 'created' || reply?.type === 'create_incomplete') {
          setMode('manage');
          closeButton.current?.focus();
        }
        else if (reply?.type === 'closed' || reply?.type === 'close_incomplete' || reply?.type === 'shell_started') refresh();
      }
    }
  }

  function openFolder(folder: string) {
    inFolders.current = true;
    browse(folder);
  }

  function create() {
    const edits = nameEdits.current;
    const send = (proof: Directory) => {
      const trimmed = (ownName ?? nameFrom(proof.path)).trim();
      if (!checkName(trimmed)) return;
      void write({ type: 'create', folder: proof.path, name: trimmed },
        () => folderProof.current === proof && nameEdits.current === edits, `${trimmed} (${proof.path})`);
    };
    if (ownName !== null && !checkName(ownName.trim())) return;
    const proof = folderProof.current;
    // A typed folder is checked first, so Create works without a separate Browse.
    if (proof !== null && proof.path === path) send(proof);
    else browse(path, send);
  }

  function checkName(trimmed: string) {
    const right = trimmed !== '' && new TextEncoder().encode(trimmed).length <= 256 && !/\p{Cc}/u.test(trimmed);
    if (!right) setNameError('Enter a name of 1–256 bytes without control characters.');
    return right;
  }

  const row = closing === undefined ? undefined : rowOf(snapshot, closing);
  // Those the question names, as it was asked: one that is listed later isn't among them.
  const finished = (preview?.finished ?? []).filter(({ id }) => row?.terminals.some((terminal) => terminal.id === id) === true);
  // Something runs there again, or it is gone by itself: the question has no answer any more.
  const moot = preview?.finished !== undefined && (finished.length === 0 || row?.terminals.some((terminal) => terminal.state !== 'exited') === true);
  useEffect(() => { if (moot) onDismiss(); }, [moot]);
  // Its Cancel is another than the one that had the focus while the host was asked.
  useLayoutEffect(() => { if (preview?.finished !== undefined) cancel.current?.focus(); }, [preview?.finished]);

  const enabled = !writing && readType === null;
  const parentPath = directory?.parent ?? null;
  return (
    <ManagementDialog
      title={preview?.finished !== undefined ? `Remove ${spaceTitle(preview.space)} from the list?` : preview !== null ? `Close ${spaceTitle(preview.space)}?` : mode === 'new' ? 'New space' : 'Manage spaces'}
      {...(asking ? { description: closeWarning } : {})}
      onEscape={asking ? cancelPreview : onDismiss}
      close={closeButton}
    >
      <NoticePane newest={newestNotice}>{renderNotices(asking)}</NoticePane>
      <div className="space-management__body" hidden={asking}>
        {selector}
        {writing && <p role="status">Waiting for {hostName}. Dismissing this view will not cancel the request.</p>}
        {mode === 'new' ? (
          <>
            <div className="space-management__toolbar">
              <label className="space-management__field">
                Folder on {hostName}
                <input ref={folderInput} data-testid="space-folder" placeholder="/path/to/project" disabled={writing} value={path}
                  aria-invalid={browseError !== null} aria-describedby={browseError !== null ? browseMessage : undefined}
                  onChange={(event) => {
                    changePath(event.target.value);
                    setDirectory(null);
                    setNameError(null);
                  }} />
              </label>
              <button type="button" data-testid="space-browse" disabled={writing} onClick={() => {
                setListed(true);
                if (path === '') browseHome();
                else browse(path);
              }}>Browse</button>
            </div>
            {browseError !== null && <p role="alert" id={browseMessage}>{browseError}</p>}
            {listed && (
              <div ref={folders} className="space-management__folders">
                {directory === null ? readType === null && <p>No folders to show.</p> : (
                  <>
                    {/* Each folder's list starts at its top. */}
                    <ul key={directory.path} aria-label="Folders">
                      {parentPath !== null && (
                        <li><button type="button" disabled={writing} onClick={() => openFolder(parentPath)}>
                          <span aria-hidden="true">↑</span>Parent folder
                        </button></li>
                      )}
                      {directory.entries.map((entry) => (
                        <li key={entry.path}>
                          <button type="button" disabled={writing} onClick={() => openFolder(entry.path)}>{entry.name}</button>
                        </li>
                      ))}
                      {directory.entries.length === 0 && <li>No subfolders listed.</li>}
                    </ul>
                    {directory.truncated && <p role="status">This list is incomplete. Type a path to browse a folder not shown here.</p>}
                  </>
                )}
              </div>
            )}
            <label className="space-management__field">
              Name
              <input data-testid="space-name" disabled={writing} value={ownName ?? nameFrom(path)} aria-invalid={nameError !== null}
                aria-describedby={nameError !== null ? nameMessage : undefined} onChange={(event) => {
                  nameEdits.current += 1;
                  setOwnName(event.target.value);
                  setNameError(null);
                }} />
            </label>
            {nameError !== null && <p role="alert" id={nameMessage}>{nameError}</p>}
          </>
        ) : (
          <>
            <button type="button" data-testid="space-refresh" onClick={refresh} disabled={!enabled}>Refresh</button>
            {readType === 'inventory' && <p role="status">Reading spaces on {hostName}…</p>}
            {spaces?.length === 0 && <p>No herdr spaces on {hostName}.</p>}
            {spaces !== null && spaces.length !== 0 && (
              <ul className="space-management__list" aria-label={`Spaces on ${hostName}`}>
                {spaces.map((space) => {
                  const blocked = shellRecovery.block(target, space.id);
                  return (
                    <li className="space-management__row" key={space.id} data-space-id={space.id}>
                      <b>{spaceTitle(space)}</b>
                      <span>{spaceFolder(space)}</span>
                      <div className="space-management__toolbar">
                        <button type="button" disabled={!enabled || blocked !== null} onClick={() => inspect(space)}>Inspect</button>
                        <button type="button" disabled={!enabled} onClick={(event) =>
                          askClose(space, event.currentTarget, event.detail === 0 && enterHeld())}>Close space…</button>
                      </div>
                      {blocked !== null && <p>{blocked}</p>}
                      {inspection?.space.id === space.id && blocked === null && (
                        inspection.offer !== null ? (
                          <div>
                            <p>{spaceFolder(inspection.space)} has no live sessions in this space.</p>
                            <button type="button" data-testid="space-start-shell" disabled={!enabled} onClick={() => {
                              const offer = inspection.offer;
                              if (offer !== null) void write({ type: 'start_shell', space: inspection.space.id, offer },
                                () => startOffer.current === inspection && performance.now() < offerDeadline.current,
                                spaceLabel(inspection.space));
                            }}>Start shell</button>
                          </div>
                        ) : <p role="status">This space already has a live session.</p>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
            {readType === 'inspect_space' && <p role="status">Checking for live sessions…</p>}
          </>
        )}
      </div>
      {mode === 'new' && (
        <div className="confirm-actions space-management__create">
          <p role="status">{readType === 'browse' && `Reading folders on ${hostName}…`}</p>
          <button type="button" data-testid="space-create" disabled={!enabled} onClick={create}>Create</button>
        </div>
      )}
      {preview?.finished !== undefined && (
        <div className="space-management__preview">
          <p>{hostName} · {spaceFolder(preview.space)}</p>
          <p id={closeWarning}>Nothing runs in it any more, and herdr has no space for it. These finished terminals are removed from the list:</p>
          <ul className="space-management__list" aria-label="Finished terminals">
            {finished.map((terminal) => <li key={terminal.id}>{terminal.name}</li>)}
          </ul>
          <div className="confirm-actions">
            <button ref={cancel} type="button" onClick={(event) => {
              if (!heldKey.current || event.detail !== 0) cancelPreview();
            }}>Cancel</button>
            <button type="button" className="button-danger" data-testid="space-confirm-remove" onClick={(event) => {
              if (heldKey.current && event.detail === 0) return;
              onDismiss();
              onGone?.({ hostId: target.hostId, expected: target.expected, space: null, terminals: finished.map((terminal) => terminal.id), dependents: [], finished: [] });
            }}>Remove</button>
          </div>
        </div>
      )}
      {preview !== null && preview.finished === undefined && (
        <div className="space-management__preview">
          {writing && <p role="status">Waiting for {hostName}. Dismissing this view will not cancel the request.</p>}
          <p>{hostName} · {spaceFolder(preview.space)}</p>
          <p id={closeWarning}>Closing this space will end the listed terminal sessions.</p>
          {receipt === undefined ? <p role="status">Checking which terminal sessions would end…</p> : (
            <>
              <p>{sessionCount(receipt.terminals.length + receipt.dependents.length)}</p>
              {receipt.terminals.length !== 0 && (
                <>
                  <p>In this space</p>
                  <ul className="space-management__list" aria-label="In this space">
                    {receipt.terminals.map((terminal) => (
                      <li key={terminal.id}><TerminalEndName terminal={terminal} /></li>
                    ))}
                  </ul>
                </>
              )}
              <DependentEndList dependents={receipt.dependents} label="Also ends, started from a terminal in this space" />
            </>
          )}
          <div className="confirm-actions">
            <button ref={cancel} type="button" onClick={(event) => {
              if (!heldKey.current || event.detail !== 0) cancelPreview();
            }}>Cancel</button>
            <button type="button" className="button-danger" data-testid="space-confirm-close" disabled={receipt === undefined || writing}
              onClick={(event) => {
                if (receipt === undefined || (heldKey.current && event.detail === 0)) return;
                void write({ type: 'close', space: receipt.space.id, offer: receipt.offer },
                  () => closeOffer.current === receipt && performance.now() < offerDeadline.current, spaceLabel(receipt.space));
              }}>Close space</button>
          </div>
        </div>
      )}
    </ManagementDialog>
  );
}

const END_OUTCOMES = { failed: 'End was refused', unknown: 'End outcome unknown', not_attempted: 'End was not attempted' };

type SessionCheck = { type: 'current'; revision: DecimalU64 } | { type: 'gone' } | { type: 'unverified'; message?: string };

export function SpaceManagementNotice({
  notice, snapshot, currentHosts, port, messageOnly, onDismiss, onManage, canEnd, isWatched, onNavigate, onEnd,
}: {
  notice: SpaceNotice;
  snapshot: HostsSnapshot;
  currentHosts(): HostsSnapshot | null;
  port: SpaceManagementPort;
  messageOnly: boolean;
  onDismiss(): void;
  onManage(host: HostId): void;
  canEnd: boolean;
  isWatched(question: EndQuestion): boolean;
  onNavigate(recovery: RecoveryEnd): void;
  onEnd(recovery: RecoveryEnd, preview: RecoveryPreview, key: boolean): boolean;
}) {
  const { target: origin, hostName, message, error, remaining } = notice;
  const host = snapshot.hosts.find((entry) => entry.hostId === origin.hostId);
  const available = managementTarget(host);
  const target = available?.expected.instance === origin.expected.instance ? available : null;
  const [checking, setChecking] = useState(false);
  const check = useRef<AbortController | null>(null);
  const checkButton = useRef<HTMLButtonElement>(null);
  const actions = useRef({ messageOnly, isWatched, onEnd });
  actions.current = { messageOnly, isWatched, onEnd };
  const [proof, setProof] = useState<{
    target: ManagementTarget; results: ReadonlyMap<TermId, SessionCheck>;
  } | null>(null);
  useLayoutEffect(() => () => { check.current?.abort(); }, []);
  useLayoutEffect(() => {
    if (messageOnly) check.current?.abort();
  }, [messageOnly]);
  const verified = proof !== null && managementTargetIsCurrent(snapshot, proof.target) ? proof : null;

  function requestCheck(
    origin: ManagementTarget, session: RemainingSession, signal: AbortSignal, isCurrent: () => boolean,
  ) {
    return port.request(origin, {
      type: 'check_end_recovery', terminal: session.id, created_ms: session.created_ms,
    }, { signal, isCurrent });
  }

  async function checkSessions() {
    if (target === null || remaining === undefined || check.current !== null) return;
    const controller = new AbortController();
    const isCurrent = () => !controller.signal.aborted && managementTargetIsCurrent(currentHosts(), target);
    if (!isCurrent()) return;
    check.current = controller;
    setChecking(true);
    setProof(null);
    const results = new Map<TermId, SessionCheck>();
    // The host admits one management request at a time on this connection.
    for (const session of remaining) {
      const revision = currentHosts()?.revision;
      if (revision === undefined || !isCurrent()) break;
      try {
        const reply = await requestCheck(target, session, controller.signal, isCurrent);
        results.set(session.id, reply.type !== 'end_recovery' ? { type: 'unverified' }
          : reply.current ? { type: 'current', revision } : { type: 'gone' });
      } catch {
        results.set(session.id, { type: 'unverified' });
      }
    }
    check.current = null;
    if (isCurrent()) setProof({ target, results });
    setChecking(false);
  }

  async function checkBeforeEnd(recovery: RecoveryEnd, key: boolean, button: HTMLButtonElement) {
    if (check.current !== null) return;
    const controller = new AbortController();
    const isCurrent = () => {
      const latest = currentHosts();
      return !controller.signal.aborted && !actions.current.messageOnly
        && latest?.revision === recovery.revision && managementTargetIsCurrent(latest, recovery.target)
        && actions.current.isWatched(recovery.question);
    };
    if (!isCurrent()) return;
    check.current = controller;
    setChecking(true);
    let result: SessionCheck | null = { type: 'unverified' };
    try {
      const reply = await port.request(recovery.target, {
        type: 'preview_end_recovery', terminal: recovery.remaining.id, created_ms: recovery.remaining.created_ms,
      }, { signal: controller.signal, isCurrent });
      if (reply.type === 'end_recovery_preview' && isCurrent()) {
        if (actions.current.onEnd(recovery, reply, key)) result = null;
      } else if (reply.type === 'refused' && isCurrent()) {
        result = { type: 'unverified', message: reply.message };
      }
    } catch {
      // A failed check is not evidence about this incarnation.
    } finally {
      check.current = null;
      setChecking(false);
      if (document.activeElement === button) checkButton.current?.focus();
      setProof((current) => {
        if (current === null) return null;
        const results = new Map(current.results);
        if (result === null) results.delete(recovery.remaining.id);
        else results.set(recovery.remaining.id, result);
        return { ...current, results };
      });
    }
  }

  // Not a section: the rail styles its own sections, one per host.
  return (
    <div className="space-management-notice" data-testid="space-management-notice">
      <p role={error ? 'alert' : 'status'}><b>{hostName}:</b> {message}</p>
      <div hidden={messageOnly}>
        {remaining !== undefined && (
          <>
            <button ref={checkButton} type="button" data-testid="space-check-sessions" disabled={target === null}
              aria-disabled={checking}
              onClick={() => { void checkSessions(); }}>Check sessions</button>
            {target === null && <p>Reconnect to the original herdr-core to check these sessions.</p>}
            {checking && <p role="status">Checking sessions on {hostName}…</p>}
            <ul className="space-management__list" aria-label="Unresolved terminal sessions">
              {remaining.map((session) => {
                const result = verified?.results.get(session.id);
                // The rail list has no incarnation. A newer snapshot, even if batched with
                // another, cannot inherit proof for an ID that might have gone away and returned.
                const matchesList = result?.type === 'current' && result.revision === snapshot.revision;
                const question = verified !== null && matchesList
                  ? recoveryEndQuestion(snapshot, verified.target, session) : null;
                const recovery = question === null || verified === null ? null
                  : { target: verified.target, remaining: session, question, revision: snapshot.revision };
                return (
                  <li className="space-management__row" key={session.id} data-terminal-id={session.id}>
                    <span>{session.name} · <code>{session.id}</code></span>
                    <span>{END_OUTCOMES[session.outcome]}</span>
                    {result?.type === 'gone' && <span>No longer the same live session</span>}
                    {result?.type === 'current' && !matchesList && <span>The terminal list changed. Check sessions again.</span>}
                    {(result?.type === 'unverified' || (matchesList && question === null))
                      && <span>No unambiguous live terminal to end</span>}
                    {result?.type === 'unverified' && result.message !== undefined && <span role="alert">{result.message}</span>}
                    {recovery !== null && (
                      <>
                        <span>Current folder: {recovery.question.space.path}</span>
                        {canEnd && (isWatched(recovery.question) ? (
                          <button type="button" data-testid="space-recovery-end"
                            aria-disabled={checking}
                            onClick={(event) => {
                              void checkBeforeEnd(recovery, event.detail === 0, event.currentTarget);
                            }}>End terminal…</button>
                        ) : (
                          <button type="button" onClick={() => onNavigate(recovery)}>Go to session</button>
                        ))}
                      </>
                    )}
                  </li>
                );
              })}
            </ul>
          </>
        )}
        <div className="space-management__toolbar">
          {error && remaining === undefined && (
            <button type="button" disabled={target === null} onClick={() => onManage(origin.hostId)}>Manage spaces on {hostName}…</button>
          )}
          <button type="button" onClick={onDismiss}>Dismiss notice</button>
        </div>
      </div>
    </div>
  );
}
