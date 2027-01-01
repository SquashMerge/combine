import type { AgentTest } from '../model/agentTests';
import { StateGlyph } from '../panels/StateGlyph';
import { noRepeat } from './trackerParts';
import './testWindow.css';

interface TestMarkProps {
  test: AgentTest;
  /** What it stands at, for who doesn't see it. */
  at: string;
  watched: boolean;
  onWatch: (test: AgentTest) => void;
}

/** Stands at an agent that tries a page, and opens the window that shows it. */
export function TestMark({ test, at, watched, onWatch }: TestMarkProps) {
  const doing = test.page.kind === 'app' ? 'Testing an app' : 'Testing a page';
  return (
    <button
      type="button"
      className="test-mark"
      aria-label={`${doing}: watch ${at}`}
      aria-pressed={watched}
      title={watched ? `${doing}. Click to stop watching` : `${doing}. Click to watch`}
      // The user may be typing in a terminal: a press here leaves the keyboard there.
      onMouseDown={(event) => event.preventDefault()}
      onKeyDown={noRepeat}
      onClick={() => onWatch(test)}
    >
      <StateGlyph shape="eye" />
    </button>
  );
}
