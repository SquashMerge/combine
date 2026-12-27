import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { HostsSnapshot } from '../../src/model/hosts';
import type { TermId } from '../../src/model/ids';
import { Presses } from '../../src/shell/currentPress';
import { usePinWhenListed } from '../../src/shell/usePinWhenListed';
import { HOST_A, host, snapshot, space } from '../support/snapshots';

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

const on = (instance: string) =>
  snapshot([host('mac', HOST_A, { kind: 'connected' }, [space(HOST_A, '/src/alpha')], { id: 'herdr-core', instance })]);

it.each(['is never listed', 'would be on another backend'])('ends the press of a started terminal that %s', (why) => {
  const presses = new Presses(() => {});
  const listed = vi.fn();
  const { result, rerender } = renderHook(
    ({ hosts }: { hosts: HostsSnapshot }) => usePinWhenListed(hosts, listed, ({ press }) => presses.refuse(press, null)),
    { initialProps: { hosts: on('core-a') } },
  );
  const at = { hostId: HOST_A, path: '/src/alpha' };
  const press = presses.begin({ space: at, panel: null, layoutTab: 'main', lands: 'applied' });
  act(() => result.current({ space: at, tile: 't1', terminal: 'sh2' as TermId, instance: 'core-a', press }));
  expect(presses.current).toBe(press);
  if (why === 'is never listed') act(() => vi.advanceTimersByTime(10_000));
  else rerender({ hosts: on('core-b') });
  expect(presses.current).toBeNull();
  expect(listed).not.toHaveBeenCalled();
});
