const SECOND_MS = 1_000;
const MINUTE_MS = 60_000;

interface Subscription {
  relativeUntilMs: number;
  notify: (nowMs: number) => void;
  due: number;
}

const subscriptions = new Set<Subscription>();
let timer: ReturnType<typeof setTimeout> | null = null;
let scheduled = Infinity;

function nextDue(nowMs: number, relativeUntilMs: number): number {
  const cadence = nowMs < relativeUntilMs ? SECOND_MS : MINUTE_MS;
  return (Math.floor(nowMs / cadence) + 1) * cadence;
}

function schedule(nowMs: number): void {
  let earliest = Infinity;
  for (const { due } of subscriptions) earliest = Math.min(earliest, due);
  if (earliest === scheduled) return;
  if (timer !== null) clearTimeout(timer);
  scheduled = earliest;
  timer = earliest === Infinity ? null : setTimeout(wake, Math.max(0, earliest - nowMs));
}

function wake(): void {
  const nowMs = Date.now();
  timer = null;
  scheduled = Infinity;
  for (const subscriber of subscriptions) {
    if (subscriber.due > nowMs) continue;
    subscriber.due = nextDue(nowMs, subscriber.relativeUntilMs);
    subscriber.notify(nowMs);
  }
  schedule(nowMs);
}

/** A View joins only once revealed, with a fresh sample rather than its preparation snapshot. */
export function subscribeViewClock(relativeUntilMs: number, notify: (nowMs: number) => void): () => void {
  const nowMs = Date.now();
  const subscriber = { relativeUntilMs, notify, due: nextDue(nowMs, relativeUntilMs) };
  subscriptions.add(subscriber);
  schedule(nowMs);
  notify(nowMs);
  return () => {
    subscriptions.delete(subscriber);
    if (subscriber.due === scheduled) schedule(Date.now());
  };
}
