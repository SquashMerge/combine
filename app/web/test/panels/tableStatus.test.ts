import { afterEach, describe, expect, it } from 'vitest';
import { TableStatusHost, type ToolbarStatus } from '../../src/panels/tableStatus';

const CURRENT: ToolbarStatus = { glyph: 'check', word: 'Current', detail: '· updated just now', pending: false, loaded: null };

afterEach(() => document.body.replaceChildren());

describe('TableStatusHost', () => {
  it('holds_only_the_shown_slots_and_the_one_attached_last', () => {
    const host = new TableStatusHost(() => undefined);
    const shown = document.createElement('span');
    document.body.append(shown);
    host.attach(shown);
    // A table that was drawn but never shown, then the newer table being shown.
    const lost = document.createElement('span');
    host.attach(lost);
    const drawing = document.createElement('span');
    host.attach(drawing);
    host.show(CURRENT);
    expect(host.size).toBe(2);
    expect(lost.childNodes).toHaveLength(0);
    expect(drawing.querySelector('.data-panel-word')?.textContent).toBe('Current');

    document.body.append(drawing);
    shown.remove();
    host.show(CURRENT);
    expect(host.size).toBe(1);
    expect(host.shown).toBe(true);
    expect(shown.childNodes).toHaveLength(0);
  });
});

describe('the toolbar note', () => {
  it('says retrying in place of loading newer while a Retry is in flight (#425), in the same live region', () => {
    const host = new TableStatusHost(() => undefined);
    const slot = document.createElement('span');
    document.body.append(slot);
    host.attach(slot);
    const failed: ToolbarStatus = { glyph: 'cross', word: 'Last run failed', detail: '· updated 5 min ago', pending: false, loaded: null };
    host.show(failed);
    const note = slot.querySelector('.data-panel-pending')!;
    expect(note.getAttribute('role')).toBe('status');
    expect(note.textContent).toBe('');
    host.show({ ...failed, retrying: true });
    expect(slot.querySelector('.data-panel-pending')).toBe(note);
    expect(note.textContent).toBe('· retrying…');
    host.show({ ...failed, pending: true, retrying: true });
    expect(note.textContent).toBe('· retrying…');
    host.show({ ...failed, pending: true });
    expect(note.textContent).toBe('· loading newer…');
    host.show(failed);
    expect(note.textContent).toBe('');
  });
});
