import { GLYPH_PARTS, type GlyphShape } from '../model/glyphs';
import type { AgentState } from '../model/hosts';
import type { PanelStatus } from './attachmentMachine';
import './stateGlyph.css';

export type { GlyphShape };

/** Shape for a terminal's state word; `null` for a state with no glyph. */
export function terminalStateShape(state: string): GlyphShape | null {
  switch (state) {
    case 'running':
      return 'filled-dot';
    case 'waiting':
      return 'half-ring';
    case 'idle':
      return 'ring';
    case 'exited':
      return 'square';
    case 'unknown':
      return 'dashed-ring';
    case 'gone':
      return 'cross';
    default:
      return null;
  }
}

/** Shape for an agent's state; `null` for a `done` that has been viewed. */
export function agentStateShape(state: AgentState, attention: boolean): GlyphShape | null {
  switch (state) {
    case 'idle':
      return 'ring';
    case 'working':
      return 'half-ring';
    case 'done':
      return attention ? 'check' : null;
    case 'blocked':
      return 'bang';
    case 'error':
      return 'cross';
    case 'unknown':
      return 'dashed-ring';
  }
}

/** Shape for a panel's status kind; `null` when nothing is wrong or the panel is closed. */
export function panelStatusShape(kind: PanelStatus['kind'] | undefined): GlyphShape | null {
  switch (kind) {
    case 'exited':
      return 'square';
    case 'gone':
    case 'lost':
    case 'error':
    case 'streamFailed':
      return 'cross';
    default:
      return null;
  }
}

interface StateGlyphProps {
  shape: GlyphShape | null;
}

/** React spells SVG attributes in camel case: `stroke-width` is `strokeWidth`. */
function reactAttrs(attrs: Readonly<Record<string, string>>): Record<string, string> {
  return Object.fromEntries(
    Object.entries(attrs).map(([name, value]) => [
      name.replace(/-([a-z])/g, (_, letter: string) => letter.toUpperCase()),
      value,
    ]),
  );
}

function Drawing({ shape }: { shape: GlyphShape }) {
  return (
    <>
      {GLYPH_PARTS[shape].map((part, index) => {
        const Tag = part.tag;
        return <Tag key={index} {...reactAttrs(part.attrs)} />;
      })}
    </>
  );
}

/** A decorative 12×12 shape beside a state word, so colour is never the only cue. */
export function StateGlyph({ shape }: StateGlyphProps) {
  if (shape === null) return null;
  return (
    <svg
      className="state-glyph"
      data-glyph={shape}
      width={12}
      height={12}
      viewBox="0 0 12 12"
      fill="currentColor"
      stroke="currentColor"
      aria-hidden="true"
      focusable="false"
    >
      <Drawing shape={shape} />
    </svg>
  );
}
