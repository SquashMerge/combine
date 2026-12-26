/**
 * What the file of a file panel was at the commit its space compares with (SPEC.md, Changes in a file
 * panel): which panels show it, and what the host last said of it.
 */
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { PanelPort } from '../ipc/port';
import type { DecimalU64, HostId } from '../model/ids';
import type { FileBase } from '../model/panels';
import { shownError } from './dataPanelView';

/** How long after an answer the host is asked again, while the panel is on screen. */
export const ASK_AGAIN_MS = 5_000;
/** A slower answer is waited for this many times over, as the host does with its own looks at git. */
export const COST_TIMES = 30;
/** After a request that failed it is asked again within this time, however long that took. */
export const FAILED_WAIT_MS = 60_000;

/** What the host said last. `version` stays the same object while the text does. */
export interface FoundBase {
  /** The file the panel showed when the host was asked. */
  path: string;
  base: string | null;
  commit: string | null;
  version: Exclude<FileBase['version'], { type: 'same' }>;
  /** The space's setting then, null while it wasn't known. */
  setting: string | null;
  /** Another one after the base was set anew, so that an answer from before is known. */
  asked: string;
}

/** By host and space, then panel: a panel whose changes are shown, and what was found for it. */
const spaces = new Map<string, Map<string, FoundBase | null>>();
const listeners = new Set<() => void>();
let turns = 0;

const spaceKey = (hostId: HostId, space: string): string => JSON.stringify([hostId, space]);
const read = (hostId: HostId, space: string, panelId: string) => spaces.get(spaceKey(hostId, space))?.get(panelId);

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** `undefined` turns a panel's changes off, and `null` on. They are off when the app starts. */
function write(hostId: HostId, space: string, panelId: string, found: FoundBase | null | undefined): void {
  const key = spaceKey(hostId, space);
  const panels = spaces.get(key) ?? new Map<string, FoundBase | null>();
  if (found === undefined) panels.delete(panelId);
  else panels.set(panelId, found);
  if (panels.size === 0) spaces.delete(key);
  else spaces.set(key, panels);
  for (const listener of [...listeners]) listener();
}

/** Turns off the changes of every panel of the space but those of `keep`. */
export function keepFileChanges(hostId: HostId, space: string, keep: ReadonlySet<string>): void {
  for (const panel of [...spaces.get(spaceKey(hostId, space))?.keys() ?? []]) {
    if (!keep.has(panel)) write(hostId, space, panel, undefined);
  }
}

/** Shows a panel's changes, or no longer. */
export function showFileChanges(hostId: HostId, space: string, panelId: string, on: boolean): void {
  write(hostId, space, panelId, on ? null : undefined);
}

/** Whether a panel shows its file's changes. */
export const useChangesShown = (hostId: HostId, space: string, panelId: string): boolean =>
  useSyncExternalStore(subscribe, () => read(hostId, space, panelId) !== undefined);

export interface FileBaseUse {
  on: boolean;
  /** Null while there is none for the file shown. */
  found: FoundBase | null;
  /** Why the host didn't answer the last time. */
  failed: string | null;
}

/** The host waited for the space's settings, not for git. */
const SETTINGS_UNREAD = 'settings_unread';
const OF_THE_BASE = new Set(['base_link', 'base_too_large', 'base_invalid_utf8', 'changes_failed', 'invalid_params']);

/** What is known after an answer. A file that can't be read now says nothing new of what it was. */
function after(answer: FileBase, was: FoundBase | null, path: string, setting: string | null, asked: string): FoundBase | null {
  const { base, commit, version } = answer;
  const now = { path, base, commit, setting, asked };
  if (version.type === 'same') return was?.version.type === 'text' ? { ...now, version: was.version } : null;
  if (version.type === 'problem' && version.code === SETTINGS_UNREAD && was !== null) return was;
  if (version.type === 'problem' && !OF_THE_BASE.has(version.code) && was !== null && was.base === base) return { ...was, setting, asked };
  return { ...now, version };
}

const sameFound = (a: FoundBase | null, b: FoundBase | null): boolean => a === b || (a !== null && b !== null
  && a.path === b.path && a.base === b.base && a.setting === b.setting && a.commit === b.commit && a.asked === b.asked
  && (a.version === b.version || (a.version.type !== 'text' && JSON.stringify(a.version) === JSON.stringify(b.version))));

/** Whether the app's window can be seen. */
function usePageShown(): boolean {
  return useSyncExternalStore((listener) => {
    document.addEventListener('visibilitychange', listener);
    return () => document.removeEventListener('visibilitychange', listener);
  }, () => document.visibilityState !== 'hidden');
}

/**
 * Asks what the file was while the panel shows its changes and is on screen: at once when either
 * begins, the host connects or the base is set anew, at each new revision, and every so often, since a
 * commit moves the base without a save. `base` is the space's setting, null while it isn't known.
 */
export function useFileBase(
  port: Pick<PanelPort, 'fetchFileBase'>, hostId: HostId, space: string, panelId: string,
  { path, revision, base, connected, session }: {
    /** Null for a panel that follows no file: there is nothing to ask then. */
    path: string | null; revision: DecimalU64 | null; base: string | null; connected: boolean; session: number;
  },
): FileBaseUse {
  const stored = useSyncExternalStore(subscribe, () => read(hostId, space, panelId));
  const shown = usePageShown();
  const [failed, setFailed] = useState<string | null>(null);
  // The setting isn't known at first and while it is read, and that is no change of it.
  const [last, setLast] = useState({ base, turn: 0 });
  if (base !== null && base !== last.base) setLast({ base, turn: last.base === null ? last.turn : last.turn + 1 });

  const on = stored !== undefined && path !== null;
  const asking = on && connected && shown;
  const newest = useRef(revision);
  newest.current = revision;
  const setting = useRef(base);
  setting.current = base;
  const askNow = useRef<(() => void) | null>(null);
  useEffect(() => {
    setFailed(null);
    if (!asking || path === null) return undefined;
    const stop = new AbortController();
    const asked = String(turns += 1);
    let timer: ReturnType<typeof setTimeout> | undefined;
    /** The revision the running request was made at; undefined while none runs. */
    let running: { at: DecimalU64 | null } | undefined;
    const known = () => {
      const found = read(hostId, space, panelId);
      return found?.path === path ? found : null;
    };
    const ask = async (): Promise<void> => {
      clearTimeout(timer);
      const at = newest.current;
      const { current: of } = setting;
      running = { at };
      const started = performance.now();
      const { version } = known() ?? {};
      let times = COST_TIMES;
      let most = Infinity;
      try {
        const answer = await port.fetchFileBase(hostId, space, panelId, version?.type === 'text' ? version.blob : null, stop.signal);
        // Turned off meanwhile, or the panel is gone: this answer mustn't turn it on again.
        if (stop.signal.aborted || read(hostId, space, panelId) === undefined) return;
        if (answer.version.type === 'problem' && answer.version.code === SETTINGS_UNREAD) times = 0;
        // The panel can have switched files before its list says so here. Its own answer comes after that.
        if (answer.path === path) {
          const was = known();
          const found = after(answer, was, path, of, asked);
          if (!sameFound(found, was)) write(hostId, space, panelId, found);
        }
        setFailed(null);
      } catch (cause) {
        if (stop.signal.aborted) return;
        most = FAILED_WAIT_MS;
        setFailed(shownError(cause instanceof Error ? cause.message : String(cause)));
      }
      running = undefined;
      if (newest.current !== at) return void ask();
      timer = setTimeout(() => void ask(), Math.min(most, Math.max(ASK_AGAIN_MS, times * (performance.now() - started))));
    };
    // A running request is left to end: a file saved over and over would never get an answer.
    askNow.current = () => { if (running === undefined) void ask(); };
    void ask();
    return () => {
      stop.abort();
      clearTimeout(timer);
      askNow.current = null;
    };
  }, [asking, port, hostId, space, panelId, path, session, last.turn]);

  const first = useRef(revision);
  useEffect(() => {
    if (first.current === revision) return;
    first.current = revision;
    askNow.current?.();
  }, [revision]);

  return { on, found: stored?.path === path ? stored ?? null : null, failed: asking ? failed : null };
}
