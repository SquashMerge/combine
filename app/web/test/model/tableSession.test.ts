import { describe, expect, it, vi } from 'vitest';
import type { Column } from '../../src/model/records';
import { TABLE_VIEW_SAVE_MS, TableSession } from '../../src/model/tableSession';
import type { TableDraw, TableHandle } from '../../src/model/tableSession';
import { emptyTableView, withName, withWidth } from '../../src/model/tableView';

const columns: Column[] = [
  { id: 'a', label: 'A', kind: 'text' },
  { id: 'b', label: 'B', kind: 'text' },
];

const draw: TableDraw = { columns, rows: [], keys: [], nowMs: 0 };

interface Fake extends TableHandle {
  update: ReturnType<typeof vi.fn<(draw: TableDraw) => void>>;
  setView: ReturnType<typeof vi.fn<TableHandle['setView']>>;
  dispose: ReturnType<typeof vi.fn<() => void>>;
  settle: ReturnType<typeof vi.fn<() => void>>;
  reseed: ReturnType<typeof vi.fn<() => void>>;
}

function handle(attached = true): Fake {
  return { attached, update: vi.fn(), setView: vi.fn(), dispose: vi.fn(), settle: vi.fn(), reseed: vi.fn() };
}

function present(session: TableSession<DocumentFragment>, h: TableHandle, bind = true): [DocumentFragment, boolean] {
  const payload = document.createDocumentFragment();
  session.drawn(h, draw);
  if (bind) session.bind(payload);
  return [payload, session.present(payload)];
}

describe('TableSession', () => {
  it('seed_reapplies_a_changed_stored_value_until_the_session_changes_and_never_after', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    present(session, live);
    session.seed({ version: 1, widths: { a: 100 } });
    expect(session.view.widths.a).toBe(100);
    expect(live.setView).toHaveBeenCalledTimes(1);
    session.seed({ version: 1, widths: { a: 100 } });
    expect(live.setView).toHaveBeenCalledTimes(1);
    session.seed({ version: 1, widths: { a: 200 } });
    expect(session.view.widths.a).toBe(200);
    expect(live.setView).toHaveBeenCalledTimes(2);
    session.change(withWidth(session.view, 'a', 300), columns);
    session.seed({ version: 1, widths: { a: 400 } });
    expect(session.view.widths.a).toBe(300);
    expect(live.setView).toHaveBeenCalledTimes(2);
  });

  it('a_change_saves_the_serialized_entry', () => {
    const onChange = vi.fn();
    const session = new TableSession<DocumentFragment>(onChange);
    session.change(withWidth(emptyTableView(), 'b', 90), columns);
    expect(onChange).toHaveBeenLastCalledWith({ version: 1, widths: { b: 90 } });
    session.change(emptyTableView(), columns);
    expect(onChange).toHaveBeenLastCalledWith(null);
    expect(TABLE_VIEW_SAVE_MS).toBe(500);
  });

  it('stored_names_are_seeded_and_saved_with_the_next_change', () => {
    const onChange = vi.fn();
    const session = new TableSession<DocumentFragment>(onChange);
    session.seed({ version: 1, names: { a: 'Alpha', gone: 'Gone' } });
    expect(session.view.names.a).toBe('Alpha');
    session.change(withWidth(session.view, 'b', 90), columns);
    expect(onChange).toHaveBeenLastCalledWith({ version: 1, widths: { b: 90 }, names: { a: 'Alpha' } });
    session.change(withName(session.view, columns[1] as Column, 'Beta'), columns);
    expect(onChange).toHaveBeenLastCalledWith({ version: 1, widths: { b: 90 }, names: { a: 'Alpha', b: 'Beta' } });
    // An entry stored before names existed seeds a view without them.
    const old = new TableSession<DocumentFragment>(vi.fn());
    old.seed({ version: 1, widths: { a: 100 } });
    expect(old.view.widths.a).toBe(100);
    expect({ ...old.view.names }).toEqual({});
  });

  it('present_updates_an_attached_live_table_in_place_and_disposes_the_staged_one', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    present(session, live);
    const staged = handle();
    const [, replaced] = present(session, staged);
    expect(replaced).toBe(true);
    expect(live.update).toHaveBeenCalledWith(draw);
    expect(staged.dispose).toHaveBeenCalledTimes(1);
    expect(live.dispose).not.toHaveBeenCalled();
  });

  it('presenting_the_same_payload_twice_leaves_the_live_table_alone', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    const [payload] = present(session, live);
    expect(session.present(payload)).toBe(false);
    expect(live.update).not.toHaveBeenCalled();
    expect(live.dispose).not.toHaveBeenCalled();
  });

  it('present_replaces_when_nothing_live_is_attached', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const first = handle(false);
    expect(present(session, first)[1]).toBe(false);
    const second = handle();
    expect(present(session, second)[1]).toBe(false);
    expect(first.update).not.toHaveBeenCalled();
    expect(first.dispose).toHaveBeenCalledTimes(1);
    expect(second.dispose).not.toHaveBeenCalled();
    const third = handle();
    expect(present(session, third)[1]).toBe(true);
    expect(second.update).toHaveBeenCalledTimes(1);
  });

  it('present_of_an_unbound_payload_drops_the_live_table', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    present(session, live);
    expect(present(session, handle(), false)[1]).toBe(false);
    expect(live.dispose).toHaveBeenCalledTimes(1);
    const next = handle();
    expect(present(session, next)[1]).toBe(false);
    expect(live.update).not.toHaveBeenCalled();
  });

  it('an_update_that_throws_falls_back_to_replacing', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    live.update.mockImplementation(() => {
      throw new Error('boom');
    });
    present(session, live);
    const staged = handle();
    expect(present(session, staged)[1]).toBe(false);
    expect(live.dispose).toHaveBeenCalledTimes(1);
    expect(staged.dispose).not.toHaveBeenCalled();
    const next = handle();
    expect(present(session, next)[1]).toBe(true);
    expect(staged.update).toHaveBeenCalledTimes(1);
  });

  it('clear_disposes_the_live_table', () => {
    const session = new TableSession<DocumentFragment>(vi.fn());
    const live = handle();
    present(session, live);
    session.clear();
    expect(live.dispose).toHaveBeenCalledTimes(1);
    session.clear();
    expect(live.dispose).toHaveBeenCalledTimes(1);
    expect(present(session, handle())[1]).toBe(false);
  });
});
