/** Tells that the user is at this window (#458): of several apps, an agent tries its page in the one used last. */

/** The least time between two words of it. */
export const USED_EVERY_MS = 2_000;

/** Has `tell` called when the user clicks or types here, or comes to the window. Returns what ends that. */
export function tellUse(tell: () => Promise<void>, now: () => number = Date.now): () => void {
  let told = Number.NEGATIVE_INFINITY;
  const used = (): void => {
    if (now() - told < USED_EVERY_MS) return;
    told = now();
    tell().catch((cause: unknown) => console.error("the app's use wasn't told", cause));
  };
  const events = ['pointerdown', 'keydown', 'focus'] as const;
  for (const name of events) window.addEventListener(name, used, true);
  return () => { for (const name of events) window.removeEventListener(name, used, true); };
}
