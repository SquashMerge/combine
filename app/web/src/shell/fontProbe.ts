import { BUNDLED_FONT } from '../model/tokens';

const SAMPLE = 'mmmmmmmmmmlli1WwQ@';
const SIZE_PX = 72;
const GENERICS = ['monospace', 'serif', 'sans-serif'] as const;

/**
 * Tells whether a font family is installed, by measuring a sample in it against the bare generic
 * families: a family that is missing falls back to the generic and measures the same.
 * `document.fonts.check` can't be used, since it reports true for unknown system families.
 * Bundled names are always available; with no canvas, no other name is. Answers are cached.
 */
export function createFontProbe(doc: Document): (name: string) => boolean {
  const cache = new Map<string, boolean>();
  const bundled = new Set(Object.values(BUNDLED_FONT).map((name) => name.toLowerCase()));
  let context: CanvasRenderingContext2D | null | undefined;

  function measure(font: string): number {
    const target = context as CanvasRenderingContext2D;
    target.font = font;
    return target.measureText(SAMPLE).width;
  }

  function installed(name: string): boolean {
    if (context === undefined) context = doc.createElement('canvas').getContext('2d');
    if (context === null) return false;
    return GENERICS.some(
      (generic) => measure(`${SIZE_PX}px '${name}', ${generic}`) !== measure(`${SIZE_PX}px ${generic}`),
    );
  }

  return (name) => {
    const key = name.toLowerCase();
    if (bundled.has(key)) return true;
    const known = cache.get(key);
    if (known !== undefined) return known;
    const result = installed(name);
    cache.set(key, result);
    return result;
  };
}
