import { dirname, join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { ROW_HEIGHT } from '../src/renderers/records/table';
import {
  cssFiles,
  filesUnder,
  parseRules,
  read,
  relativeToWeb,
  srcRoot,
  webRoot,
  stripComments,
  type CssRule,
} from './support/css';

const TOKEN_CSS = 'src/shell/tokens.css';
const sources = cssFiles().map((path) => ({ file: relativeToWeb(path), css: read(path) }));
const rules: (CssRule & { file: string })[] = sources.flatMap(({ file, css }) =>
  parseRules(css).map((rule) => ({ ...rule, file })),
);

const selectorList = (rule: CssRule): string[] => rule.selector.split(',').map((part) => part.trim());

function rule(selector: string): CssRule {
  const found = rules.find((candidate) => selectorList(candidate).includes(selector));
  if (found === undefined) throw new Error(`no CSS rule for ${selector}`);
  return found;
}

function declarations(selector: string): Record<string, string> {
  return Object.assign(
    {},
    ...rules.filter((candidate) => selectorList(candidate).includes(selector)).map((r) => r.declarations),
  ) as Record<string, string>;
}

it('every stylesheet is loaded by a module', () => {
  const loaded = new Set(filesUnder(srcRoot, ['.ts', '.tsx']).flatMap((path) =>
    [...read(path).matchAll(/^import '(\.[^']+\.css)';$/gm)].map((found) => resolve(dirname(path), found[1]!))));
  expect(cssFiles().filter((path) => !loaded.has(path)).map(relativeToWeb)).toEqual([]);
});

describe('base', () => {
  it('sets the page on ink, in the UI face, without ligatures', () => {
    expect(declarations('body')).toMatchObject({
      background: 'var(--ink)',
      color: 'var(--text)',
      font: '400 14px/20px var(--font-ui)',
      'font-variant-ligatures': 'none',
    });
    expect(declarations('html')['color-scheme']).toBe('dark');
    expect(declarations('::selection').background).toBe('var(--selection)');
  });

  it('sets headings in the display face at 700', () => {
    const heading = rules.find((r) => selectorList(r).includes('h1') && selectorList(r).includes('h6'));
    expect(heading?.declarations).toMatchObject({ 'font-family': 'var(--font-display)', 'font-weight': '700' });
  });

  it('sets code in the mono face and lets inline code inherit', () => {
    const code = rules.find((r) => selectorList(r).includes('code') && selectorList(r).includes('pre'));
    expect(code?.declarations['font-family']).toBe('var(--font-mono)');
    expect(declarations('code')).toMatchObject({ 'font-size': 'inherit', 'font-weight': 'inherit', color: 'inherit' });
    expect(declarations('code').background).toBeUndefined();
    expect(declarations('code').padding).toBeUndefined();
  });

  it('inherits the font into form controls', () => {
    const controls = rules.find((r) => selectorList(r).includes('textarea'));
    expect(controls?.declarations).toMatchObject({ font: 'inherit', color: 'inherit' });
  });

  it('no longer bolds every current item', () => {
    expect(rules.some((r) => r.selector === '[aria-current="true"]')).toBe(false);
  });

  it('dims by colour, not opacity', () => {
    expect(declarations('[data-dimmed="true"]')).toEqual({ color: 'var(--text-muted)' });
  });
});

describe('split dividers', () => {
  it('shows a disabled divider with the not-allowed cursor on both axes, over the axis cursors', () => {
    const axis = { h: 'col-resize', v: 'row-resize' };
    for (const dir of ['h', 'v'] as const) {
      expect(declarations(`.split[data-dir="${dir}"] > .split-divider`).cursor).toBe(axis[dir]);
      expect(declarations(`.split[data-dir="${dir}"] > .split-divider[aria-disabled="true"]`).cursor).toBe(
        'not-allowed',
      );
    }
  });
});

describe('fonts', () => {
  const fontDeclarations = rules
    .filter((r) => r.file !== TOKEN_CSS)
    .flatMap((r) =>
      Object.entries(r.declarations)
        .filter(([property]) => property === 'font-family' || property === 'font')
        .map(([property, value]) => ({ r, property, value })),
    );

  it('takes every font from a token or inherits it', () => {
    expect(fontDeclarations.length).toBeGreaterThan(0);
    for (const { r, value } of fontDeclarations) {
      expect(value, `${r.file}: ${r.selector}`).toMatch(/var\(--font-(?:display|ui|mono)\)|^inherit$/);
    }
  });

  it('uses only the bundled weights', () => {
    for (const r of rules) {
      const weight = r.declarations['font-weight'];
      if (weight !== undefined) expect(['400', '600', '700', 'inherit'], `${r.file}: ${r.selector}`).toContain(weight);
      const shorthand = r.declarations['font'];
      if (shorthand !== undefined && shorthand !== 'inherit') {
        expect(shorthand, `${r.file}: ${r.selector}`).toMatch(/^(?:400|600|700) /);
      }
    }
  });

  it('sets mono and display text at the sites that need them', () => {
    for (const selector of [
      '.terminal-entry .command',
      '.terminal-panel__backend',
      '.terminal-panel__switcher',
      '.view-panel-snippet',
      '.combine-markdown code',
    ]) {
      expect(declarations(selector)['font-family'], selector).toBe('var(--font-mono)');
    }
    for (const selector of ['.rail-brand__name', '.terminal-panel__name']) {
      expect(declarations(selector)['font-family'], selector).toBe('var(--font-display)');
      expect(declarations(selector)['font-weight'], selector).toBe('700');
    }
  });
});

describe('a changed Markdown block', () => {
  it('is marked with a bar that neither moves, fades nor takes room, so reduced motion needs no other', () => {
    const marks = rules.filter((r) => r.selector.includes('.combine-changed'));
    // The second five are of what changed since an older text, which this bar lies over.
    expect(marks).toHaveLength(10);
    for (const r of marks) expect(Object.keys(r.declarations), r.selector).toEqual(['box-shadow']);
  });
});

describe('the find bar', () => {
  it('stays at the top of the view and takes no height', () => {
    expect(declarations('.view-panel-find')).toMatchObject({ position: 'sticky', top: '0', flex: 'none', height: '0' });
    expect(declarations('.view-panel-find-bar').position).toBe('absolute');
  });

  it('marks each match, and the current one apart', () => {
    expect(declarations('::highlight(combine-find)')).toEqual({ 'background-color': 'var(--selection)', color: 'var(--text)' });
    expect(declarations('::highlight(combine-find-current)')).toEqual({ 'background-color': 'var(--purple)', color: 'var(--ink)' });
  });
});

describe('comments on a Markdown document', () => {
  it('lie over the document and are cut to it, so that they never make it longer', () => {
    expect(declarations('.panel-comments')).toMatchObject({ position: 'absolute', inset: '0', overflow: 'clip' });
    expect(declarations('.panel-comments > *').position).toBe('absolute');
    expect(declarations('.view-panel-page')).toMatchObject({ position: 'relative', flex: '1 0 auto' });
  });

  it('tint a passage in a colour text is read on', () => {
    expect(declarations('::highlight(combine-comment)')).toEqual({ 'background-color': 'var(--diff-changed)', color: 'var(--text)' });
    expect(declarations('::highlight(combine-comment-picked)')).toEqual({ 'background-color': 'var(--diff-mark)', color: 'var(--text)' });
  });
});

describe('source', () => {
  it('has no nested at-rules and no global box-sizing', () => {
    for (const { file, css } of sources) {
      // Three kinds of query are allowed. In changedMarks.css, once: an edge where a tint is too little. In shell.css, once: a tab's × hides only where a pointer can hover
      // to bring it back. In tracker.css and webPage.css, by size
      // alone: the popup, and the line over a web page, are laid out anew where they are low or narrow.
      const hoverRule = /@media \(hover: hover\) \{\s*\.tab-wrap:not\(:hover\)[^{}]*> \.tab-close \{[^{}]*\}\s*\}/;
      const stripped = stripComments(css);
      // Only on its own, not inside another: each block is taken out whole, and what is in it is looked at too.
      const sizeQuery = /^@(?:container|media) \((?:min|max)-(?:width|height): \d+px\) \{\n((?: .*\n|\n)*)\}$/gm;
      const contrastRule = /@media \(prefers-contrast: more\), \(forced-colors: active\) \{\s*[^{}]*\{\s*outline: 1px solid var\(--text\);\s*\}\s*\}/;
      const flat = file === 'src/shell/shell.css' ? stripped.replace(hoverRule, '')
        : file === 'src/renderers/changedMarks.css' ? stripped.replace(contrastRule, '')
        : ['src/shell/tracker.css', 'src/shell/webPage.css'].includes(file) ? stripped.replace(sizeQuery, '$1') : stripped;
      expect(flat, file).not.toMatch(/@(?:media|supports|layer|container)/);
    }
    expect(rules.some((r) => r.declarations['box-sizing'] !== undefined && /^(?:\*|html|body)$/.test(r.selector))).toBe(
      false,
    );
  });
});

describe('buttons', () => {
  it('rounds every button to 8px on a control border', () => {
    expect(declarations('button')).toMatchObject({
      'border-radius': '8px',
      border: '1px solid var(--control-border)',
      'min-height': '28px',
    });
  });

  it('gives a popup the × of a panel’s tab, always shown', () => {
    expect(declarations('.popup-close')).toEqual(declarations('.tab-close'));
    expect(declarations('.popup-close:hover')).toEqual({ color: 'var(--text)', background: 'var(--raised)' });
  });

  it('dims a disabled button with the shared opacity', () => {
    expect(declarations('button:disabled').opacity).toBe('var(--disabled-opacity)');
    expect(declarations('button[aria-disabled="true"]').opacity).toBe('var(--disabled-opacity)');
  });

  it('puts the primary style on Add terminal alone', () => {
    const hits = filesUnder(srcRoot, ['.ts', '.tsx']).filter((path) => read(path).includes('button-primary'));
    expect(hits.map(relativeToWeb)).toEqual(['src/shell/AddTerminalMenu.tsx']);
    const occurrences = read(hits[0] ?? '').split('button-primary').length - 1;
    expect(occurrences).toBe(1);
  });

  it('keeps amber backgrounds to the primary button', () => {
    const amber = rules.filter((r) =>
      ['background', 'background-color'].some((property) => r.declarations[property]?.includes('var(--amber)')),
    );
    expect(amber.length).toBeGreaterThan(0);
    for (const r of amber) expect(r.selector, r.file).toContain('.button-primary');
    expect(declarations('.button-primary').background).toBe('var(--amber)');
    expect(declarations('.button-primary')['color']).toBe('var(--ink)');
  });

  it('marks the destructive confirm button in the danger colour', () => {
    expect(declarations('.button-danger')).toEqual({ 'border-color': 'var(--danger)', color: 'var(--danger)' });
  });
});

describe('controls', () => {
  it('keeps a box where it is beside its label when it is ticked', () => {
    expect(rules.find((r) => r.selector === 'input:is([type="checkbox"], [type="radio"])')?.declarations).toMatchObject({ contain: 'layout' });
  });

  it('draws the focus ring of a box outside it, as its fill has the ring\'s colour', () => {
    expect(rules.find((r) => r.selector === 'input:is([type="checkbox"], [type="radio"]):focus-visible')?.declarations).toEqual({ 'outline-offset': '2px' });
    // Nothing more specific draws it inside again.
    expect(rules.filter((r) => /checkbox|radio/.test(r.selector) && r.declarations['outline-offset'] !== undefined)).toHaveLength(1);
  });

  const marks = 'input:is([type="checkbox"], [type="radio"])';
  const own = (selector: string) => rules.find((r) => r.selector === selector)?.declarations ?? {};

  it('draws every control itself, since macOS draws its own without colour in a window that is not active', () => {
    for (const selector of [marks, 'input[type="search"]']) expect(own(selector).appearance, selector).toBe('none');
    // Its select is a button with a list (controls/Select.tsx), so none of the browser's is left.
    expect(filesUnder(srcRoot, ['.tsx']).filter((path) => /<select\b/.test(read(path)))).toEqual([]);
  });

  it('tells what is chosen by a mark, not by colour alone', () => {
    expect(own(marks).border).toBe('1px solid var(--control-border)');
    expect(own(`${marks}:checked`)).toEqual({ 'border-color': 'var(--purple)', background: 'var(--purple)' });
    expect(own('input[type="checkbox"]:checked::before').border).toBe('solid var(--ink)');
    expect(own('input[type="radio"]:checked::before').border).toBe('3px solid var(--ink)');
  });
});

describe('rail', () => {
  it('sits on the surface with the selected space in purple and 600', () => {
    expect(declarations('.shell > nav').background).toBe('var(--chrome)');
    expect(declarations('nav[aria-label="Spaces"] button[aria-current="true"]')).toEqual({
      background: 'var(--purple)',
      color: 'var(--ink)',
      'font-weight': '600',
    });
  });

  it('raises the pressed All spaces toggle with a lavender border and 600', () => {
    expect(declarations('.rail-header > button[aria-pressed="true"]')).toEqual({
      background: 'var(--raised)',
      'border-color': 'var(--lavender)',
      'font-weight': '600',
    });
  });

  // jsdom does no layout, so these pin the rules that keep a long unbroken folder name inside the
  // 280 px rail: the name is cut on one line, and the + never shrinks under it.
  it('cuts a long space name on one line and keeps the + beside it', () => {
    expect(declarations('.space-button')).toMatchObject({ flex: '1 1 0', 'min-width': '0', overflow: 'hidden' });
    expect(declarations('.space-name')).toMatchObject({
      'min-width': '0',
      overflow: 'hidden',
      'text-overflow': 'ellipsis',
      'white-space': 'nowrap',
    });
    expect(declarations('.button-primary.add-terminal')).toEqual({
      flex: 'none',
      width: '24px',
      height: '24px',
      'min-height': '24px',
      padding: '0',
    });
    expect(declarations('.shell > nav')).toMatchObject({ width: '280px', 'overflow-y': 'auto' });
  });

  it('keeps a menu inside the window and wraps all of its text', () => {
    expect(declarations('.popup')).toMatchObject({
      'box-sizing': 'border-box',
      'max-width': 'min(320px, var(--available-width))',
      'max-height': 'var(--available-height)',
      'overflow-y': 'auto',
      // Labels, slots, folders, panel IDs, reasons, errors: any may be one unbroken word.
      'overflow-wrap': 'anywhere',
    });
    for (const r of rules.filter((found) => selectorList(found).some((s) => /^\.(popup|spawn-menu)/.test(s)))) {
      expect(r.declarations['overflow-wrap'] ?? 'anywhere', r.selector).toBe('anywhere');
      expect(r.declarations['white-space'] ?? 'pre-wrap', r.selector).toMatch(/^(pre-wrap|normal)$/);
      expect(r.declarations['word-break'], r.selector).toBeUndefined();
      expect(r.declarations['text-overflow'], r.selector).toBeUndefined();
    }
    expect(declarations('.spawn-menu .command')['white-space']).toBe('pre-wrap');
  });

  it('keeps the terminal action beside its entry, hidden until the row is hovered or focused', () => {
    expect(declarations('.terminal-action')).toMatchObject({
      flex: 'none',
      width: '24px',
      color: 'transparent',
    });
    expect(declarations('.space-terminals > li[data-actionable="true"] > .terminal-entry')).toMatchObject({
      flex: '1 1 auto',
      'min-width': '0',
    });
    expect(declarations('.space-terminals > li[data-actionable="true"]')).toMatchObject({
      display: 'flex',
      'align-items': 'center',
    });
    expect(declarations('.space-terminals > li:hover > .terminal-action').color).toBe('var(--text-muted)');
    expect(declarations('.space-terminals > li:focus-within > .terminal-action').color).toBe('var(--text-muted)');
    expect(declarations('.space-terminals > li > .terminal-action:hover:not(:disabled):not([aria-disabled="true"])').color).toBe('var(--text)');
  });

  it('keeps the events mark beside its entry on a row with no action button', () => {
    expect(declarations('.space-terminals > li[data-marked="true"]')).toMatchObject({
      display: 'flex',
      'align-items': 'center',
      gap: '4px',
    });
    expect(declarations('.space-terminals > li[data-marked="true"] > .terminal-entry')).toMatchObject({
      flex: '1 1 auto',
      'min-width': '0',
    });
    expect(declarations('.events-mark')).toMatchObject({ flex: 'none', color: 'var(--text-muted)' });
  });

  it('borders the active terminal entry in purple', () => {
    expect(declarations('li[aria-current="true"] > .terminal-entry')).toEqual({
      background: 'var(--raised)',
      'border-color': 'var(--purple)',
    });
  });
});

describe('tabs and tiles', () => {
  it('underlines the shown tab in lavender and bolds it', () => {
    expect(declarations('.tile-bar [role="tab"]')['border-bottom']).toBe('2px solid transparent');
    expect(declarations('.tile-bar [role="tab"][aria-selected="true"]')).toEqual({
      'border-bottom-color': 'var(--lavender)',
      color: 'var(--text)',
      'font-weight': '600',
    });
  });

  it('rounds the tile and draws the focused tile with an inset second border', () => {
    expect(declarations('.tile')).toMatchObject({
      'border-radius': '12px',
      padding: '1px',
      background: 'var(--surface)',
      border: '1px solid var(--raised)',
    });
    expect(declarations('.tile[aria-current="true"]')).toEqual({
      'border-color': 'var(--purple)',
      'box-shadow': 'inset 0 0 0 1px var(--purple)',
    });
  });

  it('raises the selected palette option with a lavender left rule', () => {
    expect(declarations('.palette li')['border-left']).toBe('2px solid transparent');
    expect(declarations('.palette li[aria-selected="true"]')).toMatchObject({
      background: 'var(--raised)',
      'border-left-color': 'var(--lavender)',
    });
  });
});

describe('dialog stacking', () => {
  it('draws a menu over the window it is in, and under every window opened over that', () => {
    const at = Number(declarations('.popup-place')['z-index']);
    for (const over of ['.confirm-backdrop', '.palette-backdrop', '.settings-backdrop']) expect(Number(declarations(over)['z-index'])).toBeGreaterThan(at);
    // One of its own would put the menu in it, and its number against nothing.
    expect(declarations('.shell')).not.toHaveProperty('z-index');
    expect(Number(declarations('.record-menu')['z-index'])).toBeLessThan(at);
    expect(Number(declarations('.record-menu')['z-index'])).toBeGreaterThan(Number(declarations('.test-window')['z-index']));
  });

  it.each(['.confirm-backdrop', '.palette-backdrop', '.settings-backdrop', '.tile-drop-shield'])(
    'stacks %s above every xterm layer, so a click never reaches a terminal canvas',
    (selector) => {
      const xtermCss = read(join(webRoot, 'node_modules/@xterm/xterm/css/xterm.css'));
      const layers = [...stripComments(xtermCss).matchAll(/z-index:\s*(\d+)/g)].map((match) => Number(match[1]));
      expect(layers.length).toBeGreaterThan(0);
      const backdrop = declarations(selector);
      expect(backdrop.position).toBe('fixed');
      expect(Number(backdrop['z-index'])).toBeGreaterThan(Math.max(...layers));
    },
  );
});

describe('palette and panel header', () => {
  it('dims the palette backdrop with the scrim', () => {
    expect(declarations('.palette-backdrop').background).toBe('var(--scrim)');
    expect(declarations('.confirm-backdrop').background).toBe('var(--scrim)');
    expect(declarations('.palette')).toMatchObject({ background: 'var(--surface)', 'border-radius': '12px' });
  });

  it('puts the panel header on the surface and its failures in the danger colour', () => {
    expect(declarations('.terminal-panel__header')).toMatchObject({
      background: 'var(--surface)',
      color: 'var(--text-muted)',
      'min-height': '40px',
    });
    for (const status of ['gone', 'lost', 'error', 'streamFailed']) {
      expect(declarations(`.terminal-panel__status [data-status="${status}"]`).color).toBe('var(--danger)');
    }
  });

  it('paints the terminal view from the look and the letterbox from the chrome', () => {
    expect(declarations('.terminal-view')).toMatchObject({ background: 'var(--terminal-background)' });
    expect(declarations('.terminal-view[data-letterboxed="true"]')).toMatchObject({
      background: 'var(--chrome)',
    });
  });

  // Centred by the flex box itself, a terminal larger than its tile would lose its first lines.
  it('centres a terminal that is smaller than its tile, and shows the start of a larger one', () => {
    expect(declarations('.terminal-view__viewport')).toMatchObject({ flex: 'none', margin: 'auto' });
    expect(declarations('.terminal-view')).toMatchObject({ display: 'flex', overflow: 'hidden' });
    expect(Object.keys(declarations('.terminal-view')).filter((name) => /^(align|justify|place)-/.test(name))).toEqual([]);
  });

  it('keeps a held instance unseen but in place, so it paints and can take the focus (#311)', () => {
    expect(declarations('.terminal-view[data-held="true"] .terminal-view__viewport')).toEqual({ opacity: '0' });
  });

  it('shows the overlay chip raised', () => {
    expect(declarations('.terminal-view__overlay')).toMatchObject({
      background: 'var(--raised)',
      color: 'var(--text)',
      'border-radius': '8px',
    });
  });

  it('raises the client state error with a danger border', () => {
    expect(declarations('.client-state-error')).toMatchObject({
      background: 'var(--raised)',
      border: '1px solid var(--danger)',
    });
  });

  it('lets a notice title shrink to its ellipsis instead of widening the rail', () => {
    expect(declarations('.agent-notice-open')['min-width']).toBe('0');
    expect(declarations('.agent-notice-text')['min-width']).toBe('0');
    for (const part of ['.agent-notice-title', '.agent-notice-detail']) {
      expect(declarations(part)).toMatchObject({ overflow: 'hidden', 'text-overflow': 'ellipsis', 'white-space': 'nowrap' });
    }
    expect(declarations('.agent-notice-dismiss').flex).toBe('none');
  });
});

describe('focus and opacity', () => {
  it('rings every focused element in lavender, inset inside tiles and the palette', () => {
    expect(declarations(':focus-visible')).toEqual({ outline: '2px solid var(--lavender)', 'outline-offset': '2px' });
    expect(declarations('.tile :focus-visible')['outline-offset']).toBe('-2px');
    expect(declarations('.palette :focus-visible')['outline-offset']).toBe('-2px');
  });

  it('never removes an outline', () => {
    for (const r of rules) {
      for (const property of ['outline', 'outline-style', 'outline-width']) {
        expect(r.declarations[property] ?? 'set', `${r.file}: ${r.selector}`).not.toMatch(/^(?:none|0|0px)$/);
      }
    }
  });

  it('uses opacity only for disabled controls, an unhovered tab ×, a drag source, the offline tile, the stale screen, a held instance, the greyed last good result, a record that is gone, a picture that is and that of a test that ended', () => {
    const used = rules
      .filter((r) => r.declarations['opacity'] !== undefined)
      .map((r) => `${r.selector} = ${r.declarations['opacity']}`)
      .sort();
    expect(used).toEqual(
      [
        '.combine-markdown .combine-removed img = 0.5',
        '.data-panel-content[data-greyed] = var(--disabled-opacity)',
        '.record-sheet-body [data-greyed] = var(--disabled-opacity)',
        '.tab-wrap:not(:hover):not(:has(> [role="tab"]:focus-visible, > .tab-close:focus)) > .tab-close = 0',
        '.layout[data-offline] .tile = 0.85',
        '.test-body[data-dimmed="true"] > .test-picture = var(--disabled-opacity)',
        '.terminal-view[data-held="true"] .terminal-view__viewport = 0',
        '.terminal-view__viewport[data-dimmed="true"] = 0.4',
        'button:disabled, button[aria-disabled="true"] = var(--disabled-opacity)',
        ':is(input, textarea):is(:disabled, [aria-disabled="true"]) = var(--disabled-opacity)',
        '[role="tab"][data-dragging="true"], .tile[data-dragging="true"] > .tile-bar = var(--disabled-opacity)',
      ].sort(),
    );
  });
});

describe('hidden buttons and the records modal', () => {
  it('a hidden button stays hidden although buttons are inline-flex', () => {
    expect(declarations('button')).toMatchObject({ display: 'inline-flex' });
    expect(declarations('button[hidden]')).toMatchObject({ display: 'none' });
  });

  it('the records modal leaves the scrolling to the drawn view', () => {
    expect(declarations('.records-modal-body')).toMatchObject({
      'min-height': 'clamp(0px, 100vh - 260px, min(240px, 30vh))',
      display: 'flex',
      'flex-direction': 'column',
      overflow: 'hidden',
    });
    expect(declarations('.records-modal-body > .data-panel')).toMatchObject({ flex: '0 1 auto', height: 'auto' });
    expect(declarations('.records-modal-body .data-panel-content:not([hidden])')).toMatchObject({
      display: 'flex',
      'flex-direction': 'column',
    });
    expect(declarations('.records-modal-body .combine-records')).toMatchObject({ flex: '0 1 auto', height: 'auto' });
  });

  // What this gives in a layout engine is on the manual page `popups.html?show=records` (`window.cut()`).
  it('the modal gives way by its body, then the thread’s list, and keeps the thread’s line, the box and the footer', () => {
    expect(declarations('.records-modal')).toMatchObject({
      display: 'flex', 'flex-direction': 'column', 'max-height': '80vh',
    });
    expect(declarations('.records-modal-body')).toMatchObject({ flex: '1 1000 auto', 'min-height': 'clamp(0px, 100vh - 260px, min(240px, 30vh))' });
    expect(declarations('.records-modal > .request-thread')).toMatchObject({ flex: '0 1 auto', 'min-height': '0' });
    expect(declarations('.records-modal > .request-thread .request-list')).toMatchObject({
      'min-height': '0', 'max-height': '24vh',
    });
    for (const kept of ['.request-line', '.request-box', '.records-modal-footer']) {
      expect(declarations(kept).flex).toBe('none');
    }
  });

  it('with no room left the thread scrolls between its line and Send, and the field’s stretching ends there', () => {
    const line = '.records-modal > .request-thread > .request-line';
    const buttons = '.records-modal > .request-thread > .request-box > .request-buttons';
    expect(declarations(line)).toMatchObject({ position: 'sticky', background: 'var(--surface)', top: '0' });
    expect(declarations(buttons)).toMatchObject({ position: 'sticky', background: 'var(--surface)', bottom: 'min(0px, (100vh - 240px) * 1000)' });
    expect(declarations('.records-modal > .request-thread textarea')['max-height'])
      .toBe('max(54px, min(var(--most) - 300px, 120px), var(--most) - 492px)');
  });

  it('a moved popup of its own height never passes the window’s margin, with the request box open too', () => {
    const placed = '.records-modal-backdrop > .records-modal[data-placed]';
    expect(declarations(placed)['max-height']).toBe('min(80vh + 42px, 100vh - 24px)');
    expect(declarations(`${placed}:has(.request-box)`)['max-height']).toBe('min(max(80vh + 42px, 480px), 100vh - 24px)');
    expect(declarations(`${placed}[data-sized="height"]`)['max-height']).toBe('none');
  });

  it('a View that is one table fills a popup with a height of its own', () => {
    const table = '[data-sized="height"] > .detail-modal-body .data-panel-content > .combine-view__action-boundary > .combine-view__table';
    expect(declarations(table)).toMatchObject({ flex: '1 1 0', 'block-size': 'auto' });
  });

  it('a long error in the modal wraps and scrolls, and the buttons keep their room', () => {
    expect(declarations('.records-modal-notes')).toMatchObject({
      'min-width': '0',
      'overflow-wrap': 'anywhere',
      'overflow-y': 'auto',
    });
    expect(declarations('.records-modal-footer .confirm-actions')).toMatchObject({ flex: 'none' });
  });
});

describe('a View badge', () => {
  it('draws no pill when it has nothing to say', () => {
    expect(declarations('.combine-view__badge:empty').display).toBe('none');
  });
});

describe('the data panel header', () => {
  it('keeps the word, the age and the pending note on one line, cut with an ellipsis', () => {
    expect(declarations('.data-panel-summary')).toMatchObject({
      'min-width': '0',
      overflow: 'hidden',
      'white-space': 'nowrap',
      'text-overflow': 'ellipsis',
    });
    expect(declarations('.data-panel-header')['flex-wrap']).toBeUndefined();
    // Nothing in the summary can turn wrapping back on.
    for (const part of ['.data-panel-word', '.data-panel-detail', '.data-panel-pending']) {
      expect(declarations(part)['white-space'], part).toBeUndefined();
    }
  });

  it('keeps a table panel status on the toolbar line with the row count, cut with an ellipsis', () => {
    expect(declarations('.records-tally')).toMatchObject({
      'min-width': '0',
      overflow: 'hidden',
      'white-space': 'nowrap',
      'text-overflow': 'ellipsis',
    });
    expect(declarations('.records-toolbar')['flex-wrap']).toBeUndefined();
    // Nothing on that line can turn wrapping back on.
    for (const part of ['.records-count', '.records-status', '.data-panel-loaded', '.data-panel-toolbar-status']) {
      expect(declarations(part)['white-space'], part).toBeUndefined();
      expect(declarations(part).display, part).toBeUndefined();
    }
    // Empty, the slot adds no room.
    expect(declarations('.records-status')).toEqual({});
  });

  it('gives the pending note room only when it has text: empty, it adds no gap and no width', () => {
    const empty = declarations('.data-panel-pending');
    for (const property of ['margin', 'margin-left', 'margin-inline-start', 'padding', 'padding-left', 'width', 'min-width', 'flex', 'gap']) {
      expect(empty[property], property).toBeUndefined();
    }
    expect(declarations('.data-panel-pending:not(:empty)')).toEqual({ 'margin-left': '8px' });
  });
});

describe('tables and views', () => {
  it('underlines a link at rest with the share of its colour that themeContrast.test.ts measures', () => {
    expect(declarations('.combine-view__link-label[role="link"]')['text-decoration-color']).toBe('color-mix(in srgb, currentColor 70%, transparent)');
    // The rows by name: the tile in use is `aria-current` too.
    for (const chosen of ['.combine-view__list-item[aria-current="true"]', '.combine-view__table .records-row[aria-selected="true"]']) {
      expect(declarations(`${chosen} .combine-view__link-label[role="link"]`)['text-decoration-color']).toBe('currentColor');
    }
  });

  it('keeps the chips of a table cell on one line, so that the cell cuts them and none lies over the next row', () => {
    // A flex box would wrap them whatever its white space says, and would copy each on a line of its own.
    expect(rules.find((r) => r.selector === '.combine-view__chips')?.declarations).toEqual({ 'font-size': '0', 'line-height': '0' });
    expect(rules.find((r) => r.selector.startsWith('.combine-view__table :is(') && r.selector.includes('.combine-view__chips'))?.declarations)
      .toEqual({ 'white-space': 'nowrap' });
  });

  it('parts rows by the soft line, and keeps their height, which table.ts counts with', () => {
    expect(declarations(':root')['--line']).toBe('color-mix(in srgb, var(--control-border) 35%, transparent)');
    expect(declarations('.records-row')).toMatchObject({ height: `${ROW_HEIGHT}px`, 'border-bottom': '1px solid var(--line)' });
    expect(declarations('.records-head')).toMatchObject({ background: 'var(--surface)', 'border-bottom': '1px solid var(--line)' });
    expect(declarations('.records-row:hover')).toEqual({ background: 'var(--raised)' });
  });

  it('leaves a link its underline, so that it is told by more than colour', () => {
    expect(declarations('.combine-view__link-label[role="link"]')['text-decoration']).toBe('underline');
  });

  it('draws the edge of a badge in its tone, around text on a colour its contrast is measured on', () => {
    expect(declarations('.combine-view__badge')).toMatchObject({ background: 'var(--raised)', border: '1px solid var(--line)' });
  });
});

describe('the buttons of a tile', () => {
  const button = '.tile-actions > button';
  it('have no frame at rest, but one under the pointer and when pressed, and keep their size', () => {
    expect(declarations(button)).toMatchObject({ width: '34px', 'border-color': 'transparent' });
    expect(declarations('button')['min-height']).toBe('28px');
    expect(rules.find((r) => r.selector.startsWith(`${button}:hover`))?.declarations['border-color']).toBe('var(--control-border)');
    expect(declarations(`${button}[aria-pressed="true"]`)['border-color']).toBe('var(--lavender)');
    expect(rules.find((r) => r.selector.startsWith(`${button}:hover`))?.selector).toContain(':not([aria-pressed="true"])');
  });
});

describe('About', () => {
  it('has its own width over that of the popups it shares a frame with, whichever sheet comes last', () => {
    expect(declarations('.detail-modal.about-dialog').width).toBe('min(640px, 100%)');
    expect(rules.some((r) => r.selector === '.about-dialog')).toBe(false);
  });
});

describe('a narrow tile', () => {
  // What this comes to at every width, test/manual/web-pages.html and app-urls.html?check measure.
  it('asks the width of the line over a page, not of the page, whose questions are fixed to the window', () => {
    expect(declarations('.web-line')['container-type']).toBe('inline-size');
    expect(rules.filter((r) => /\.web-(?:page|tile)$/.test(r.selector) && r.declarations['container-type'] !== undefined)).toEqual([]);
  });

  it('keeps the menu of a web page in it, and the words on the sandbox whole', () => {
    expect(declarations('.web-head .web-unsandboxed').flex).toBe('none');
    expect(declarations('.web-menu').flex).toBe('none');
    for (const part of ['.web-title', '.web-by', '.web-head .web-reach']) {
      expect(declarations(part), part).toMatchObject({ overflow: 'hidden', flex: expect.stringMatching(/^[01] 1 /) as string });
    }
  });

  it('keeps the second row over a web page open when nothing is in it', () => {
    expect(declarations('.web-head > .web-by[role="status"]')).toMatchObject({ display: 'block', 'min-height': '24px' });
  });

  it('puts the choice of terminals under the name', () => {
    expect(declarations('.terminal-panel__title')).toMatchObject({ 'flex-wrap': 'wrap', 'min-width': '0' });
    expect(declarations('.terminal-panel__switcher')['max-width']).toBe('100%');
  });
});

describe('approval sheet', () => {
  it('keeps its text readable and its buttons on screen, whatever the title and the error are', () => {
    expect(declarations('.approve-sheet')).toMatchObject({
      display: 'flex', 'max-height': 'calc(85vh - 16px)', overflow: 'auto', 'overflow-wrap': 'anywhere',
      width: 'min(620px, calc(100vw - 24px))',
    });
    expect(declarations('.approve-sheet-body')).toMatchObject({ flex: '0 1000 auto', overflow: 'auto', 'min-height': 'min(120px, 25vh)' });
    // A percentage of a sheet without a height of its own has no effect.
    expect(declarations('.approve-sheet > h2')).toMatchObject({ flex: '0 1 auto', 'max-height': '72px', overflow: 'auto' });
    expect(declarations('.approve-sheet-state')).toMatchObject({ flex: '0 100 auto', 'max-height': '25vh', overflow: 'auto' });
    expect(declarations('.approve-sheet .confirm-actions')).toEqual({ flex: 'none' });
    expect(declarations('.approve-sheet-data').background).toBeDefined();
    expect(declarations('.approve-sheet-data')['white-space']).toBe('break-spaces');
  });
});

describe('app URL dialog', () => {
  it('ends above the lower edge of a low window, and scrolls', () => {
    expect(declarations('.confirm-backdrop')['padding-top']).toBe('15vh');
    expect(declarations('.app-url-dialog')).toMatchObject({ 'max-height': 'calc(85vh - 16px)', 'overflow-y': 'auto' });
  });
});

describe('plugins screen', () => {
  it('holds one height and wraps what a host sends, so its buttons stay on screen', () => {
    expect(declarations('.plugins')).toMatchObject({
      display: 'flex', height: 'min(640px, calc(85vh - 16px))', 'overflow-wrap': 'anywhere',
      width: 'min(620px, calc(100vw - 32px))',
    });
    // A title that shrinks is squeezed to nothing by a long review.
    expect(declarations('.plugins > header').flex).toBe('none');
    expect(declarations('.plugins__body')).toMatchObject({ overflow: 'auto', 'min-height': '0' });
    expect(declarations('.plugins .confirm-actions')).toEqual({ flex: 'none', 'flex-wrap': 'wrap' });
    expect(declarations('.plugins .plugins__body .plugins__command')).toMatchObject({
      'white-space': 'pre-wrap', 'unicode-bidi': 'bidi-override', direction: 'ltr',
    });
  });

  it('keeps Cancel and confirm where they can never overlap', () => {
    expect(declarations('.plugins .plugins__review-actions'))
      .toEqual({ 'flex-wrap': 'nowrap', 'justify-content': 'space-between' });
    expect(declarations('.plugins__review-actions button:first-child')).toEqual({ flex: 'none' });
    expect(declarations('.plugins__review-actions button + button')).toEqual({ 'min-width': '0' });
  });

  it('keeps notices out of the scrolling text and the list usable in a small window', () => {
    expect(declarations('.plugins__notice')).toMatchObject({ 'max-height': '40%', overflow: 'auto' });
    // A basis taken from a long list or review would shrink the notice beside it to a sliver.
    expect(declarations('.plugins__scroll')).toMatchObject({ flex: '1 1 0', overflow: 'auto', 'min-height': '0' });
    expect(declarations('.plugins__body').flex).toBe('1 1 0');
    expect(declarations('.plugins__scroll > .plugins__body').flex).toBe('1 0 120px');
  });
});

describe('a value that changed', () => {
  it('has the changed ground, rounded, with no room, movement or bar', () => {
    for (const { file, declarations: found } of rules.filter((r) => r.selector.includes('[data-changed]'))) {
      expect(file).toBe('src/renderers/changedMarks.css');
      for (const property of Object.keys(found)) expect(property).not.toMatch(/^(border(-.*)?-width|animation|transition|transform|font.*)$/);
    }
    expect(declarations('[data-changed]').background).toBe('var(--changed)');
    // The sides give back what they take, and a cell keeps its own room.
    const { 'margin-inline': margin, 'padding-inline': padding } = declarations('[data-changed]');
    expect(margin).toBe(`-${padding}`);
    expect(`0 ${declarations('.records-cell[data-changed]')['padding-inline']}`).toBe(declarations('.records-cell').padding);
    expect(declarations('.records-cell[data-changed]::before')).toMatchObject({ background: 'var(--changed)', 'border-radius': '6px' });
  });

  it('keeps half of the colour of its words, as themeContrast.test.ts measures', () => {
    const css = read(join(srcRoot, 'renderers/changedMarks.css'));
    expect([...css.matchAll(/color-mix\(in srgb, var\((--[\w-]+)\) (\d+)%, var\(--text\)\)/g)].map((m) => [m[1], m[2]]))
      .toEqual(['--lavender', '--success', '--amber', '--danger'].map((tone) => [tone, '50']));
  });
});
