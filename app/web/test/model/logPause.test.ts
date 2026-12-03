import { describe, expect, it, vi } from 'vitest';
import { LOG_RETENTION_LINES, LogPause } from '../../src/model/logPause';
import type { JsonObject } from '../../src/model/records';

type Fragment = DocumentFragment;

interface Log {
  payload: Fragment;
  rows: JsonObject[];
  update: () => void;
}

function records(n: number): JsonObject[] {
  return Array.from({ length: n }, (_, i) => ({ text: `r${i}` }));
}

function draw(pause: LogPause<Fragment>, lines: number, mark: { resultId: number; appended: number } | null): Log {
  const payload = document.createDocumentFragment();
  const log: Log = { payload, rows: [], update: vi.fn<() => void>() };
  pause.drawn(lines, { update: log.update }, (more) => {
    log.rows.push(...more);
  });
  pause.bind(payload);
  pause.stamp(payload, mark);
  return log;
}

function shownLog(pause: LogPause<Fragment>, lines: number, appended: number, resultId = 7): Log {
  const log = draw(pause, lines, { resultId, appended });
  pause.arrive(log.payload);
  return log;
}

describe('LogPause appends', () => {
  it('draws live appends onto the shown log of that result', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    const log = shownLog(pause, 10, 10);
    pause.append(7, records(3));
    expect(log.rows).toHaveLength(3);
    expect(pause.newLines).toBe(0);
  });

  it('asks for a re-pull when a live append names another result', () => {
    const onResync = vi.fn();
    const pause = new LogPause<Fragment>(onResync);
    const log = shownLog(pause, 10, 10);
    pause.append(8, records(2));
    expect(log.rows).toHaveLength(0);
    expect(onResync).toHaveBeenCalledTimes(1);
  });

  it('raises newLines for paused live appends', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    const log = shownLog(pause, 10, 10);
    pause.pause();
    pause.append(7, records(2));
    pause.append(7, records(3));
    expect(pause.newLines).toBe(5);
    expect(log.rows).toHaveLength(0);
  });

  it('counts at the cap, a gap re-pull of the same result, and resumes onto it', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    shownLog(pause, LOG_RETENTION_LINES, 9000);
    pause.pause();
    for (let i = 0; i < 30; i++) pause.append(7, records(1));
    expect(pause.newLines).toBe(30);

    const repull = draw(pause, LOG_RETENTION_LINES, { resultId: 7, appended: 9100 });
    const release = vi.fn(() => pause.arrive(repull.payload));
    expect(pause.hold(repull.payload, release)).toBe(true);
    expect(pause.newLines).toBe(100);
    pause.append(7, records(5));
    expect(pause.newLines).toBe(105);

    pause.resume();
    expect(release).toHaveBeenCalledTimes(1);
    expect(repull.rows).toHaveLength(5);
    expect(pause.newLines).toBe(0);
  });

  it('follows the line difference for a re-base held while paused, plus later appends', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    shownLog(pause, 100, 100, 7);
    pause.pause();
    const rebase = draw(pause, 130, { resultId: 8, appended: 130 });
    pause.hold(rebase.payload, () => pause.arrive(rebase.payload));
    expect(pause.newLines).toBe(30);
    pause.append(8, records(4));
    expect(pause.newLines).toBe(34);
  });

  it('keeps the newest records held but counts every one', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    const log = shownLog(pause, 10, 10);
    pause.pause();
    pause.append(7, records(LOG_RETENTION_LINES));
    pause.append(7, records(10));
    expect(pause.newLines).toBe(LOG_RETENTION_LINES + 10);
    pause.resume();
    expect(log.rows).toHaveLength(LOG_RETENTION_LINES);
    expect(log.rows[LOG_RETENTION_LINES - 1]).toEqual({ text: 'r9' });
  });

  it('replaces the held appends and resets the count for another result while paused', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    shownLog(pause, 10, 10);
    pause.pause();
    pause.append(7, records(4));
    pause.append(9, records(2));
    expect(pause.newLines).toBe(2);
  });

  it('resets held appends on hold, arrive and clear', () => {
    const pause = new LogPause<Fragment>(vi.fn());
    shownLog(pause, 10, 10);
    pause.pause();
    pause.append(7, records(4));
    const next = draw(pause, 10, { resultId: 7, appended: 10 });
    pause.hold(next.payload, () => undefined);
    expect(pause.newLines).toBe(0);
    pause.append(7, records(4));
    expect(pause.newLines).toBe(4);
    pause.arrive(next.payload);
    expect(pause.newLines).toBe(0);
    pause.pause();
    pause.append(7, records(4));
    pause.clear();
    expect(pause.newLines).toBe(0);
  });

  it('drops held appends and asks for a re-pull when the shown log no longer names their result', () => {
    const onResync = vi.fn();
    const pause = new LogPause<Fragment>(onResync);
    shownLog(pause, 10, 10, 7);
    pause.pause();
    pause.append(7, records(4));
    const other = draw(pause, 10, { resultId: 8, appended: 10 });
    pause.hold(other.payload, () => pause.arrive(other.payload));
    pause.append(7, records(2));
    pause.resume();
    expect(other.rows).toHaveLength(0);
    expect(onResync).toHaveBeenCalledTimes(1);
  });

  it('works without onResync', () => {
    const pause = new LogPause<Fragment>();
    shownLog(pause, 10, 10);
    expect(() => pause.append(9, records(1))).not.toThrow();
  });

  it('updates the shown view when the dropped count changes', () => {
    const pause = new LogPause<Fragment>();
    const log = shownLog(pause, 10, 10);
    pause.setLinesDropped(3);
    expect(pause.linesDropped).toBe(3);
    expect(log.update).toHaveBeenCalled();
  });
});
