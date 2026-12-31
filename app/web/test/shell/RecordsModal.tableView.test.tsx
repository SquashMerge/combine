import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import type { PanelContent, PanelResultContent, PanelSummary } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
// Loaded up front: under fake timers a test can't wait for the renderer's first import.
import '../../src/renderers/records/render';
import { RecordsModal } from '../../src/shell/RecordsModal';
import { KIND_HASH, issue, pageContent, pagedSummary } from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { geometry, ROW } from '../support/viewGeometry';

const HOST = 'host-1' as HostId;

const summary: PanelSummary = {
  id: 'rec',
  title: 'Findings',
  renderer: 'records',
  revision: '3' as DecimalU64,
  state: 'validated',
  error: null,
  createdBy: { type: 'agent', slot: null },
  lifetime: 'scratch',
  plugin: null,
};

const content: PanelContent = {
  space: '/work',
  id: 'rec',
  revision: '3' as DecimalU64,
  renderer: 'records',
  source: '',
  state: 'validated',
  error: null,
  descriptor: parseDescriptor({
    record_type: 'combine/row@1',
    columns: [
      { id: 'name', label: 'Name', type: 'text' },
      { id: 'status', label: 'Status', type: 'text' },
    ],
  }),
  result: parseResult({
    type: 'combine/row@1',
    records: [
      { key: 'a', cells: { name: 'alpha', status: 'Open' } },
      { key: 'b', cells: { name: 'beta', status: 'Done' } },
    ],
  }),
};

function mount(storedTable: unknown, onTableView: (value: JsonObject | null) => void) {
  const port = new MemoryPanelPort();
  port.autoAnswer(() => content);
  render(
    <RecordsModal
      hostId={HOST}
      space="/work"
      panel={summary}
      waiting={0}
      session={1}
      connected
      port={port}
      busy={false}
      pinBlocked={null}
      storedTable={storedTable}
      onTableView={onTableView}
      onClose={vi.fn()}
      onPin={vi.fn()}
    />,
  );
}

const names = () =>
  [...document.querySelectorAll('.records-table [role="row"][data-position]')].map(
    (row) => row.querySelector('[role="gridcell"]')?.textContent,
  );

describe('RecordsModal table view state', () => {
  it('the_modal_table_applies_and_saves_its_view_state', async () => {
    const saved: Array<JsonObject | null> = [];
    mount({ version: 1, filters: { status: { values: ['Done'] } } }, (value) => saved.push(value));
    await waitFor(() => expect(names()).toEqual(['beta']));
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByRole('button', { name: 'Filter Status (filtered)' })).toBeTruthy();
    fireEvent.keyDown(dialog.querySelector('.records-resize') as HTMLElement, { key: 'ArrowRight' });
    expect(saved).toHaveLength(0);
    await waitFor(() => expect(saved).toHaveLength(1), { timeout: 3000 });
    expect(saved[0]).toMatchObject({ version: 1, filters: { status: { values: ['Done'] } } });
    expect(saved[0]).toHaveProperty('widths');
  });
});

const record = { type: 'object', properties: { id: { type: 'integer' }, title: { type: 'string' } } };
const paging = { mode: 'append', key: '/id' };
const KINDS: Record<string, JsonObject> = {
  view: {
    record, paging,
    view: { node: 'table', columns: [{ label: 'Title', sort: '/title', filter: true, cell: { node: 'text', value: '/title' } }] },
  },
  list: { record, paging, view: { node: 'list', item: { node: 'text', value: '/title' } } },
};
/** `native` is a static scratch panel, drawn by the records table. */
type Drawing = 'view' | 'native' | 'list';

const title = (n: number) => `Item ${String(n).padStart(3, '0')}`;

/** Answers every pull at once. */
class Daemon extends MemoryPanelPort {
  rows = Array.from({ length: 40 }, (_, i) => i + 1);
  /** The static panel's revision. */
  revision = summary.revision;

  constructor(private readonly drawing: Drawing) {
    super();
    this.autoAnswer(() => ({
      ...content,
      revision: this.revision,
      result: parseResult({
        type: 'combine/row@1', records: this.rows.map((n) => ({ key: `k${n}`, cells: { name: title(n) } })),
      }),
    }));
  }

  override fetchResult(_host: HostId, _space: string, _panel: string, resultId: DecimalU64): Promise<PanelResultContent> {
    return Promise.resolve({
      ...pageContent(resultId, this.rows.map((n) => issue(n, title(n))), null), space: '/work', panel: 'rec',
    });
  }

  override fetchKind(): Promise<JsonObject> {
    return Promise.resolve(KINDS[this.drawing]!);
  }
}

const tick = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const flush = async () => {
  for (let i = 0; i < 4; i += 1) await tick();
};

/** The test is over and its app is being taken down. */
let ended = false;

/** A tile and the records modal over one panel, sharing its stored state as the app does. */
async function both(drawing: Drawing) {
  const port = new Daemon(drawing);
  const onClose = vi.fn();
  let table: unknown = null;
  let view: unknown = null;
  const shown = { tile: true, modal: false, hidden: false, resultId: '10' };
  const panel = (): PanelSummary => drawing === 'native' ? { ...summary, revision: port.revision }
    : { ...pagedSummary(shown.resultId), id: 'rec', title: 'Findings' };
  const stored = () => ({
    storedTable: table,
    onTableView: (value: JsonObject | null) => { table = value; rerender(); },
    storedView: view,
    onPanelView: (value: JsonObject | null) => { view = value; rerender(); },
  });
  const tree = () => (
    <>
      <div data-where="tile" data-hidden={shown.hidden ? '' : undefined}>
        {shown.tile && (
          <DataPanel hostId={HOST} space="/work" panelId="rec" focused={false}
            entry={{ kind: 'listed', summary: panel() }} session={1} connected port={port} {...stored()} />
        )}
      </div>
      <div data-where="modal">
        {shown.modal && (
          <RecordsModal hostId={HOST} space="/work" panel={panel()} waiting={0} session={1} connected port={port}
            busy={false} pinBlocked={null} onClose={onClose} onPin={onClose} {...stored()} />
        )}
      </div>
    </>
  );
  const rendered = render(tree());
  function rerender() {
    // A panel that goes with the whole app stores its place then.
    if (!ended) rendered.rerender(tree());
  }
  await flush();
  return {
    port,
    storedView: () => view as { sites: Record<string, { place?: { index: number }; sort?: unknown }> } | null,
    async show(next: Partial<typeof shown>) {
      Object.assign(shown, next);
      act(rerender);
      await flush();
    },
    /** The shell around the tile turns inert, or live again, with no render of the tile. */
    async inert(on: boolean) {
      act(() => void document.querySelector('[data-where="tile"]')!.toggleAttribute('inert', on));
      await flush();
    },
  };
}

const scroller = (where: 'tile' | 'modal') =>
  document.querySelector<HTMLElement>(`[data-where="${where}"] :is(.records-scroller, [data-testid="view-list"])`)!;
/** The position of the row at the top of the rows' viewport. */
const topRow = (where: 'tile' | 'modal') => Math.floor(scroller(where).scrollTop / ROW);
const readFrom = async (where: 'tile' | 'modal', position: number) => {
  scroller(where).scrollTop = position * ROW + 10;
  fireEvent.scroll(scroller(where));
  await flush();
};

describe('the records modal and a tile of one panel', () => {
  let box: ReturnType<typeof geometry>;
  beforeEach(() => {
    ended = false;
    vi.useFakeTimers();
    box = geometry();
    const height = vi.mocked(Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')!.get!);
    const sized = height.getMockImplementation()!;
    // Only the tile is hidden.
    height.mockImplementation(function (this: HTMLElement) {
      return this.closest('[data-hidden]') === null ? sized.call(this) : 0;
    });
  });
  afterEach(() => {
    ended = true;
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    forgetPanelView(HOST, '/work', 'rec');
  });

  const resize = async (height: number) => {
    box.dimensions.height = height;
    box.notify();
    await flush();
  };

  it.each(['view', 'native'] as const)('the_modal_and_a_tile_share_one_view_state (%s)', async (drawing) => {
    const app = await both(drawing);
    const column = drawing === 'view' ? /^Title\b/ : /^Name\b/;
    const header = (where: string) => within(document.querySelector<HTMLElement>(`[data-where="${where}"]`)!)
      .getByRole('columnheader', { name: column });
    await app.show({ modal: true });
    fireEvent.click(header('modal'));
    fireEvent.click(header('modal'));
    await readFrom('modal', 25);
    await tick(500);
    await app.show({ modal: false });
    // The idle tile writes neither its old order nor its old place over the modal's.
    await resize(140);
    await tick(500);
    expect(app.storedView()!.sites[drawing === 'view' ? '' : 'records']).toMatchObject({
      sort: { descending: true }, place: { index: 25 },
    });
    await app.show({ tile: false });
    await app.show({ tile: true });
    expect(header('tile').getAttribute('aria-sort')).toBe('descending');
    expect(topRow('tile')).toBe(25);

    // A newer draw with both open: both read where the panel was left.
    await app.show({ modal: true });
    expect(topRow('modal')).toBe(25);
    app.port.rows = [...app.port.rows, 41];
    await app.show({ resultId: '20' });
    await tick(500);
    // Sorted descending, the new row goes in on top: a View table keeps the row, a native one its pixels.
    const top = drawing === 'view' ? 26 : 25;
    expect([topRow('tile'), topRow('modal')]).toEqual([top, top]);
  });

  const CASES = (['view', 'native', 'list'] as const).flatMap((drawing) =>
    (['moved', 'unmoved'] as const).flatMap((tile) =>
      (['a resize', 'an inert shell becomes live'] as const).map((how) => ({ drawing, tile, how }))));

  it.each(CASES)('an_idle_tile_does_not_overwrite_the_modals_place ($drawing, $tile, after $how)', async ({ drawing, tile, how }) => {
    const app = await both(drawing);
    if (tile === 'moved') await readFrom('tile', 10);
    if (how !== 'a resize') await app.inert(true);
    // The tile renders while inert, so it draws again once it is live.
    await app.show({ modal: true });
    await readFrom('modal', 25);
    await tick(500);
    await app.show({ modal: false });
    if (how === 'a resize') await resize(140);
    else await app.inert(false);
    await tick(500);
    await app.show({ tile: false });
    await app.show({ tile: true });
    expect(topRow('tile')).toBe(25);
    expect(app.storedView()!.sites[drawing === 'native' ? 'records' : '']!.place).toMatchObject({ index: 25 });
  });

  it.each(['view', 'native', 'list'] as const)('a hidden tile shown again goes to the modals newer place (%s)', async (drawing) => {
    const app = await both(drawing);
    await readFrom('tile', 10);
    await app.show({ hidden: true });
    await resize(112);
    await app.show({ modal: true });
    await readFrom('modal', 25);
    await app.show({ modal: false, hidden: false });
    await resize(112);
    expect(topRow('tile')).toBe(25);
  });

  it('a_refresh_of_the_tile_does_not_make_the_modals_place_the_top', async () => {
    const app = await both('native');
    await readFrom('tile', 5);
    scroller('tile').scrollTop = 0;
    fireEvent.scroll(scroller('tile'));
    await flush();
    await app.show({ modal: true });
    await readFrom('modal', 20);
    await app.show({ modal: false });
    app.port.rows = [101, ...app.port.rows];
    app.port.revision = '4' as DecimalU64;
    await app.show({});
    expect(document.querySelector('[data-where="tile"]')!.textContent).toContain(title(101));
    expect(scroller('tile').scrollTop).toBe(0);
    await tick(1000);
    const place = app.storedView()?.sites['records']?.place;
    expect(place).toBeTruthy();
    expect(place).not.toHaveProperty('top');
  });
});
