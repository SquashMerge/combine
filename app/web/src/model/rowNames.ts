/** What a name of a space or a terminal may hold, as its host takes it: a new space's rules. */
const NAME_MAX_BYTES = 256;

export const isRowName = (name: string): boolean =>
  new TextEncoder().encode(name).length <= NAME_MAX_BYTES && !/\p{Cc}/u.test(name);

/** Why a terminal or a space can't have this name, or null. An empty name takes a terminal's own away. */
export function nameFault(text: string, of: 'space' | 'terminal'): string | null {
  const name = text.trim();
  if (!isRowName(name)) return `A name has at most ${NAME_MAX_BYTES} bytes and no control characters.`;
  if (of === 'terminal') return null;
  if (name === '') return 'A space needs a name.';
  // herdr names a terminal's place `<space> / <tab>`, which is read up to the first separator.
  if (`${name} / `.split(' / ')[0] !== name) return 'A space’s name can’t hold “ / ”: herdr puts it between a space and its tab.';
  return null;
}
