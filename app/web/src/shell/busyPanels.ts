/** A panel action's key while it is in flight: exact for any space ID and panel ID. */
export function busyKey(space: string, panel: string): string {
  return JSON.stringify([space, panel]);
}

/** The panels of `space` with an action in flight, from the keys `busyKey` made. */
export function busyPanelsOf(keys: Iterable<string>, space: string | null): Set<string> {
  const panels = new Set<string>();
  for (const key of keys) {
    const [keySpace, panel] = JSON.parse(key) as [string, string];
    if (keySpace === space) panels.add(panel);
  }
  return panels;
}
