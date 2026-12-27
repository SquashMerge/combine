/** Records of an Events panel as the daemon writes them, from their parts. */
interface Parts { at?: string; terminal?: string; instance?: string; name?: string; state?: string; quote?: string; between?: string; level?: string }

export const FOREIGN = ' — text from another program: ';

/** `words` are Combine's own, except what stands between « and ». `quote` is another program's at the end. */
export function eventRecord(source: string, words: string, { at = '2026-12-26T10:15:03.120Z', terminal, instance = 'core-a', name, state, quote, between = ' — ', level = 'info' }: Parts = {}) {
  let text = '';
  const theirs: [number, number][] = [];
  words.split(/[«»]/u).forEach((part, index) => {
    if (index % 2 === 1) theirs.push([text.length, text.length + part.length]);
    text += part;
  });
  if (quote !== undefined) {
    text += between;
    theirs.push([text.length, text.length + quote.length]);
    text += quote;
  }
  const combine = {
    ...(terminal === undefined ? {} : { terminal, instance }),
    ...(name === undefined ? {} : { name }),
    ...(state === undefined ? {} : { state }),
    ...(theirs.length === 0 ? {} : { theirs }),
  };
  return { at, level, source, text, ext: { combine } };
}
