import { fireEvent, render } from '@testing-library/react';
import { useLayoutEffect } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { useGlobalShortcut } from '../../src/shell/useGlobalShortcut';
import { LINUX_PLATFORM, setPlatform } from '../support/platform';

function Probe({ onTrigger }: { onTrigger: () => void }) {
  useGlobalShortcut('k', onTrigger);
  return null;
}

describe('useGlobalShortcut', () => {
  it('registers before the first paint', () => {
    const onTrigger = vi.fn();
    let fired = false;
    // A sibling's layout effect runs in the same commit, before any paint or passive effect.
    function Late() {
      useLayoutEffect(() => {
        fired = !fireEvent.keyDown(window, { key: 'k', metaKey: true });
      }, []);
      return null;
    }
    function Early() {
      useGlobalShortcut('k', onTrigger);
      return null;
    }
    render(
      <>
        <Early />
        <Late />
      </>,
    );
    expect(fired).toBe(true);
    expect(onTrigger).toHaveBeenCalledOnce();
  });

  it('opens on Cmd+K and prevents the default', () => {
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    expect(fireEvent.keyDown(window, { key: 'K', code: 'KeyK', metaKey: true })).toBe(false);
    expect(onTrigger).toHaveBeenCalledOnce();
  });

  it('ignores Cmd+K with Ctrl, Alt or Shift', () => {
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    for (const extra of [{ ctrlKey: true }, { altKey: true }, { shiftKey: true }]) {
      fireEvent.keyDown(window, { key: 'k', code: 'KeyK', metaKey: true, ...extra });
    }
    fireEvent.keyDown(window, { key: 'k', code: 'KeyK' });
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it('ignores Ctrl+K on macOS', () => {
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    expect(fireEvent.keyDown(window, { key: 'k', code: 'KeyK', ctrlKey: true })).toBe(true);
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it('matches by code in a non-Latin layout', () => {
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    fireEvent.keyDown(window, { key: 'л', code: 'KeyK', metaKey: true });
    expect(onTrigger).toHaveBeenCalledOnce();
  });

  it('does not open on Cmd+J', () => {
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    fireEvent.keyDown(window, { key: 'j', code: 'KeyJ', metaKey: true });
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it('leaves the key alone when the trigger declines it', () => {
    render(<Probe onTrigger={() => false} />);
    expect(fireEvent.keyDown(window, { key: 'k', metaKey: true })).toBe(true);
  });

  it('unbinds on unmount', () => {
    const onTrigger = vi.fn();
    const { unmount } = render(<Probe onTrigger={onTrigger} />);
    unmount();
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(onTrigger).not.toHaveBeenCalled();
  });
});

describe('useGlobalShortcut on Linux', () => {
  it('opens on Ctrl+K and prevents the default', () => {
    setPlatform(LINUX_PLATFORM);
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    expect(fireEvent.keyDown(window, { key: 'k', code: 'KeyK', ctrlKey: true })).toBe(false);
    expect(onTrigger).toHaveBeenCalledOnce();
  });

  it('ignores Super+K, and Ctrl+K with Super, Alt or Shift', () => {
    setPlatform(LINUX_PLATFORM);
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    expect(fireEvent.keyDown(window, { key: 'k', code: 'KeyK', metaKey: true })).toBe(true);
    for (const extra of [{ metaKey: true }, { altKey: true }, { shiftKey: true }]) {
      fireEvent.keyDown(window, { key: 'k', code: 'KeyK', ctrlKey: true, ...extra });
    }
    fireEvent.keyDown(window, { key: 'k', code: 'KeyK' });
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it('matches by code in a non-Latin layout', () => {
    setPlatform(LINUX_PLATFORM);
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    fireEvent.keyDown(window, { key: 'л', code: 'KeyK', ctrlKey: true });
    expect(onTrigger).toHaveBeenCalledOnce();
  });

  it('does not open on Ctrl+J', () => {
    setPlatform(LINUX_PLATFORM);
    const onTrigger = vi.fn();
    render(<Probe onTrigger={onTrigger} />);
    fireEvent.keyDown(window, { key: 'j', code: 'KeyJ', ctrlKey: true });
    expect(onTrigger).not.toHaveBeenCalled();
  });

  it('opens Settings on Ctrl+,', () => {
    setPlatform(LINUX_PLATFORM);
    const onTrigger = vi.fn();
    function Comma() {
      useGlobalShortcut(',', onTrigger);
      return null;
    }
    render(<Comma />);
    expect(fireEvent.keyDown(window, { key: ',', code: 'Comma', ctrlKey: true })).toBe(false);
    expect(onTrigger).toHaveBeenCalledOnce();
  });
});

describe('useGlobalShortcut with Shift and a physical key (#289)', () => {
  function Bracket({ onTrigger }: { onTrigger: () => void }) {
    useGlobalShortcut('BracketLeft', onTrigger, { shift: true, code: true });
    return null;
  }

  it('matches by position with Shift, once per press', () => {
    const onTrigger = vi.fn();
    render(<Bracket onTrigger={onTrigger} />);
    const press = (init: object) =>
      fireEvent.keyDown(window, { key: '{', code: 'BracketLeft', metaKey: true, shiftKey: true, ...init });
    expect(press({ shiftKey: false })).toBe(true);
    expect(press({ code: 'BracketRight' })).toBe(true);
    expect(press({ altKey: true })).toBe(true);
    expect(press({})).toBe(false);
    expect(press({ repeat: true })).toBe(false);
    expect(onTrigger).toHaveBeenCalledOnce();
  });
});
