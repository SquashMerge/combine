import { DEFAULT_LOOK, fontLoadSpecs } from '../model/look';

export type FontLoadOutcome = 'loaded' | 'missing' | 'failed' | 'timeout' | 'unsupported';

export const FONT_LOAD_TIMEOUT_MS = 3000;

export const FONT_LOAD_SPECS: readonly string[] = fontLoadSpecs(DEFAULT_LOOK);

type Fonts = Pick<FontFaceSet, 'load' | 'check'>;

/** Resolves once the bundled faces are loaded or the timeout fires; never rejects. */
export async function waitForFonts(
  fonts: Fonts | undefined,
  timeoutMs: number = FONT_LOAD_TIMEOUT_MS,
  specs: readonly string[] = FONT_LOAD_SPECS,
): Promise<FontLoadOutcome> {
  if (fonts === undefined) return 'unsupported';
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<FontLoadOutcome>((resolve) => {
    timer = setTimeout(() => resolve('timeout'), timeoutMs);
  });
  const loads = (async (): Promise<FontLoadOutcome> => {
    // Every load settles before an outcome, so one face failing early can't start the render
    // while the terminal's face is still on its way.
    const settled = await Promise.allSettled(specs.map((spec) => fonts.load(spec)));
    if (settled.some((result) => result.status === 'rejected')) return 'failed';
    const present = settled.every((result) => result.status === 'fulfilled' && result.value.length > 0);
    return present && specs.every((spec) => fonts.check(spec)) ? 'loaded' : 'missing';
  })();
  try {
    return await Promise.race([loads, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** Calls `render` exactly once after the fonts settle, whatever the outcome. */
export async function renderAfterFonts(
  fonts: Fonts | undefined,
  render: () => void,
  timeoutMs?: number,
  specs?: readonly string[],
): Promise<FontLoadOutcome> {
  const outcome = await waitForFonts(fonts, timeoutMs, specs);
  render();
  return outcome;
}
