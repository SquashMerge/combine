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

  const props = { onOpen: () => undefined, onDismiss: () => undefined };
  const named = (ids: string[]) => ids.map((id) => notice({ key: id, terminalId: id as TermId, name: id }));
  const titles = () =>
    [...screen.getByRole('status').querySelectorAll('.agent-notice-title')].map((title) => title.textContent);
  const more = () => screen.queryByRole('button', { name: /more$/ })?.textContent ?? null;

  it('3 show all 3; past 3, the newest 2 and +N more for the rest', () => {
    const { rerender } = render(<Notices notices={named(['t1', 't2', 't3'])} {...props} />);
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2', 'Blocked: t3']);
    expect(more()).toBeNull();
    rerender(<Notices notices={named(['t1', 't2', 't3', 't4'])} {...props} />);
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2']);
    expect(more()).toBe('+2 more');
    rerender(<Notices notices={named(['t1', 't2', 't3', 't4', 't5'])} {...props} />);
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2']);
    expect(more()).toBe('+3 more');
    // As they clear, the waiting ones come back.
    rerender(<Notices notices={named(['t2', 't3', 't4', 't5'])} {...props} />);
    expect(titles()).toEqual(['Blocked: t2', 'Blocked: t3']);
    expect(more()).toBe('+2 more');
    rerender(<Notices notices={named(['t3', 't4', 't5'])} {...props} />);
    expect(titles()).toEqual(['Blocked: t3', 'Blocked: t4', 'Blocked: t5']);
    expect(more()).toBeNull();
  });

  it('+N more expands the stack to every notice and collapses it again', () => {
    render(<Notices notices={named(['t1', 't2', 't3', 't4'])} {...props} />);
    const button = screen.getByRole('button', { name: '+2 more' });
    expect(button.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(button);
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2', 'Blocked: t3', 'Blocked: t4']);
    const fewer = screen.getByRole('button', { name: 'Show fewer' });
    expect(fewer.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(fewer);
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2']);
  });

  it('the cards +N more reveals come after it, so forward Tab from it reaches them', () => {
    render(<Notices notices={named(['t1', 't2', 't3', 't4'])} {...props} />);
    const toggle = screen.getByRole('button', { name: '+2 more' });
    fireEvent.click(toggle);
    const buttons = [...screen.getByRole('status').querySelectorAll('button')].map(
      (button) => button.getAttribute('aria-label') ?? button.textContent,
    );
    expect(buttons).toEqual([
      'Blocked: t1mac alpha permission',
      'Dismiss Blocked: t1',
      'Blocked: t2mac alpha permission',
      'Dismiss Blocked: t2',
      'Show fewer',
      'Blocked: t3mac alpha permission',
      'Dismiss Blocked: t3',
      'Blocked: t4mac alpha permission',
      'Dismiss Blocked: t4',
    ]);
    // The toggle keeps its place and its focus.
    expect(screen.getByRole('button', { name: 'Show fewer' })).toBe(toggle);
  });

  it('a focused card keeps its focus when it crosses the fold as other notices go', () => {
    const five = named(['t1', 't2', 't3', 't4', 't5']);
    const { rerender } = render(<Notices notices={five} {...props} />);
    fireEvent.click(screen.getByRole('button', { name: '+3 more' }));
    const t3 = screen.getByRole('button', { name: 'Dismiss Blocked: t3' });
    t3.focus();
    // Expanded 5 -> 4: t3 moves from after the toggle to before it.
    rerender(<Notices notices={five.filter((n) => n.key !== 't1')} {...props} />);
    expect(document.activeElement).toBe(t3);
    // 4 -> 3: the toggle goes and every card shows.
    rerender(<Notices notices={five.filter((n) => n.key !== 't1' && n.key !== 't2')} {...props} />);
    expect(document.activeElement).toBe(t3);
  });

  it('an expanded stack folds again once it no longer overflows', () => {
    const five = named(['t1', 't2', 't3', 't4', 't5']);
    const { rerender } = render(<Notices notices={five} {...props} />);
    fireEvent.click(screen.getByRole('button', { name: '+3 more' }));
    rerender(<Notices notices={five.slice(0, 3)} {...props} />);
    rerender(<Notices notices={five} {...props} />);
    expect(screen.getByRole('button', { name: '+3 more' }).getAttribute('aria-expanded')).toBe('false');
    expect(titles()).toEqual(['Blocked: t1', 'Blocked: t2']);
  });
});
