// @vitest-environment jsdom
/** #515: Comments on a passage of an issue's or a pull request's text, in a data panel. */
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import pullKind from '../../../../crates/combined/src/core/kinds/pr-detail.json';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { DiffSubject, ItemText, PanelDraft, PanelThread, PassageAnchor, ThreadSpace } from '../../src/model/panelThreads';
import type { PanelResultContent, ResultAnnouncement } from '../../src/model/panels';
import { type JsonObject, parseDescriptor, parseResult } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import type { PageAttempts } from '../../src/panels/laterPages';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { ViewTexts } from '../../src/renderers/view/viewTexts';
import { ThreadStore } from '../../src/shell/usePanelThreads';
import { changesAnnouncement, changesSummary } from '../support/localChanges';
import { MemoryOpenUrlPort } from '../support/memoryOpenUrlPort';
import { MemoryPanelPort } from '../support/memoryPanelPort';

const HOST = 'host-1' as HostId;
const SPACE = '/work';
const PANEL = 'p';
const HASH = 'b4'.repeat(32);
const T8 = 'hc:t8' as TermId;
const AGENT = { terminal: T8, app: 'codex' };
const SUBJECT: DiffSubject = { id: '0123456789abcdef', label: 'acme/widgets#42' };
const OTHER: DiffSubject = { id: 'fedcba9876543210', label: 'acme/widgets#43' };
const LINE = 20;

const offered: ThreadSpace = {
  terminals: [{ id: T8, state: 'running', agent: { state: 'working', word: null, kind: null, progress: null, msg: null, app: null, turn: '1' as DecimalU64 } }],
  agents: [{ id: T8, name: 'codex' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core' }, instance: 'core', lastAgent: null,
};

const AT = '2026-01-02T00:00:00Z';
interface Said { id?: string; author: string; body: string }
const comment = (id: string | undefined, author: string, body: string): Said => ({ ...(id === undefined ? {} : { id }), author, body });
/** A pull request with these comments and reviews. */
function pull(body: string, comments: Said[], reviews: Said[] = [], over: JsonObject = {}): JsonObject {
  return {
    pull_request: { number: 42, title: 'Retry twice', url: 'https://github.com/acme/widgets/pull/42', state: 'open', author: 'ann', updated_at: AT, head: 'topic', base: 'main' },
    body_markdown: body,
    comments: comments.map(({ id, author, body: text }) => ({
      ...(id === undefined ? {} : { id, url: `https://github.com/acme/widgets/pull/42#issuecomment-${id}` }), author, body_markdown: text, created_at: AT,
    })),
    reviews: reviews.map(({ id, author, body: text }) => ({ url: `https://github.com/acme/widgets/pull/42#pullrequestreview-${id}`, author, state: 'commented', body_markdown: text })),
    ...over,
  } as unknown as JsonObject;
}

class FakeHighlight extends Set<Range> {
  priority = 0;
  constructor(...ranges: Range[]) {
    super(ranges);
  }
}
let marked: Map<string, FakeHighlight>;
/** Where the lists start. */
let listTop = 0;
const blocks = () => [...document.querySelectorAll('.combine-markdown :is(p, li, pre)')];
const rect = (left: number, top: number, width: number, height: number) => new DOMRect(left, top, width, height);

/** Each block is a line of 20 px, one under the other from the top of the panel. A list shows all its rows. */
beforeEach(() => {
  marked = new Map();
  listTop = 0;
  vi.stubGlobal('CSS', { ...globalThis.CSS, highlights: marked });
  vi.stubGlobal('Highlight', FakeHighlight);
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(2_000);
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(600);
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    const at = blocks().indexOf(this);
    return at < 0 ? rect(0, this.matches('[data-view-rows]') ? listTop : 0, 600, 2_000) : rect(0, at * LINE, 600, LINE);
  });
  Range.prototype.getBoundingClientRect = function (this: Range) {
    const at = blocks().indexOf(this.startContainer.parentElement!.closest('p, li, pre')!);
    return rect(this.startOffset * 10, at * LINE, this.toString().length * 10, LINE);
  };
});
afterEach(() => {
  act(() => { document.getSelection()?.removeAllRanges(); });
  cleanup();
  forgetPanelView(HOST, SPACE, PANEL);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

/** `null`: a result with no record. */
interface Drawn { record: JsonObject | null; subject?: DiffSubject | undefined }

async function mount(first: Drawn, over: Partial<DataPanelProps> = {}, kind: unknown = pullKind, type = 'combine/pull_request_detail@1') {
  const port = new MemoryPanelPort();
  const store = new ThreadStore(port);
  let now = first;
  let id = 1;
  let failed = false;
  let set: Partial<DataPanelProps> = {};
  const announcement = (): ResultAnnouncement => {
    const { changes: _changes, subject: _subject, ...rest } = changesAnnouncement(String(id));
    return { ...rest, recordType: type, records: now.record === null ? 0 : 1, ...(now.subject === undefined ? {} : { subject: now.subject }) };
  };
  const props = (): DataPanelProps => {
    const summary = changesSummary(announcement(), { id: PANEL, title: 'Detail' });
    summary.plugin = { ...summary.plugin!, reference: 'github@2/pr', kind: { id: 'combine/pr-detail', hash: HASH } };
    if (failed) Object.assign(summary, { state: 'failed', error: { code: 'source_failed', message: 'The source is away' } });
    const pageAttempts = {
      canAuto: () => false, startAuto: () => false, startButton: () => true, isLive: () => true, currentFirstPage: () => summary.plugin?.announcement ?? null,
    } as unknown as PageAttempts;
    return {
      hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session: 1, nativeSession: '7' as DecimalU64, port, pageAttempts,
      connected: true, storedView: null, now: () => 2_000, openUrlPort: new MemoryOpenUrlPort(), entry: { kind: 'listed', summary },
      threads: { store, space: () => offered }, ...over, ...set,
    };
  };
  const rendered = render(<DataPanel {...props()} />);
  const answer = async () => {
    const send = await waitFor(() => {
      const found = port.resultSends.at(-1);
      expect(found?.resultId).toBe(String(id));
      return found!;
    }, { timeout: 10_000 });
    const page = {
      space: SPACE, panel: PANEL, resultId: String(id) as DecimalU64, descriptorHash: 'h', kindHash: HASH, descriptor: parseDescriptor({ record_type: type })!,
      result: parseResult({ records: now.record === null ? [] : [now.record] })!, appended: '0' as DecimalU64, linesDropped: '0' as DecimalU64,
    } as unknown as PanelResultContent;
    await act(async () => { send.resolve(page); });
    await act(async () => { for (const each of port.kindSends) each.resolve(kind as JsonObject); });
    await waitFor(() => {
      const views = screen.getAllByTestId('kind-result-view');
      expect(views).toHaveLength(1);
      expect(views[0]!.dataset.viewPhase).toMatch(/^(drawn|empty)$/);
    }, { timeout: 10_000 });
  };
  await answer();
  return {
    port, store,
    entry: () => store.entry({ hostId: HOST, path: SPACE }, PANEL),
    async push(...drafts: PanelDraft[]) {
      const thread: PanelThread = { agent: AGENT, hold: null, otherApp: null, requests: [], drafts };
      await act(async () => store.receive({ kind: 'thread', hostId: HOST, nativeSession: '1' as DecimalU64, space: SPACE, panel: PANEL, thread }));
    },
    set(changed: Partial<DataPanelProps>) {
      set = changed;
      rendered.rerender(<DataPanel {...props()} />);
    },
    fail() {
      failed = true;
      rendered.rerender(<DataPanel {...props()} />);
    },
    async next(drawn: Drawn) {
      now = drawn;
      id += 1;
      rendered.rerender(<DataPanel {...props()} />);
      await answer();
    },
  };
}

const add = () => document.querySelector<HTMLElement>('.panel-comments-add');
const marks = () => [...document.querySelectorAll<HTMLElement>('.panel-comments-mark')].map((mark) => Number.parseInt(mark.style.top, 10) / LINE);
const tinted = () => [...(marked.get('combine-comment') ?? [])].map(String);
const texts = () => blocks().map((block) => block.textContent);
const block = (words: string, nth = 0) => blocks().filter((each) => each.textContent!.startsWith(words))[nth]!;
function select(from: Node, start: number, to: Node, end: number): void {
  act(() => {
    document.getSelection()!.setBaseAndExtent(from, start, to, end);
    document.dispatchEvent(new Event('selectionchange'));
  });
}
const selectAll = (element: Element) => select(element.firstChild!, 0, element.firstChild!, element.textContent!.length);
/** Selects a block and presses the button: what the box is on. */
async function pick(app: Awaited<ReturnType<typeof mount>>, element: Element): Promise<PassageAnchor> {
  selectAll(element);
  await act(async () => { fireEvent.click(add()!.querySelector('button') ?? add()!, { detail: 1 }); });
  return app.entry().comment!.anchor as PassageAnchor;
}
const draft = (id: string, anchor: PassageAnchor): PanelDraft => ({ id: id as DecimalU64, text: `Draft ${id}`, anchor, createdMs: 1, updatedMs: 1 });

const SAME = 'We wait twice as long.';
const RECORD = pull('The queue is slow.', [comment('c1', 'bo', `First.\n\n${SAME}`), comment('c2', 'cy', SAME)], [comment('r1', 'dee', 'Looks right.')]);

describe('515: comments on the texts of a pull request', () => {
  it('has the button on the description, a comment and a review, and keeps whose text it is', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    expect(texts()).toEqual(['The queue is slow.', 'Looks right.', 'First.', SAME, SAME]);
    const picked: (ItemText | undefined)[] = [];
    for (const element of [block('The queue'), block('Looks'), block(SAME, 1)]) picked.push((await pick(app, element)).of);
    expect(picked).toEqual([
      { subject: SUBJECT, part: 'description', id: null, author: 'ann', url: 'https://github.com/acme/widgets/pull/42' },
      {
        subject: SUBJECT, part: 'review', id: 'https://github.com/acme/widgets/pull/42#pullrequestreview-r1', author: 'dee',
        url: 'https://github.com/acme/widgets/pull/42#pullrequestreview-r1',
      },
      { subject: SUBJECT, part: 'comment', id: 'c2', author: 'cy', url: 'https://github.com/acme/widgets/pull/42#issuecomment-c2' },
    ]);
  });

  it('3: a result that says the same keeps the nodes, the selection and the marks', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    const kept = block(SAME);
    expect([marks(), tinted()]).toEqual([[3], [SAME]]);
    select(kept.firstChild!, 3, kept.firstChild!, 7);
    await app.next({ record: pull('Another body.', [comment('c0', 'eve', 'Before.'), comment('c1', 'bo', `First.\n\n${SAME}`)]), subject: SUBJECT });
    expect(texts()).toEqual(['Another body.', 'Before.', 'First.', SAME]);
    expect(block(SAME)).toBe(kept);
    expect(document.getSelection()!.toString()).toBe('wait');
    expect(add()).not.toBeNull();
    expect([marks(), tinted()]).toEqual([[3], [SAME]]);
  });

  it('3: a result that says the same keeps the focus in a text, and takes it from nowhere else', async () => {
    const record = (body: string) => ({ record: pull(`Read [this](https://example.com/) ${body}`, [comment('c1', 'bo', SAME)]), subject: SUBJECT });
    const app = await mount(record('first.'));
    const link = () => document.querySelector<HTMLElement>('.combine-markdown a')!;
    const kept = link();
    act(() => kept.focus());
    await app.next(record('first.'));
    expect(link()).toBe(kept);
    expect(document.activeElement).toBe(kept);
    // The user is somewhere else.
    const field = document.body.appendChild(document.createElement('input'));
    act(() => field.focus());
    await app.next(record('first.'));
    expect(document.activeElement).toBe(field);
    field.remove();
    // The text is another one.
    act(() => link().focus());
    await app.next(record('second.'));
    expect(document.activeElement).not.toBe(link());
  });

  it('3: a text gives the focus back only if nothing took it as the text left the page', () => {
    const texts = new ViewTexts();
    const [host, link, field] = [document.createElement('div'), document.createElement('button'), document.createElement('input')];
    const root = document.createElement('div');
    root.append(link);
    document.body.append(host, field);
    for (const [take, focused] of [[() => {}, link], [() => field.focus(), field]] as const) {
      const leave = texts.attach(host, root);
      link.focus();
      leave();
      take();
      const again = texts.attach(host, root);
      expect(document.activeElement).toBe(focused);
      again();
    }
    host.remove();
    field.remove();
  });

  it('3: a text gives the focus back before the selection, which WebKit clears with a new focus', () => {
    const texts = new ViewTexts();
    const [host, root, link] = [document.createElement('div'), document.createElement('div'), document.createElement('button')];
    link.textContent = 'words';
    root.append(link);
    document.body.append(host);
    const leave = texts.attach(host, root);
    link.focus();
    document.getSelection()!.setBaseAndExtent(link.firstChild!, 0, link.firstChild!, 3);
    leave();
    link.addEventListener('focus', () => document.getSelection()!.removeAllRanges());
    const again = texts.attach(host, root);
    expect([document.activeElement, document.getSelection()!.toString()]).toEqual([link, 'wor']);
    again();
    host.remove();
  });

  it('3: a selection in a text that changed is gone, and so is its button', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    selectAll(block('The queue'));
    expect(add()).not.toBeNull();
    await app.next({ record: pull('The queue is slow now.', [], []), subject: SUBJECT });
    expect([document.getSelection()!.toString(), add()]).toEqual(['', null]);
  });

  it('3: a selection is not one in another record that says the same under the same IDs', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    for (const [words, nth] of [['The queue', 0], [SAME, 1]] as const) {
      await app.next({ record: RECORD, subject: SUBJECT });
      const before = block(words, nth);
      selectAll(before);
      expect(add()).not.toBeNull();
      await app.next({ record: RECORD, subject: OTHER });
      expect(block(words, nth).textContent).toBe(before.textContent);
      expect(block(words, nth)).not.toBe(before);
      expect([document.getSelection()!.toString(), add()]).toEqual(['', null]);
    }
  });

  it('the button opens nothing once something else is selected, though the browser hasn’t said so yet', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const press = () => act(async () => { fireEvent.click(add()!, { detail: 1 }); });
    const [queue, review] = [block('The queue').firstChild!, block('Looks').firstChild!];
    const thrown = vi.fn((event: Event) => event.preventDefault());
    window.addEventListener('error', thrown);
    for (const other of [
      () => document.getSelection()!.setBaseAndExtent(review, 0, review, 3),
      () => document.getSelection()!.setBaseAndExtent(queue, 0, queue, 9),
      () => document.getSelection()!.removeAllRanges(),
    ]) {
      select(queue, 0, queue, 3);
      other();
      await press();
      expect(app.entry().comment ?? null).toBeNull();
    }
    window.removeEventListener('error', thrown);
    expect(thrown).not.toHaveBeenCalled();
    expect(add()).toBeNull();
    select(queue, 0, queue, 3);
    document.getSelection()!.setBaseAndExtent(review, 0, review, 5);
    await press();
    // The button is the one of what is selected now.
    await press();
    expect(app.entry().comment!.anchor).toMatchObject({ text: 'Looks', of: { part: 'review' } });
  });

  it('5: a comment stays with its text when the one before it goes', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    await app.push(draft('1', await pick(app, block(SAME, 1))));
    expect(marks()).toEqual([4]);
    await app.next({ record: pull('The queue is slow.', [comment('c2', 'cy', SAME)]), subject: SUBJECT });
    expect([texts(), marks(), tinted()]).toEqual([['The queue is slow.', SAME], [1], [SAME]]);
  });

  it('6: a comment whose text has no ID any more isn’t lost, as it may still be there', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    const where = () => app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)?.at;
    await app.next({ record: pull('Body.', [comment(undefined, 'bo', `First.\n\n${SAME}`), comment('c2', 'cy', SAME)]), subject: SUBJECT });
    expect([where(), marks()]).toEqual(['unloaded', []]);
    // All are named, and it isn't one of them.
    await app.next({ record: pull('Body.', [comment('c2', 'cy', SAME)]), subject: SUBJECT });
    expect(where()).toBe('gone');
  });

  it('11: a load that failed takes nothing away from what is shown, or from the open box', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    await pick(app, block('Looks'));
    act(() => app.store.setDraft({ hostId: HOST, path: SPACE }, PANEL, 'Right how?'));
    app.fail();
    await waitFor(() => expect(document.body.textContent).toContain('Last run failed'), { timeout: 10_000 });
    expect([marks(), tinted()]).toEqual([[3], [SAME]]);
    expect(app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)?.at).toBe('here');
    expect(Object.values(app.entry().drafts)).toContain('Right how?');
    expect(app.entry().comment!.anchor).toMatchObject({ text: 'Looks right.' });
  });

  it('7, 6: a comment stays with its text, and is on no other when that goes', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    const other = pull('Body.', [comment('c2', 'cy', SAME)], [comment('r1', 'dee', SAME)]);
    await app.next({ record: other, subject: SUBJECT });
    expect([marks(), tinted()]).toEqual([[], []]);
    expect(app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)?.at).toBe('gone');
    await app.next({ record: { ...other, comments_total: 40 }, subject: SUBJECT });
    expect(app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)?.at).toBe('unloaded');
  });

  it('8: a text without an ID, and two with the same one, have no button and no mark', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    await app.push(draft('1', await pick(app, block(SAME))));
    await app.next({
      record: pull('Body.', [comment(undefined, 'bo', 'No ID.'), comment('c1', 'bo', SAME), comment('c1', 'bo', SAME), comment('c9', 'bo', 'Its own.')]),
      subject: SUBJECT,
    });
    for (const [element, has] of [[block('No ID'), false], [block(SAME), false], [block(SAME, 1), false], [block('Its own'), true]] as const) {
      selectAll(element);
      expect(add() !== null).toBe(has);
    }
    expect(marks()).toEqual([]);
  });

  it('9: comments on another record have no mark, and theirs again once it is back', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    await app.next({ record: RECORD, subject: { id: 'fedcba9876543210', label: 'acme/widgets#43' } });
    expect([marks(), tinted()]).toEqual([[], []]);
    expect(app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)?.at).toBe('other');
    await app.next({ record: RECORD, subject: SUBJECT });
    expect([marks(), tinted()]).toEqual([[3], [SAME]]);
  });

  it('10: the open box keeps its words and what was typed, whatever is loaded or chosen', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    act(() => app.store.setDraft({ hostId: HOST, path: SPACE }, PANEL, 'Why twice?'));
    for (const drawn of [{ record: pull('Body.', []), subject: SUBJECT }, { record: RECORD, subject: { id: 'fedcba9876543210', label: 'x' } }]) {
      await app.next(drawn);
      expect([app.entry().open, app.entry().comment!.anchor]).toEqual([true, on]);
      expect(Object.values(app.entry().drafts)).toContain('Why twice?');
    }
  });

  it('11: an empty result says nothing of where a comment is, and offline there is no button', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const on = await pick(app, block(SAME));
    await app.push(draft('1', on));
    await app.next({ record: null, subject: SUBJECT });
    expect(app.store.place({ hostId: HOST, path: SPACE }, PANEL, on)).toBeNull();
    await app.next({ record: RECORD, subject: SUBJECT });
    selectAll(block(SAME));
    expect(add()).not.toBeNull();
    app.set({ connected: false });
    expect([add(), marks()]).toEqual([null, [3]]);
  });

  it('12: a selection over two texts or over fields has no button, and one a triple click ends past its text has', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    const [first, second] = [block(SAME), block(SAME, 1)];
    select(first.firstChild!, 0, second.firstChild!, 4);
    expect(add()).toBeNull();
    const field = [...document.querySelectorAll('dd, dt, h2, h3')].find((each) => each.textContent !== '')!;
    select(field, 0, field, field.childNodes.length);
    expect(add()).toBeNull();
    // It ends before the next comment's first field.
    const after = first.closest('li')!.nextElementSibling!;
    select(first.firstChild!, 0, after, 0);
    expect(add()).not.toBeNull();
    await act(async () => { fireEvent.click(add()!.querySelector('button') ?? add()!, { detail: 1 }); });
    expect(app.entry().comment!.anchor).toMatchObject({ text: SAME, of: { id: 'c1' } });
  });

  it('18: there is no button and no margin without a subject, or for a kind that names no texts', async () => {
    const page = () => document.querySelector<HTMLElement>('.data-panel-page')!.dataset['comments'];
    await mount({ record: RECORD, subject: SUBJECT });
    expect(page()).toBe('');
    cleanup();
    await mount({ record: RECORD });
    selectAll(block(SAME));
    expect([add(), page()]).toEqual([null, undefined]);
    cleanup();
    const plain = JSON.parse(JSON.stringify(pullKind, (key, value: unknown) => (key === 'about' ? undefined : value))) as unknown;
    await mount({ record: RECORD, subject: SUBJECT }, {}, plain);
    selectAll(block(SAME));
    expect([add(), page()]).toEqual([null, undefined]);
  });

  it('a comment in a row its list hasn’t drawn is known, has no mark, and is drawn when the user goes to it', async () => {
    vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) { return this.matches('[data-view-rows]') ? 200 : 2_000; });
    const many = Array.from({ length: 80 }, (_, i) => comment(`c${i}`, 'bo', `Comment ${i}.`));
    const app = await mount({ record: pull('Body.', many), subject: SUBJECT });
    const on = await pick(app, block('Comment 1.'));
    const last = { ...on, text: 'Comment 79.', before: '', after: '', of: { ...on.of!, id: 'c79' } };
    await app.push(draft('1', last));
    expect(block('Comment 79.')).toBeUndefined();
    const space = { hostId: HOST, path: SPACE };
    expect(app.store.place(space, PANEL, last)?.at).toBe('here');
    expect([marks(), tinted()]).toEqual([[], []]);
    await act(async () => { app.store.goTo(space, PANEL, last); });
    expect(block('Comment 79.')).toBeDefined();
    expect(tinted()).toEqual(['Comment 79.']);
    // And away again with its row.
    await act(async () => { app.store.goTo(space, PANEL, on); });
    expect(block('Comment 79.')).toBeUndefined();
    expect([marks(), tinted()]).toEqual([[], []]);
  });

  it('a text that is past the edge of its list has no mark and no button, and has them once it is in sight', async () => {
    const app = await mount({ record: RECORD, subject: SUBJECT });
    await app.push(draft('1', await pick(app, block(SAME, 1))));
    expect(marks()).toEqual([4]);
    const list = block(SAME, 1).closest<HTMLElement>('[data-view-rows]')!;
    // The list ends above its last comment.
    vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) { return this === list ? 3 * LINE : 2_000; });
    listTop = LINE;
    selectAll(block(SAME, 1));
    act(() => { fireEvent.scroll(list); });
    expect(add()).toBeNull();
    await waitFor(() => expect(marks()).toEqual([]), { timeout: 10_000 });
    listTop = 2 * LINE;
    act(() => { fireEvent.scroll(list); });
    expect(add()).not.toBeNull();
    await waitFor(() => expect(marks()).toEqual([4]), { timeout: 10_000 });
  });
});
