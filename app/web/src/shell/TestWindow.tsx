/**
 * What an agent does in its hidden test copy of a page (#563), in a window over the app that holds nothing
 * up: the rest of the app works beside it, and nothing in it or about it takes the keyboard. It only shows.
 * Where the app can, that is the page itself, which lies under this document and is seen through a hole.
 * Elsewhere it is pictures, and one is taken only while this asks for it. The last stays when the test ends, so
 * there are a few of a live page too.
 */
import { type CSSProperties, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { CloseButton } from '../controls/CloseButton';
import type { AgentTestPort } from '../ipc/port';
import { type AgentTest, type TestPicture, fitted, lasting, pageName, stepWords, testsIn } from '../model/agentTests';
import { cutThrough, isDialogInTile, UNDER_TEST, watchCover } from '../panels/webCover';
import { PopupHandles } from './PopupHandles';
import { useLeavesFocus } from './useLeavesFocus';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import './testWindow.css';

/** How soon it looks again when the app couldn't say. */
const AGAIN_MS = 2_000;
/** How long at least between two pictures of a page that is live: only the last counts, once the test ends. */
const LIVE_AGAIN_MS = 5_000;

interface TestWindowProps {
  test: AgentTest;
  over: boolean;
  /** Every test there is. */
  tests: readonly AgentTest[];
  onWatch: (test: AgentTest) => void;
  port: AgentTestPort;
  placement: PopupPlacement;
  now?: (() => number) | undefined;
  onClose: () => void;
}

export function TestWindow({ test, over, tests, onWatch, port, placement, now = Date.now, onClose }: TestWindowProps) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const popup = usePopupBox('test', root, placement);
  const body = useRef<HTMLDivElement>(null);
  const isLive = !over && test.live;
  useLive(port, over ? null : test, body);
  const { drawn, failed } = usePictures(port, over ? null : test, canvas, isLive);
  const at = useNow(now, !over && test.state === 'waiting');

  // Where the keyboard was before the user went into the window with it.
  const from = useRef<Element | null>(null);
  useLayoutEffect(() => {
    const element = root.current;
    return () => {
      if (element?.contains(document.activeElement) === true && from.current instanceof HTMLElement) from.current.focus();
    };
  }, []);

  const { clicked, step } = test;
  // A space's row can stand for several, and so can a terminal's.
  const near = testsIn(tests, { hostId: test.hostId, path: test.space });
  const place = near.findIndex(({ id }) => id === test.id);
  const next = near[(place + 1) % near.length];
  // Until the first picture of another test is there, the last one stays as it was, greyed.
  const pictured = drawn ?? test;
  const isOld = !isLive && (over || pictured.id !== test.id);
  const does = over ? 'The test ended' : doing(test, null);
  const problem = failed && !over && !isLive ? NO_PICTURE : null;
  const stepText = step === null ? null : `Step ${step.number} of ${step.of}: ${stepWords(step)}`;
  const ring = clicked === null || (drawn === null && !isLive) || isOld ? null : {
    left: `${(clicked.x / test.width) * 100}%`, top: `${(clicked.y / test.height) * 100}%`,
  };
  const size = { '--test-width': pictured.width, '--test-height': pictured.height } as CSSProperties;
  return (
    <div
      ref={root}
      className="test-window"
      {...popup.props}
      role="region"
      aria-labelledby={`${id}-title`}
      onMouseDown={(event) => {
        popup.props.onMouseDown?.(event);
        // Nothing here is for the keyboard that a press could mean.
        event.preventDefault();
      }}
      onFocus={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) from.current = event.relatedTarget;
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) onClose();
      }}
    >
      <div className="test-ground" aria-hidden="true" />
      <header className="detail-modal-header" data-popup-header>
        <h2 id={`${id}-title`} title={pageName(test)}><bdi>{test.agentName}</bdi> tests <bdi>{pageName(test)}</bdi></h2>
        {(isLive || drawn !== null) && !over && <span className="test-kind">{isLive ? 'Live' : 'Pictures'}</span>}
        {place >= 0 && near.length > 1 && next !== undefined && (
          <TestSwitch place={place + 1} of={near.length} onNext={() => onWatch(next)} />
        )}
        <CloseButton onClick={onClose} />
      </header>
      <div ref={body} className="test-body" data-dimmed={isOld ? 'true' : undefined}>
        {drawn === null && !isLive && <p>{over ? '' : problem ?? 'Waiting for the first picture…'}</p>}
        <div className="test-picture" style={size} hidden={drawn === null && !isLive}>
          {isLive && <div className="test-live" role="img" aria-label={`Live view of ${pageName(test)}`} />}
          <canvas ref={canvas} role="img" aria-label={`Picture of ${pageName(pictured)}`} hidden={isLive} />
          {ring !== null && <span className="test-ring" style={ring} aria-hidden="true" />}
        </div>
      </div>
      <p className="test-says">
        <span>{over ? 'The test ended' : doing(test, at)}</span>
        {problem !== null && drawn !== null && <span>{problem}</span>}
        {stepText !== null && <span className="test-step">{stepText}</span>}
      </p>
      <p className="visually-hidden" role="status">
        {useSettled([does, problem, stepText].filter((words) => words !== null).join('. '))}
      </p>
      <PopupHandles onKeyDown={popup.onGripKeyDown} />
    </div>
  );
}

/** Goes through the tests of a space, which one mark can stand for. */
function TestSwitch({ place, of, onNext }: { place: number; of: number; onNext: () => void }) {
  const button = useRef<HTMLButtonElement>(null);
  useLeavesFocus(button, (from) => from.parentElement?.querySelector<HTMLElement>('.popup-close'));
  return (
    <button ref={button} type="button" className="test-switch" aria-label={`Test ${place} of ${of}: show the next`} title="Show the next test" onClick={onNext}>
      {place} of {of}
    </button>
  );
}

const NO_PICTURE = 'No picture right now';

/** What the agent does. Without the time `now` it says nothing that changes by itself. */
function doing({ state, since }: AgentTest, now: number | null): string {
  switch (state) {
    case 'loading':
      return 'Opens the page';
    case 'reading':
      return 'Reads the page';
    case 'working':
      return 'Works in the page';
    case 'waiting':
      return `Waits for the agent${now === null ? '' : `, ${lasting(since, now)}`}`;
  }
}

/** The time, each second while `runs`. */
function useNow(now: () => number, runs: boolean): number {
  const [at, setAt] = useState(now);
  useEffect(() => {
    if (!runs) return;
    setAt(now());
    const timer = setInterval(() => setAt(now()), 1_000);
    return () => clearInterval(timer);
  }, [now, runs]);
  return at;
}

/** What `text` was the last time it stayed for a second: steps can come faster than they can be read out. */
function useSettled(text: string): string {
  const [settled, setSettled] = useState('');
  useEffect(() => {
    const timer = setTimeout(() => setSettled(text), 1_000);
    return () => clearTimeout(timer);
  }, [text]);
  return settled;
}

/** Has the page of `test` lie where `body` shows it, and cuts the hole to see it once it is there. */
function useLive(port: AgentTestPort, test: AgentTest | null, body: { readonly current: HTMLElement | null }): void {
  const newest = useRef(test);
  newest.current = test;
  const settle = useRef(() => {});
  const id = test?.id ?? null;
  useLayoutEffect(() => {
    if (id === null) return;
    let told: string | null = null;
    const watched = new Set<Element>();
    const say = (place: Parameters<AgentTestPort['watch']>[1]): void => {
      port.watch(place === null ? null : id, place).catch((cause: unknown) => console.debug("an agent's test isn't shown live", cause));
    };
    const cover = watchCover(() => settle.current());
    settle.current = () => {
      const [now, room] = [newest.current, body.current];
      if (now === null || room === null) return;
      // One that is narrower or wider now moves what is beside it, and nothing else tells of that.
      for (const element of [room, ...document.querySelectorAll(UNDER_TEST)]) {
        if (watched.has(element)) continue;
        watched.add(element);
        cover.watch(element);
      }
      const at = fitted(room.getBoundingClientRect(), now);
      const isShown = at.width >= 1 && at.height >= 1 && !isDialogInTile();
      // The window's height counts too: the app measures from its lower edge.
      const next = isShown ? `${JSON.stringify(at)} ${window.innerHeight}` : null;
      if (next !== told) say(isShown ? at : null);
      told = next;
      cutThrough(isShown && now.live ? { left: at.x, top: at.y, right: at.x + at.width, bottom: at.y + at.height } : null);
    };
    settle.current();
    return () => {
      settle.current = () => {};
      cover.stop();
      cutThrough(null);
      if (told !== null) say(null);
    };
  }, [port, id, body]);
  useLayoutEffect(() => settle.current(), [test?.live, test?.width, test?.height]);
}

/** Draws picture after picture of `test`, while the window can be seen, and fewer while the page is live. Of which test the last one is, and whether the next one failed. */
function usePictures(
  port: AgentTestPort,
  test: AgentTest | null,
  canvas: { readonly current: HTMLCanvasElement | null },
  isLive: boolean,
): { drawn: AgentTest | null; failed: boolean } {
  const [drawn, setDrawn] = useState<AgentTest | null>(null);
  const [failed, setFailed] = useState(false);
  const newest = useRef(test);
  newest.current = test;
  const wake = useRef(() => {});
  const isRare = useRef(isLive);
  isRare.current = isLive;
  /** How many looks go as soon as they may: the first after a change can be too early to give a picture. */
  const soon = useRef(0);
  const id = test?.id ?? null;
  useEffect(() => {
    if (id === null) return;
    let live = true;
    let looking = false;
    let seen = 0;
    /** How often the app was hidden or shown. */
    let turns = 0;
    const canBeSeen = (): boolean => live && !document.hidden && newest.current?.id === id;
    const draw = async ({ jpeg, number }: TestPicture, isWanted: () => boolean): Promise<void> => {
      const bitmap = await createImageBitmap(new Blob([jpeg], { type: 'image/jpeg' }));
      const to = canvas.current;
      if (isWanted() && to !== null) {
        to.width = bitmap.width;
        to.height = bitmap.height;
        to.getContext('2d')?.drawImage(bitmap, 0, 0);
        seen = number;
        setDrawn(newest.current);
      }
      bitmap.close();
    };
    const look = async (): Promise<void> => {
      if (looking) return;
      looking = true;
      while (canBeSeen()) {
        const turn = turns;
        // What was asked for before the app was hidden is never drawn.
        const isWanted = (): boolean => canBeSeen() && turns === turn;
        let again = AGAIN_MS;
        let isWell = false;
        soon.current = Math.max(0, soon.current - 1);
        try {
          const came = await port.look(id, seen);
          if (came.kind === 'over') break; // The list says so too.
          again = came.again;
          if (came.picture !== null && isWanted()) await draw(came.picture, isWanted);
          isWell = came.kind !== 'nothing';
        } catch (cause) {
          console.debug("an agent's test gives no picture", cause);
        }
        if (!isWanted()) continue;
        setFailed(!isWell);
        // The wait is here and not in the app: without the window nothing is taken after it.
        await new Promise<void>((done) => {
          const timer = setTimeout(done, isRare.current && soon.current === 0 ? Math.max(again, LIVE_AGAIN_MS) : again);
          wake.current = () => { clearTimeout(timer); done(); };
        });
      }
      looking = false;
    };
    const onVisible = (): void => {
      turns += 1;
      wake.current();
      void look();
    };
    setFailed(false);
    document.addEventListener('visibilitychange', onVisible);
    void look();
    return () => {
      live = false;
      wake.current();
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [port, id, canvas]);
  // A copy that waited has its pictures less often: now there may be one sooner. Of a live page there is one
  // soon after the agent did something, and it has to go on with them once it isn't live.
  const state = test?.state;
  useEffect(() => {
    if (state === undefined || (state === 'waiting' && !isLive)) return;
    soon.current = 2;
    wake.current();
  }, [state === 'waiting', isLive]);
  useEffect(() => { if (!isLive) wake.current(); }, [isLive]);
  return { drawn, failed };
}
