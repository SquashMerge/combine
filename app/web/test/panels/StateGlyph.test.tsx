import { render } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import type { TerminalState } from '../../src/model/hosts';
import {
  StateGlyph,
  panelStatusShape,
  terminalStateShape,
  type GlyphShape,
} from '../../src/panels/StateGlyph';

const SHAPES: readonly GlyphShape[] = [
  'filled-dot',
  'half-ring',
  'ring',
  'square',
  'dashed-ring',
  'cross',
  'check',
  'bang',
  'flag',
];

const TERMINAL_STATES: readonly TerminalState[] = ['running', 'waiting', 'idle', 'exited', 'unknown'];

const EXPECTED: Record<'half-ring' | 'bang' | 'cross', string> = {
  'half-ring':
    `<svg class="state-glyph" data-glyph="half-ring" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false"><circle cx="6" cy="6" r="4" fill="none" stroke-width="2"></circle><path d="M6 2a4 4 0 0 1 0 8z" stroke="none"></path></svg>`,
  bang:
    `<svg class="state-glyph" data-glyph="bang" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false"><path d="M6 2v5" fill="none" stroke-width="2" stroke-linecap="round"></path><circle cx="6" cy="9.75" r="1.25" stroke="none"></circle></svg>`,
  cross:
    `<svg class="state-glyph" data-glyph="cross" width="12" height="12" viewBox="0 0 12 12" fill="currentColor" stroke="currentColor" aria-hidden="true" focusable="false"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" fill="none" stroke-width="2" stroke-linecap="round"></path></svg>`,
};

describe('terminalStateShape', () => {
  it('maps every terminal state, each to its own shape', () => {
    const shapes = TERMINAL_STATES.map((state) => terminalStateShape(state));
    expect(shapes).toEqual(['filled-dot', 'half-ring', 'ring', 'square', 'dashed-ring']);
    expect(new Set(shapes).size).toBe(TERMINAL_STATES.length);
  });

  it('draws a cross for gone and nothing for another word', () => {
    expect(terminalStateShape('gone')).toBe('cross');
    expect(terminalStateShape('working')).toBeNull();
  });
});

describe('panelStatusShape', () => {
  it('maps every status kind', () => {
    expect(panelStatusShape('exited')).toBe('square');
    for (const kind of ['gone', 'lost', 'error', 'streamFailed'] as const) {
      expect(panelStatusShape(kind), kind).toBe('cross');
    }
    expect(panelStatusShape('closed')).toBeNull();
    expect(panelStatusShape(undefined)).toBeNull();
  });
});

describe('StateGlyph', () => {
  it.each(SHAPES)('draws %s as a decorative 12 by 12 svg with no text', (shape) => {
    const { container } = render(<StateGlyph shape={shape} />);
    const svg = container.querySelector('svg');
    expect(svg?.getAttribute('data-glyph')).toBe(shape);
    expect(svg?.getAttribute('class')).toBe('state-glyph');
    expect(svg?.getAttribute('aria-hidden')).toBe('true');
    expect(svg?.getAttribute('focusable')).toBe('false');
    expect(svg?.getAttribute('viewBox')).toBe('0 0 12 12');
    expect(svg?.getAttribute('width')).toBe('12');
    expect(svg?.getAttribute('height')).toBe('12');
    expect(svg?.querySelector('title')).toBeNull();
    expect(container.textContent).toBe('');
    expect(svg?.children.length).toBeGreaterThan(0);
  });

  it.each(['half-ring', 'bang', 'cross'] as const)(
    'draws %s exactly as it always has, from the shared shape specs',
    (shape) => {
      const { container } = render(<StateGlyph shape={shape} />);
      expect(container.innerHTML).toBe(EXPECTED[shape]);
    },
  );

  it('draws nothing for a null shape', () => {
    const { container } = render(<StateGlyph shape={null} />);
    expect(container.firstChild).toBeNull();
  });
});
