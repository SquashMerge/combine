import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FocusRequest } from '../../src/panels/focusRequest';
import { giveBackFocus } from '../../src/renderers/view/viewEvents';

let host: HTMLElement;
let inside: HTMLInputElement;
let other: HTMLInputElement;
let windowFocused = true;

beforeEach(() => {
  windowFocused = true;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => windowFocused);
  host = document.createElement('div');
  inside = document.createElement('input');
  host.appendChild(inside);
  other = document.createElement('input');
  document.body.append(host, other);
});

afterEach(() => {
  vi.restoreAllMocks();
  (document.activeElement as HTMLElement | null)?.blur();
  host.remove();
  other.remove();
});

describe('FocusRequest (#295)', () => {
  it('with the focus on the page body, the first claim takes it and ends the request', () => {
    const onEnd = vi.fn();
    const request = new FocusRequest(onEnd);
    expect(request.pending).toBe(true);
    expect(request.claim(host)).toBe(true);
    expect(request.pending).toBe(false);
    expect(onEnd).toHaveBeenCalledTimes(1);
    expect(request.claim(host)).toBe(false);
    expect(onEnd).toHaveBeenCalledTimes(1);
  });

  it('lapses at the next pointer press anywhere', () => {
    const onEnd = vi.fn();
    const request = new FocusRequest(onEnd);
    other.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    expect(request.pending).toBe(false);
    expect(onEnd).toHaveBeenCalledTimes(1);
    expect(request.claim(host)).toBe(false);
  });

  it('lapses when the focus moves to another element, a dialog or a field', () => {
    const request = new FocusRequest();
    other.focus();
    expect(request.pending).toBe(false);
    expect(request.claim(host)).toBe(false);
  });

  it('lapses when the window loses the focus, even if it gets it back before the claim', () => {
    other.focus();
    const onEnd = vi.fn();
    const request = new FocusRequest(onEnd);
    window.dispatchEvent(new FocusEvent('blur'));
    expect(request.pending).toBe(false);
    window.dispatchEvent(new FocusEvent('focus'));
    expect(request.claim(host)).toBe(false);
    expect(onEnd).toHaveBeenCalledTimes(1);
  });

  it('keeps through the focus coming back to the element it was made on, and takes it from there', () => {
    other.focus();
    const request = new FocusRequest();
    other.blur();
    other.focus();
    expect(request.pending).toBe(true);
    expect(request.claim(host)).toBe(true);
  });

  it('stays while a refreshed list gives its focus back, and takes it from there', () => {
    const row = document.createElement('input');
    document.body.append(row);
    row.focus();
    const request = new FocusRequest();
    // The refresh replaces the row, and the new one gets the focus.
    row.remove();
    giveBackFocus(other);
    expect(request.pending).toBe(true);
    expect(request.claim(host)).toBe(true);
  });

  it('lapses when the user moves the focus on after it was given back', () => {
    const request = new FocusRequest();
    giveBackFocus(other);
    inside.focus();
    expect(request.pending).toBe(false);
  });

  it('may take the focus from inside the panel it is for', () => {
    const request = new FocusRequest();
    vi.spyOn(document, 'activeElement', 'get').mockReturnValue(inside);
    expect(request.claim(host)).toBe(true);
  });

  it('never takes the focus from an element it was not made on', () => {
    const request = new FocusRequest();
    vi.spyOn(document, 'activeElement', 'get').mockReturnValue(other);
    expect(request.claim(host)).toBe(false);
  });

  it('never takes the focus while the window lacks it, and the request ends', () => {
    const request = new FocusRequest();
    windowFocused = false;
    expect(request.claim(host)).toBe(false);
    expect(request.pending).toBe(false);
    windowFocused = true;
    expect(request.claim(host)).toBe(false);
  });

  it('never takes the focus once what it was made for no longer stands, and the request ends', () => {
    let stands = true;
    const onEnd = vi.fn();
    const request = new FocusRequest(onEnd, () => stands);
    stands = false;
    expect(request.claim(host)).toBe(false);
    expect(request.pending).toBe(false);
    expect(onEnd).toHaveBeenCalledTimes(1);
  });

  it('cancel ends it once and stops listening', () => {
    const onEnd = vi.fn();
    const request = new FocusRequest(onEnd);
    request.cancel();
    request.cancel();
    other.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    other.focus();
    expect(onEnd).toHaveBeenCalledTimes(1);
    expect(request.claim(host)).toBe(false);
  });
});

describe('FocusRequest: taking input (#289)', () => {
  it('takes input unless made not to', () => {
    const request = new FocusRequest();
    const step = new FocusRequest(undefined, undefined, undefined, false);
    expect([request.takesInput, step.takesInput]).toEqual([true, false]);
    request.cancel();
    step.cancel();
  });
});
