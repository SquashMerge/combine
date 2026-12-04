import { describe, expect, it } from 'vitest';
import {
  contrastRatio,
  formatColour,
  mix,
  opaqueOver,
  parseColour,
  relativeLuminance,
  scale,
  withAlpha,
  withoutAlpha,
} from '../../src/model/colour';

const colour = (text: string) => {
  const parsed = parseColour(text);
  if (parsed === null) throw new Error(`not a colour: ${text}`);
  return parsed;
};

describe('parseColour and formatColour', () => {
  it('reads six and eight digit hex in any case', () => {
    expect(parseColour('#1A2b3C')).toEqual({ r: 26, g: 43, b: 60, a: 255 });
    expect(parseColour('#1a2b3c80')).toEqual({ r: 26, g: 43, b: 60, a: 128 });
  });

  it.each(['', 'blue', '#12345', '#1234567', '#gggggg', '1a2b3c', '#1a2b3c8'])('rejects %j', (text) => {
    expect(parseColour(text)).toBeNull();
  });

  it('formats lowercase, with alpha digits only when not opaque', () => {
    expect(formatColour(colour('#1A2B3C'))).toBe('#1a2b3c');
    expect(formatColour(colour('#1A2B3C80'))).toBe('#1a2b3c80');
    expect(formatColour({ r: 0, g: 5, b: 255, a: 255 })).toBe('#0005ff');
  });
});

describe('arithmetic', () => {
  it('mixes per channel and rounds', () => {
    expect(mix(colour('#000000'), colour('#ffffff'), 0.5)).toEqual(colour('#808080'));
    expect(mix(colour('#102030'), colour('#102030'), 0.9)).toEqual(colour('#102030'));
  });

  it('scales per channel, capped at 255', () => {
    expect(scale(colour('#808080'), 0.5)).toEqual(colour('#404040'));
    expect(scale(colour('#808080'), 4)).toEqual(colour('#ffffff'));
  });

  it('sets and drops alpha', () => {
    expect(withAlpha(colour('#102030'), 0x99)).toEqual(colour('#10203099'));
    expect(withoutAlpha(colour('#10203099'))).toEqual(colour('#102030'));
  });

  it('composites over an opaque background', () => {
    expect(opaqueOver(colour('#ffffff80'), colour('#000000'))).toEqual(colour('#808080'));
    expect(opaqueOver(colour('#123456'), colour('#ffffff'))).toEqual(colour('#123456'));
  });
});

describe('contrast', () => {
  it('gives luminance 0 for black and 1 for white', () => {
    expect(relativeLuminance(colour('#000000'))).toBe(0);
    expect(relativeLuminance(colour('#ffffff'))).toBeCloseTo(1, 10);
  });

  it('gives 21 for black on white, in either order, and 1 for equal colours', () => {
    expect(contrastRatio(colour('#000000'), colour('#ffffff'))).toBeCloseTo(21, 10);
    expect(contrastRatio(colour('#ffffff'), colour('#000000'))).toBeCloseTo(21, 10);
    expect(contrastRatio(colour('#445566'), colour('#445566'))).toBe(1);
  });
});
