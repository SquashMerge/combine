import { useEffect, useState } from 'react';

/** How often a panel re-reads the clock: freshness is the client's, with no push to wake it. */
export const NOW_INTERVAL_MS = 30_000;

/** The current time in ms, read again every 30 s while the component is mounted and `needed`. */
export function useNow(now: () => number, needed = true): number {
  const [value, setValue] = useState(now);
  useEffect(() => {
    if (!needed) return;
    setValue(now());
    const timer = setInterval(() => setValue(now()), NOW_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [needed, now]);
  return value;
}
