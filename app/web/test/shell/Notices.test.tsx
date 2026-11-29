import { fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { AgentNotice } from '../../src/model/agent';
import type { DecimalU64, TermId } from '../../src/model/ids';
import { Notices } from '../../src/shell/Notices';
import { HOST_A } from '../support/snapshots';

function notice(over: Partial<AgentNotice> = {}): AgentNotice {
  return {
    key: `${HOST_A} t1`,
    hostId: HOST_A,
    connection: '1' as DecimalU64,
    hostName: 'mac',
    space: { hostId: HOST_A, path: '/src/alpha' },
    terminalId: 't1' as TermId,
    name: 'claude',
    state: 'blocked',
    kind: 'permission',
    ...over,
  };
}

describe('Notices', () => {
  it('renders title and detail', () => {
    render(
      <Notices
        notices={[notice(), notice({ key: 'k2', name: 'build', state: 'error', kind: null })]}
        onOpen={() => undefined}
        onDismiss={() => undefined}
      />,
    );
    const region = screen.getByRole('status', { name: 'Notices' });
    const items = [...region.querySelectorAll('.agent-notice')];
    expect(items.map((item) => item.getAttribute('data-state'))).toEqual(['blocked', 'error']);
    expect(items.map((item) => item.querySelector('.agent-notice-title')?.textContent)).toEqual([
      'Blocked: claude',
      'Error: build',
    ]);
    expect(items.map((item) => item.querySelector('.agent-notice-detail')?.textContent)).toEqual([
      'mac alpha permission',
      'mac alpha',
    ]);
    expect(items.map((item) => item.querySelector('.state-glyph')?.getAttribute('data-glyph'))).toEqual([
      'bang',
      'cross',
    ]);
  });

  it('open and dismiss call back', () => {
    const onOpen = vi.fn();
    const onDismiss = vi.fn();
    const first = notice();
    render(<Notices notices={[first]} onOpen={onOpen} onDismiss={onDismiss} />);
    fireEvent.click(screen.getByText('Blocked: claude'));
    expect(onOpen).toHaveBeenCalledWith(first);
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss Blocked: claude' }));
    expect(onDismiss).toHaveBeenCalledWith(first.key);
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it('a notice shows no status text', () => {
    render(<Notices notices={[notice()]} onOpen={() => undefined} onDismiss={() => undefined} />);
    expect(screen.getByRole('status').textContent).toBe('Blocked: claudemac alpha permission×');
    expect(within(screen.getByRole('status')).queryByText(/Allow Bash/)).toBeNull();
  });

  it('nothing shows when empty', () => {
    render(<Notices notices={[]} onOpen={() => undefined} onDismiss={() => undefined} />);
    expect(screen.getByRole('status', { name: 'Notices' }).childElementCount).toBe(0);
  });
});
