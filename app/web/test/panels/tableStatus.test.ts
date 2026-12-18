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
