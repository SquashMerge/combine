import { useCallback, useEffect, useRef, useState } from 'react';
import type { AboutInfo, AboutPort } from '../ipc/port';

export type LoadedAbout = AboutInfo | { error: string } | null;

const failed = (cause: unknown): void => console.error('about Combine:', cause);

/** Which build this is, and the license's notice; null without a port. `onRequested` is the menu's. */
export function useAbout(port: AboutPort | undefined, onRequested: () => void): {
  loaded: LoadedAbout;
  noticeDue: boolean;
  closeNotice: () => void;
  /** The user has read it elsewhere, and the app remembers that by itself. */
  noticeRead: () => void;
} | null {
  const [loaded, setLoaded] = useState<LoadedAbout>(null);
  const [closed, setClosed] = useState(false);
  const latest = useRef(onRequested);
  latest.current = onRequested;
  useEffect(() => {
    if (port === undefined) return;
    let live = true;
    let stop: (() => void) | undefined;
    port.load().then((info) => live && setLoaded(info), (cause: unknown) => {
      failed(cause);
      if (live) setLoaded({ error: cause instanceof Error ? cause.message : String(cause) });
    });
    port.onRequested(() => live && latest.current()).then((unsubscribe) => {
      if (live) stop = unsubscribe;
      else unsubscribe();
    }, failed);
    return () => {
      live = false;
      stop?.();
    };
  }, [port]);
  const noticeRead = useCallback(() => setClosed(true), []);
  // It goes at once. When that can't be remembered the next start shows it again, which is no
  // trouble worth an error over the user's work.
  const closeNotice = useCallback(() => {
    setClosed(true);
    port?.closeNotice().catch(failed);
  }, [port]);
  if (port === undefined) return null;
  return { loaded, noticeDue: !closed && loaded !== null && 'noticeDue' in loaded && loaded.noticeDue, closeNotice, noticeRead };
}
