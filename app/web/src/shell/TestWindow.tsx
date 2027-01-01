/**
 * What an agent does in its hidden test copy of a page (#563), in a window over the app that holds nothing
 * up: the rest of the app works beside it, and nothing in it or about it takes the keyboard. It only shows.
 * A picture is taken only while this asks for one.
 */
import { type CSSProperties, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { CloseButton } from '../controls/CloseButton';
import type { AgentTestPort } from '../ipc/port';
import { type AgentTest, type TestPicture, lasting, pageName, stepWords } from '../model/agentTests';
import { PopupHandles } from './PopupHandles';
import { type PopupPlacement, usePopupBox } from './usePopupBox';
import './testWindow.css';

/** Between two pictures, when one came at once. The app keeps the distance that what they cost asks for. */
const BREATH_MS = 50;

interface TestWindowProps {
  test: AgentTest;
  over: boolean;
  port: AgentTestPort;
  placement: PopupPlacement;
  now?: (() => number) | undefined;
  onClose: () => void;
}

export function TestWindow({ test, over, port, placement, now = Date.now, onClose }: TestWindowProps) {
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const popup = usePopupBox('test', root, placement);
  const [drawn, setDrawn] = useState<AgentTest | null>(null);
  usePictures(port, over ? null : test, canvas, setDrawn);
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
  const ring = clicked === null || over || drawn?.id !== test.id ? null : {
    left: `${(clicked.x / test.width) * 100}%`, top: `${(clicked.y / test.height) * 100}%`,
  };
  const size = { '--test-width': test.width, '--test-height': test.height } as CSSProperties;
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
        <h2 id={`${id}-title`} title={pageName(test)}>{test.agentName} tests {pageName(test)}</h2>
        <CloseButton onClick={onClose} />
      </header>
      <div className="test-body" data-dimmed={over ? 'true' : undefined}>
        {drawn === null && <p>{over ? '' : 'Waiting for the first picture…'}</p>}
        <div className="test-picture" style={size} hidden={drawn === null}>
          <canvas ref={canvas} role="img" aria-label={`Picture of ${pageName(test)}`} />
          {ring !== null && <span className="test-ring" style={ring} aria-hidden="true" />}
        </div>
      </div>
      <p className="test-says">
        <span>{over ? 'The test ended' : doing(test, at)}</span>
        {step !== null && <span className="test-step">Step {step.number} of {step.of}: {stepWords(step)}</span>}
      </p>
      <PopupHandles onKeyDown={popup.onGripKeyDown} />
    </div>
  );
}

function doing({ state, since }: AgentTest, now: number): string {
  switch (state) {
    case 'loading':
      return 'Opens the page';
    case 'reading':
      return 'Reads the page';
    case 'working':
      return 'Works in the page';
    case 'waiting':
      return `Waits for the agent, ${lasting(since, now)}`;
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

/** Draws picture after picture of `test`, while the window can be seen. */
function usePictures(
  port: AgentTestPort,
  test: AgentTest | null,
  canvas: { readonly current: HTMLCanvasElement | null },
  onDrawn: (test: AgentTest) => void,
): void {
  const newest = useRef(test);
  newest.current = test;
  const id = test?.id ?? null;
  useEffect(() => {
    if (id === null) return;
    let live = true;
    let looking = false;
    let seen = 0;
    const draw = async ({ jpeg }: TestPicture): Promise<void> => {
      const bitmap = await createImageBitmap(new Blob([jpeg], { type: 'image/jpeg' }));
      const to = canvas.current;
      if (live && to !== null && newest.current !== null) {
        to.width = bitmap.width;
        to.height = bitmap.height;
        to.getContext('2d')?.drawImage(bitmap, 0, 0);
        onDrawn(newest.current);
      }
      bitmap.close();
    };
    const look = async (): Promise<void> => {
      if (looking) return;
      looking = true;
      try {
        while (live && !document.hidden) {
          const picture = await port.picture(id, seen);
          if (!live) return;
          if (picture !== null) {
            await draw(picture);
            seen = picture.number;
          }
          await new Promise((done) => setTimeout(done, BREATH_MS));
        }
      } catch (cause) {
        // Mostly the test is over, which the list says too.
        console.debug("an agent's test gives no picture", cause);
      } finally {
        looking = false;
      }
    };
    const onVisible = (): void => void look();
    document.addEventListener('visibilitychange', onVisible);
    void look();
    return () => {
      live = false;
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [port, id, canvas, onDrawn]);
}
