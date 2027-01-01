import { useRef } from 'react';
import { type AgentTest, newest } from '../model/agentTests';
import { useLeavesFocus } from './useLeavesFocus';
import { StateGlyph } from '../panels/StateGlyph';
import { noRepeat } from './trackerParts';
import './testWindow.css';

interface TestMarkProps {
  /** Those it stands for, one at least. */
  tests: readonly AgentTest[];
  /** What it stands at, for who doesn't see it. */
  at: (test: AgentTest) => string;
  watched: AgentTest | null;
  onWatch: (test: AgentTest) => void;
}

/** Stands at an agent that tries a page, and opens the window that shows it: the newest of several. */
export function TestMark({ tests, at, watched, onWatch }: TestMarkProps) {
  const button = useRef<HTMLButtonElement>(null);
  const shown = tests.find(({ id }) => id === watched?.id);
  const test = shown ?? newest(tests);
  useLeavesFocus(button, (mark) => mark.closest('li')?.querySelector<HTMLElement>('.space-button, .terminal-entry'));
  if (test === null) return null;
  const doing = test.page.kind === 'app' ? 'Testing an app' : 'Testing a page';
  return (
    <button
      ref={button}
      type="button"
      className="test-mark"
      aria-label={`${doing}: watch ${at(test)}`}
      aria-pressed={shown !== undefined}
      title={shown !== undefined ? `${doing}. Click to stop watching` : `${doing}. Click to watch`}
      // The user may be typing in a terminal: a press here leaves the keyboard there.
      onMouseDown={(event) => event.preventDefault()}
      onKeyDown={noRepeat}
      onClick={() => onWatch(test)}
    >
      <StateGlyph shape="eye" />
    </button>
  );
}
