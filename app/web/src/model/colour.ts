/** An 8-bit sRGB colour. `a` is 0 to 255, and 255 is opaque. */
export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

const COLOUR = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i;

/** Reads a six or eight digit hex colour, any case; anything else is null. */
export function parseColour(text: string): Rgba | null {
  const found = COLOUR.exec(text);
  if (found === null) return null;
  const rgb = Number.parseInt(found[1] ?? '', 16);
  const a = found[2] === undefined ? 255 : Number.parseInt(found[2], 16);
  return { r: (rgb >> 16) & 255, g: (rgb >> 8) & 255, b: rgb & 255, a };
}

const byte = (value: number): string => value.toString(16).padStart(2, '0');

/** Lowercase hex: six digits when opaque, eight otherwise. */
export function formatColour(colour: Rgba): string {
  const rgb = `#${byte(colour.r)}${byte(colour.g)}${byte(colour.b)}`;
  return colour.a === 255 ? rgb : `${rgb}${byte(colour.a)}`;
}

/** Per channel `round(a + (b - a) * t)`; the result is opaque. */
export function mix(a: Rgba, b: Rgba, t: number): Rgba {
  const channel = (from: number, to: number): number => Math.round(from + (to - from) * t);
  return { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: 255 };
}

/** Per channel `round(c * factor)`, kept alpha. */
export function scale(colour: Rgba, factor: number): Rgba {
  const channel = (value: number): number => Math.min(255, Math.round(value * factor));
  return { r: channel(colour.r), g: channel(colour.g), b: channel(colour.b), a: colour.a };
}

export function withAlpha(colour: Rgba, a: number): Rgba {
  return { ...colour, a };
}

export function withoutAlpha(colour: Rgba): Rgba {
  return { ...colour, a: 255 };
}

/** The opaque colour `colour` shows over the opaque `background`. */
export function opaqueOver(colour: Rgba, background: Rgba): Rgba {
  const alpha = colour.a / 255;
  const channel = (top: number, below: number): number => Math.round(alpha * top + (1 - alpha) * below);
  return {
    r: channel(colour.r, background.r),
    g: channel(colour.g, background.g),
    b: channel(colour.b, background.b),
    a: 255,
  };
}

/** WCAG relative luminance of the colour's RGB; alpha is ignored. */
export function relativeLuminance(colour: Rgba): number {
  const [r, g, b] = [colour.r, colour.g, colour.b].map((channel) => {
    const value = channel / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG contrast ratio of two colours, 1 to 21. */
export function contrastRatio(a: Rgba, b: Rgba): number {
  const [x, y] = [relativeLuminance(a), relativeLuminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
