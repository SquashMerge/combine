import { describe, expect, it } from 'vitest';
import { LOOK_VARIABLE_NAMES, DEFAULT_LOOK, lookVariables } from '../src/model/look';
import { FONT_FAMILY } from '../src/model/tokens';
import { cssFiles, filesUnder, parseRules, read, relativeToWeb, srcRoot, stripComments } from './support/css';

const NOT_SET_BY_THE_LOOK = ['--font-display', '--disabled-opacity'];
const OTHER_ALLOWED = ['--popup-height', '--records-columns', '--sheet-room'];

const tokensPath = `${srcRoot}/shell/tokens.css`;
const tokenNames = Object.keys(parseRules(read(tokensPath))[0]?.declarations ?? {});

const declaredInRules = new Set<string>();
for (const path of cssFiles().filter((file) => file !== tokensPath)) {
  for (const rule of parseRules(read(path))) {
    for (const property of Object.keys(rule.declarations)) {
      if (property.startsWith('--')) declaredInRules.add(property);
    }
  }
}

const allowed = new Set<string>([...LOOK_VARIABLE_NAMES, ...NOT_SET_BY_THE_LOOK, ...OTHER_ALLOWED, ...declaredInRules]);
const references = (text: string): string[] =>
  [...text.matchAll(/var\(\s*(--[\w-]+)/g)].map((found) => found[1] ?? '');

describe('look CSS variables', () => {
  it('equal tokens.css declarations with the two the look does not set', () => {
    expect([...LOOK_VARIABLE_NAMES, ...NOT_SET_BY_THE_LOOK].sort()).toEqual([...tokenNames].sort());
    expect(tokenNames).toHaveLength(32);
  });

  it('--font-ui and --font-mono are set by the look', () => {
    const variables = lookVariables(DEFAULT_LOOK);
    expect(variables['--font-ui']).toBe(FONT_FAMILY.ui);
    expect(variables['--font-mono']).toBe(FONT_FAMILY.mono);
    expect(LOOK_VARIABLE_NAMES).toContain('--font-ui');
    expect(LOOK_VARIABLE_NAMES).toContain('--font-mono');
    expect(NOT_SET_BY_THE_LOOK).toContain('--font-display');
  });

  // Base UI sets these on what it places: how much room there is, and the width of the button.
  const PLACED = ['--available-width', '--available-height', '--anchor-width'];
  // The size of the page in an agent's test, which its window sets on the picture.
  const PAGE_SIZE = ['--test-width', '--test-height'];

  it('closes over every var() in CSS outside tokens.css', () => {
    const unknown = cssFiles()
      .filter((path) => path !== tokensPath)
      .flatMap((path) =>
        references(stripComments(read(path)))
          .filter((name) => !allowed.has(name) && !(relativeToWeb(path) === 'src/controls/popup.css' && PLACED.includes(name)))
          .filter((name) => !(relativeToWeb(path) === 'src/shell/testWindow.css' && PAGE_SIZE.includes(name)))
          .map((name) => `${relativeToWeb(path)}: ${name}`),
      );
    expect(unknown).toEqual([]);
  });

  it('closes over every var() in a TS or TSX string literal', () => {
    const literal = /'(?:[^'\\\n]|\\.)*'|"(?:[^"\\\n]|\\.)*"|`(?:[^`\\]|\\.)*`/g;
    const unknown = filesUnder(srcRoot, ['.ts', '.tsx']).flatMap((path) =>
      [...read(path).matchAll(literal)]
        .flatMap((found) => references(found[0]))
        .filter((name) => !allowed.has(name))
        .map((name) => `${relativeToWeb(path)}: ${name}`),
    );
    expect(unknown).toEqual([]);
  });

  it('uses the series variables for the records series', () => {
    const rules = parseRules(read(`${srcRoot}/renderers/records/records.css`));
    for (let index = 0; index < 6; index += 1) {
      const rule = rules.find((found) => found.selector === `.records-series-${index}`);
      expect(rule?.declarations['--series']).toBe(`var(--series-${index})`);
    }
  });
});
