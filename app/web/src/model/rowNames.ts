/** What a name of a space or a terminal may hold, as its host takes it: a new space's rules. */
const NAME_MAX_BYTES = 256;

export const isRowName = (name: string): boolean =>
  new TextEncoder().encode(name).length <= NAME_MAX_BYTES && !/\p{Cc}/u.test(name);

/** A listed name has at most 64 characters: a longer one is cut, and ends in this. */
const CUT_MARK = '…';
const isCut = (listed: string): boolean => listed.endsWith(CUT_MARK) && [...listed].length > 60;

/** Whether a list shows `name` as `listed`: made one plain line, and cut. */
export function isListedAs(name: string, listed: string): boolean {
  const plain = name.replace(/[\s\p{Cc}\p{Bidi_Control}]+/gu, ' ').trim();
  return plain === listed || (isCut(listed) && plain.startsWith(listed.slice(0, -CUT_MARK.length)));
}

/** Whether `text` is only what is left of a longer name: to send it would throw the rest away. */
export const isOnlyCut = (text: string, listed: string): boolean =>
  isCut(listed) && [listed, listed.slice(0, -CUT_MARK.length).trim()].includes(text.trim());

/** Why a terminal or a space can't have this name, or null. An empty name takes a terminal's own away.
 * `listed` is the name the field began with, when it came from the list. */
export function nameFault(text: string, of: 'space' | 'terminal', listed = ''): string | null {
  const name = text.trim();
  if (!isRowName(name)) return `A name has at most ${NAME_MAX_BYTES} bytes and no control characters.`;
  if (isCut(listed) && name.includes(CUT_MARK)) return 'The name is longer than is shown here. Write all of it, without the “…”.';
  if (of === 'terminal') return null;
  if (name === '') return 'A space needs a name.';
  // herdr names a terminal's place `<space> / <tab>`, which is read up to the first separator.
  if (`${name} / `.split(' / ')[0] !== name) return 'A space’s name can’t hold “ / ”: herdr puts it between a space and its tab.';
  return null;
}
