import { afterEach, describe, expect, it, vi } from 'vitest';
import { createFontProbe } from '../../src/shell/fontProbe';

/** A canvas whose text width depends on the first family only for the names in `installed`. */
function stubContext(installed: ReadonlySet<string>) {
  const measured: string[] = [];
  const context = {
    font: '',
    measureText() {
      measured.push(this.font);
      const family = /'([^']+)'/.exec(this.font)?.[1];
      return { width: family !== undefined && installed.has(family) ? 400 : 300 };
    },
  };
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
    context as unknown as CanvasRenderingContext2D,
  );
  return measured;
}

afterEach(() => vi.restoreAllMocks());

describe('createFontProbe', () => {
  it('bundled names are available; equal metrics mean not installed', () => {
    const measured = stubContext(new Set(['Example Sans']));
    const probe = createFontProbe(document);
    expect(probe('JetBrains Mono')).toBe(true);
    expect(probe('inter')).toBe(true);
    expect(probe('Manrope')).toBe(true);
    expect(measured).toHaveLength(0);
    expect(probe('Example Sans')).toBe(true);
    expect(probe('Missing Font')).toBe(false);
  });

  it('caches each answer', () => {
    const measured = stubContext(new Set());
    const probe = createFontProbe(document);
    expect(probe('Missing Font')).toBe(false);
    const count = measured.length;
    expect(probe('missing font')).toBe(false);
    expect(measured).toHaveLength(count);
  });

  it('answers false for every non-bundled name when there is no canvas', () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    const probe = createFontProbe(document);
    expect(probe('Menlo')).toBe(false);
    expect(probe('JetBrains Mono')).toBe(true);
  });
});
