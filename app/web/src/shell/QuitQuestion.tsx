/**
 * Asks before the popup comments that weren't sent are lost with the page. The app holds a quit or a
 * reload only while it knows of such comments, so it is told of each new count.
 */
import { useEffect, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import type { Leaving, QuitPort } from '../ipc/port';
import { ConfirmDialog } from './ConfirmDialog';
import { countUnsent, type DetailCommentStore } from './useDetailComments';

/** One request of the app's: a new object each time, since each wants an answer. */
export interface Asked {
  leave: Leaving;
  /** Where the focus was. */
  from: Element | null;
}

interface QuitQuestionProps {
  port: QuitPort;
  store: DetailCommentStore;
  asked: Asked | null;
  onAsked: (asked: Asked | null) => void;
}

const failed = (cause: unknown): void => console.error('could not reach the app about quitting', cause);

export function QuitQuestion({ port, store, asked, onAsked }: QuitQuestionProps) {
  const count = useSyncExternalStore(store.subscribe, store.unsentInAll);
  const unsure = useSyncExternalStore(store.subscribe, store.unsureInAll);

  // One call at a time, so that the last count to arrive is the last one there was.
  const told = useRef({ wanted: 0, last: 0, busy: false });
  useEffect(() => {
    const state = told.current;
    state.wanted = count;
    async function tell() {
      state.busy = true;
      while (state.last !== state.wanted) {
        state.last = state.wanted;
        await port.setUnsentComments(state.last).catch(failed);
      }
      state.busy = false;
    }
    if (!state.busy) void tell();
  }, [count, port]);

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    port.onQuitRequested((leave) => live && onAsked({ leave, from: document.activeElement })).then((unsubscribe) => {
      if (live) stop = unsubscribe;
      else unsubscribe();
    }, failed);
    return () => {
      live = false;
      stop?.();
    };
  }, [onAsked, port]);

  const open = asked !== null && count > 0;
  const leaving = useRef(false);
  // Once the question is in the page, and for each request, also one that finds it there.
  useLayoutEffect(() => {
    leaving.current = false;
    if (asked === null) return;
    if (open) port.answerQuit('shown').catch(failed);
    else onAsked(null);
  }, [asked, onAsked, open, port]);

  // One that goes by itself leaves while the page under it is still inert, so the focus is given
  // back once the page hears it again.
  const back = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (asked !== null) {
      back.current = asked.from;
      return;
    }
    const from = back.current;
    back.current = null;
    const nowhere = document.activeElement === null || document.activeElement === document.body;
    if (nowhere && from instanceof HTMLElement && from.isConnected) from.focus();
  }, [asked]);

  if (!open) return null;
  const verb = asked.leave === 'quit' ? 'Quit' : 'Reload';
  return (
    <ConfirmDialog
      title={`${verb} and drop ${countUnsent(count)}?`}
      text={`Comments made in a popup aren't saved.${unsure ? ' Some may have been sent already.' : ''}`}
      cancelLabel="Keep open"
      confirmLabel={`${verb} anyway`}
      danger
      over={asked}
      onCancel={() => onAsked(null)}
      onConfirm={() => {
        if (leaving.current) return;
        leaving.current = true;
        port.answerQuit('leave').catch((cause: unknown) => {
          leaving.current = false;
          failed(cause);
        });
      }}
    />
  );
}
