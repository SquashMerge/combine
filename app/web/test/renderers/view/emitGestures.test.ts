import { createElement } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { KindResultView } from '../../../src/panels/KindResultView';
import type { KindDraw } from '../../../src/panels/dataPanelMachine';
import { parseDecimalU64 } from '../../../src/model/ids';
import { parseDescriptor, parseResult, type JsonObject } from '../../../src/model/records';
import { loadRecordsTable } from '../../../src/renderers/lazy';
import { FakeResizeObserver } from '../../support/terminalDom';

const emit = { type: 'emit', topic: 'plugin/choices/chosen', payload: { id: 7 } };
const refresh = { type: 'refresh' };
const actions = [emit, refresh];

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function show(view: JsonObject) {
  const pluginEmit = vi.fn();
  const onRefresh = vi.fn();
  const descriptor = parseDescriptor({ record_type: 'choices/card@1', columns: [] });
  const result = parseResult([{ title: 'Choice' }]);
  if (descriptor === null || result === null) throw new Error('bad result fixture');
  const hash = 'ab'.repeat(32);
  const zero = parseDecimalU64('0');
  const draw: KindDraw = {
    token: 1,
    kind: { hash, definition: { view } },
    content: {
      space: '/work', panel: 'p', resultId: parseDecimalU64('7'),
      descriptorHash: hash, kindHash: hash, descriptor, result,
      appended: zero, linesDropped: zero,
    },
  };
  render(createElement(KindResultView, {
    draw, preparing: false, visible: true, greyed: false,
    openUrlPort: { openUrl: async () => undefined },
    onPrepared: vi.fn(),
    actions: { isShown: () => true, readSession: () => ({ pluginEmit, refresh: onRefresh }) },
  }));
  return { pluginEmit, onRefresh };
}

it('refuses a synthetic click at the production View listener without suppressing V5 refresh', () => {
  const { pluginEmit, onRefresh } = show({ node: 'text', value: '/title', on: { click: actions } });
  fireEvent.click(screen.getByText('Choice'));
  expect(onRefresh).toHaveBeenCalledExactlyOnceWith({ kind: 'click' });
  expect(pluginEmit).not.toHaveBeenCalled();
});

it('refuses synthetic double click, context menu and configured key through the same listener', () => {
  const { pluginEmit, onRefresh } = show({
    node: 'text', value: '/title',
    on: { double_click: actions, context_menu: actions, key: { 'Ctrl+a': actions } },
  });
  const choice = screen.getByText('Choice');
  fireEvent.doubleClick(choice);
  fireEvent.contextMenu(choice);
  fireEvent.keyDown(choice, { key: 'a', ctrlKey: true });
  expect(onRefresh.mock.calls).toEqual([
    [{ kind: 'double_click' }], [{ kind: 'context_menu' }], [{ kind: 'key', key: 'Ctrl+a' }],
  ]);
  expect(pluginEmit).not.toHaveBeenCalled();
});

it.each([
  ['list', { item: { node: 'text', value: '/title' } }, 'listitem'],
  ['table', { columns: [{ label: 'Choice title', cell: { node: 'text', value: '/title' } }] }, 'row'],
] satisfies [string, JsonObject, string][])(
  'refuses synthetic Enter-to-click on an authored %s item', async (node, members, role) => {
    if (node === 'table') {
      await loadRecordsTable();
      vi.stubGlobal('ResizeObserver', FakeResizeObserver);
      vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(640);
      vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(112);
    }
    const { pluginEmit, onRefresh } = show({ node, ...members, on: { click: actions } });
    const choice = await screen.findByText('Choice');
    const row = choice.closest(`[role="${role}"],${role === 'row' ? 'tr' : 'li'}`);
    if (row === null) throw new Error('missing authored item');
    fireEvent.keyDown(row, { key: 'Enter' });
    expect(onRefresh).toHaveBeenCalledExactlyOnceWith({ kind: 'key', key: 'Enter' });
    expect(pluginEmit).not.toHaveBeenCalled();
  },
);
