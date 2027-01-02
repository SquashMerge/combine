/**
 * What an agent does in its hidden test copy of a page (#563), in a window over the app that holds nothing
 * up: the rest of the app works beside it, and nothing in it or about it takes the keyboard. It only shows.
 * A picture is taken only while this asks for one.
 */
import { type CSSProperties, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { CloseButton } from '../controls/CloseButton';
import type { AgentTestPort } from '../ipc/port';
import { type AgentTest, type TestPicture, lasting, pageName, stepWords, testsIn } from '../model/agentTests';
import { PopupHandles } from './PopupHandles';
import { useLeavesFocus } from './useLeavesFocus';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import './testWindow.css';

/** How soon it looks again when the app couldn't say. */
const AGAIN_MS = 2_000;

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
  const { drawn, failed } = usePictures(port, over ? null : test, canvas);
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
  const isOld = over || pictured.id !== test.id;
  const does = over ? 'The test ended' : doing(test, null);
  const problem = failed && !over ? NO_PICTURE : null;
  const stepText = step === null ? null : `Step ${step.number} of ${step.of}: ${stepWords(step)}`;
  const ring = clicked === null || drawn === null || isOld ? null : {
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
      <header className="detail-modal-header" data-popup-header>
        <h2 id={`${id}-title`} title={pageName(test)}><bdi>{test.agentName}</bdi> tests <bdi>{pageName(test)}</bdi></h2>
        {place >= 0 && near.length > 1 && next !== undefined && (
          <TestSwitch place={place + 1} of={near.length} onNext={() => onWatch(next)} />
        )}
        <CloseButton onClick={onClose} />
      </header>
      <div className="test-body" data-dimmed={isOld ? 'true' : undefined}>
        {drawn === null && <p>{over ? '' : problem ?? 'Waiting for the first picture…'}</p>}
        <div className="test-picture" style={size} hidden={drawn === null}>
          <canvas ref={canvas} role="img" aria-label={`Picture of ${pageName(pictured)}`} />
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

/** Draws picture after picture of `test`, while the window can be seen. Of which test the last one is, and whether the next one failed. */
function usePictures(
  port: AgentTestPort,
  test: AgentTest | null,
  canvas: { readonly current: HTMLCanvasElement | null },
): { drawn: AgentTest | null; failed: boolean } {
  const [drawn, setDrawn] = useState<AgentTest | null>(null);
  const [failed, setFailed] = useState(false);
  const newest = useRef(test);
  newest.current = test;
  const wake = useRef(() => {});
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
          const timer = setTimeout(done, again);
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
  // A copy that waited has its pictures less often: now there may be one sooner.
  const isUsed = test !== null && test.state !== 'waiting';
  useEffect(() => { if (isUsed) wake.current(); }, [isUsed]);
  return { drawn, failed };
}
