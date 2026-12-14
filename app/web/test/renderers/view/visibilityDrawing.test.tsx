import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { parseDecimalU64 } from '../../../src/model/ids';
import type { RenderOutcome } from '../../../src/model/render';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { KindResultView } from '../../../src/panels/KindResultView';
import type { KindViewActions } from '../../../src/panels/KindResultView';
import { renderSource } from '../../../src/renderers/lazy';
import { View } from '../../../src/renderers/view/View';
import type { ViewInteraction, ViewVisibilityActions } from '../../../src/renderers/view/viewInteraction';
import { installIntersectionObserver } from '../../support/fakeIntersectionObserver';

vi.mock(import('../../../src/renderers/lazy'), { spy: true });

afterEach(() => {
  vi.mocked(renderSource).mockReset();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const update = (value: string) => ({ type: 'set_state', key: 'seen', value });
const on = (value: string, dwell_ms = 0) => ({
  appear: { do: [update(value)], threshold: 0.5, dwell_ms },
});
const appear = { kind: 'appear' };

function drawing() {
  const io = installIntersectionObserver();
  const send = vi.fn<ViewVisibilityActions['send']>();
  const interaction = { enabled: () => true, send: vi.fn(), visibility: { enabled: () => true, send } };
  return {
    io, interaction, send,
    async frame() { await act(async () => io.frame()); },
  };
}

const commit = () => act(async () => {});
const advance = (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms));

function show(view: unknown, records: readonly unknown[], interaction?: ViewInteraction, nowMs = 0) {
  return <View view={view} records={records} nowMs={nowMs} zone={0} interaction={interaction} />;
}

it.each([
  ['stack', { node: 'stack', children: [{ node: 'text', value: 'Child' }] }],
  ['row', { node: 'row', children: [{ node: 'text', value: 'Child' }] }],
  ['section', { node: 'section', title: 'Summary', children: [{ node: 'text', value: 'Child' }] }],
  ['fields', { node: 'fields', fields: [{ label: 'Name', value: { node: 'text', value: '/name' } }] }],
  ['diff', { node: 'diff', patch: '/patch' }],
])('observes the actual %s owner, not its descendants', async (node, template) => {
  const { io, interaction, send, frame } = drawing();
  const view = { ...template, on: on('/name') };
  const { container } = render(show(view, [{ name: 'bound value', patch: '' }], interaction));
  await commit();
  const target = node === 'diff' ? container.querySelector('.combine-view__diff-node')! : screen.getByTestId(`view-${node}`);
  expect([...io.observers[0]!.targets.keys()]).toEqual([target]);
  io.sample(target, 1);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [update('bound value')]);
});

it('observes non-link pieces, including field pieces, while leaving links and empty nodes alone', async () => {
  const { io, interaction, send, frame } = drawing();
  const view = {
    node: 'stack', children: [
      { node: 'text', value: '/name', on: on('text {/name}') },
      { node: 'badge', value: '/name', on: on('badge {/name}') },
      { node: 'chips', value: '/tags', on: on('chips {/name}') },
      { node: 'fields', fields: [{ label: 'Age', value: { node: 'time', value: '/at', on: on('time {/name}') } }] },
      { node: 'link', label: 'Read', url: '/url' },
      { node: 'list', items: '/missing', item: { node: 'text', value: '{}' }, empty: { node: 'empty', text: 'None' } },
    ],
  };
  render(show(view, [{ name: 'Ada', tags: ['one', 'two'], at: 0, url: 'https://example.invalid' }], interaction));
  await commit();
  const pieces = ['text', 'badge', 'chips', 'time'].map((kind) => screen.getByTestId(`view-piece-${kind}`));
  expect(io.observers).toHaveLength(1);
  expect(new Set(io.observers[0]?.targets.keys())).toEqual(new Set(pieces));
  expect(io.isObserved(screen.getByRole('link'))).toBe(false);
  expect(io.isObserved(screen.getByText('None'))).toBe(false);
  for (const piece of pieces) io.sample(piece, 1);
  await frame();
  expect(send.mock.calls).toEqual(['text', 'badge', 'chips', 'time'].map((kind) => [appear, [update(`${kind} Ada`)]]));
});

it('keeps a fired piece latched through a relative repaint and uses the latest bound action on recross', async () => {
  const { io, interaction, send, frame } = drawing();
  const view = { node: 'time', value: '/at', on: on('/receipt') };
  const record = { at: 0, receipt: 'first' };
  const { rerender } = render(show(view, [record], interaction));
  await commit();
  const original = screen.getByTestId('view-piece-time');
  io.sample(original, 1);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [update('first')]);

  record.receipt = 'latest';
  rerender(show(view, [record], interaction, 60_000));
  await commit();
  const replacement = screen.getByTestId('view-piece-time');
  expect(replacement).not.toBe(original);
  expect(io.isObserved(original)).toBe(false);
  expect(io.isObserved(replacement)).toBe(true);
  io.sample(replacement, 1);
  await frame();
  expect(send).toHaveBeenCalledTimes(1);
  io.sample(replacement, 0);
  await frame();
  io.sample(replacement, 1);
  await frame();
  expect(send.mock.calls).toEqual([[appear, [update('first')]], [appear, [update('latest')]]]);
});

it('requires new dwell on a visual replacement that has not fired yet', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const { io, interaction, send, frame } = drawing();
  const view = { node: 'time', value: '/at', on: on('age', 80) };
  const records = [{ at: 0 }];
  const { rerender } = render(show(view, records, interaction));
  await commit();
  io.sample(screen.getByTestId('view-piece-time'), 1);
  await frame();
  await advance(60);
  rerender(show(view, records, interaction, 60_000));
  await commit();
  io.sample(screen.getByTestId('view-piece-time'), 1);
  await frame();
  await advance(20);
  await frame();
  expect(send).not.toHaveBeenCalled();
  await advance(60);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [update('age')]);
});

function holdMarkdown() {
  const ready: ((outcome: RenderOutcome) => void)[] = [];
  vi.mocked(renderSource).mockImplementation(() => new Promise((resolve) => ready.push(resolve)));
  return (index: number, text: string) => {
    const fragment = document.createDocumentFragment();
    fragment.append(text);
    return act(async () => ready[index]!({ ok: true, fragment }));
  };
}

it('samples only committed Markdown, preserves its latch across a clock batch, and ignores a late replacement', async () => {
  const { io, interaction, send, frame } = drawing();
  const settleMarkdown = holdMarkdown();
  const view = { node: 'markdown', value: 'Seen {/at:relative}', on: on('markdown') };
  const records = [{ at: 0 }];
  const { rerender, unmount } = render(show(view, records, interaction));
  await commit();
  const box = screen.getByTestId('view-markdown');
  io.sample(box, 1);
  await frame();
  expect(io.observers).toHaveLength(0);
  await settleMarkdown(0, 'Seen just now');
  expect(io.isObserved(box)).toBe(true);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [update('markdown')]);

  rerender(show(view, records, interaction, 60_000));
  await commit();
  expect(io.isObserved(box)).toBe(false);
  await settleMarkdown(1, 'Seen 1 min ago');
  expect(io.isObserved(box)).toBe(true);
  await frame();
  expect(send).toHaveBeenCalledTimes(1);
  rerender(show(view, records, interaction, 120_000));
  unmount();
  await settleMarkdown(2, 'Seen 2 min ago');
  await frame();
  expect(io.observers.every(({ targets }) => targets.size === 0)).toBe(true);
  expect(send).toHaveBeenCalledTimes(1);
});

it('ends a Markdown appearance when the document hides during a pending clock batch', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
  const { io, interaction, send, frame } = drawing();
  const settleMarkdown = holdMarkdown();
  const view = {
    node: 'markdown', value: 'Seen {/at:relative}', on: {
      ...on('markdown', 40),
      disappear: { do: [update('gone')], threshold: 0.5, dwell_ms: 0 },
    },
  };
  const records = [{ at: 0 }];
  const { rerender, unmount } = render(show(view, records, interaction));
  const box = screen.getByTestId('view-markdown');
  await settleMarkdown(0, 'Seen just now');
  io.sample(box, 1);
  await frame();
  await advance(40);
  await frame();
  expect(send).toHaveBeenCalledExactlyOnceWith(appear, [update('markdown')]);

  rerender(show(view, records, interaction, 60_000));
  await commit();
  expect(io.isObserved(box)).toBe(false);
  expect(screen.queryByText('Seen just now')).toBeNull();
  hidden.mockReturnValue(true);
  document.dispatchEvent(new Event('visibilitychange'));
  io.sample(box, 0);
  await frame();
  hidden.mockReturnValue(false);
  document.dispatchEvent(new Event('visibilitychange'));
  await frame();
  expect(io.isObserved(box)).toBe(false);
  expect(screen.getByRole('status').textContent).toBe('Loading Markdown…');
  expect(send).toHaveBeenCalledTimes(1);

  await settleMarkdown(1, 'Seen 1 min ago');
  expect(screen.getByText('Seen 1 min ago')).toBeTruthy();
  expect(io.isObserved(box)).toBe(true);
  await advance(40);
  expect(send).toHaveBeenCalledTimes(1);
  io.sample(box, 1);
  await frame();
  await advance(39);
  await frame();
  expect(send).toHaveBeenCalledTimes(1);
  await advance(1);
  expect(send).toHaveBeenCalledTimes(1);
  await frame();
  expect(send.mock.calls).toEqual([[appear, [update('markdown')]], [appear, [update('markdown')]]]);

  unmount();
  io.sample(box, 0);
  await frame();
  expect(send).toHaveBeenCalledTimes(2);
});

it('uses the live KindResultView session and fences prep, disconnect, and late callbacks from a prior draw', async () => {
  const io = installIntersectionObserver();
  const setState = vi.fn();
  const refresh = vi.fn();
  const openUrl = vi.fn();
  let connected = false;
  const actions: KindViewActions = {
    isShown: () => true,
    readSession: () => connected ? { setState, refresh } : null,
  };
  const view = { node: 'text', value: '/name', on: {
    click: [{ type: 'refresh' }],
    appear: { do: [update('/name'), { type: 'refresh' }] },
  } };
  function result(token: number, name: string): KindDraw {
    return {
      token, kind: { hash: 'kind', definition: { view } },
      content: {
        space: '/work', panel: 'panel', resultId: parseDecimalU64(String(token)),
        descriptorHash: 'descriptor', kindHash: 'kind',
        descriptor: { recordType: 'example', columns: null, xAxis: null },
        result: { records: [{ name }], errors: [], asOf: null },
        appended: parseDecimalU64('0'), linesDropped: parseDecimalU64('0'),
      },
    };
  }
  const onPrepared = vi.fn();
  const port = { openUrl };
  function kind(draw: KindDraw, preparing = false, visible = true) {
    return <KindResultView
      draw={draw} preparing={preparing} visible={visible} greyed={!connected}
      actions={actions} openUrlPort={port} onPrepared={onPrepared}
    />;
  }
  const first = result(1, 'first');
  const { rerender } = render(kind(first, true, false));
  await commit();
  expect(onPrepared).toHaveBeenCalledExactlyOnceWith(1, { kind: 'view', hasTable: false });
  expect(io.observers).toHaveLength(0);
  rerender(kind(first));
  await commit();
  const old = screen.getByTestId('view-piece-text');
  expect(io.isObserved(old)).toBe(false);
  expect(refresh).not.toHaveBeenCalled();
  connected = true;
  rerender(kind(first));
  await commit();
  io.sample(old, 1);
  const previous = io.observers[0]!;
  previous.queueFrame();
  const late = previous.takeRecords();
  rerender(kind(result(2, 'second')));
  await commit();
  previous.deliver(late);
  expect(io.isObserved(old)).toBe(false);
  expect(refresh).not.toHaveBeenCalled();
  const current = screen.getByTestId('view-piece-text');
  io.sample(current, 1);
  await act(async () => io.frame());
  expect(setState).toHaveBeenCalledExactlyOnceWith('seen', 'second', appear);
  expect(refresh).toHaveBeenCalledExactlyOnceWith(appear);
  fireEvent.click(current);
  expect(refresh.mock.calls).toEqual([[appear], [{ kind: 'click' }]]);
  expect(openUrl).not.toHaveBeenCalled();
});
