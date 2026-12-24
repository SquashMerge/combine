import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { flushSync } from 'react-dom';
import { afterEach, expect, it, vi } from 'vitest';
import { createViewActionDispatcher } from '../../../src/panels/viewActionDispatcher';
import { View } from '../../../src/renderers/view/View';
import type { ViewGestureRequest, ViewInteraction } from '../../../src/renderers/view/viewInteraction';
import { panelSites } from '../../support/siteAccess';
import { geometry, HEIGHT, ROW } from '../../support/viewGeometry';

const text = (value: string) => ({ node: 'text', value });
const list = (item: unknown, on?: unknown) => ({ node: 'list', item, ...(on === undefined ? {} : { on }) });
const copy = (value: string) => [{ type: 'copy', value }];
const records = (count: number) => Array.from({ length: count }, (_, i) => ({ name: `Item ${i}` }));

function show(view: unknown, rows: readonly unknown[], interaction?: ViewInteraction, nowMs = 0) {
  return <View view={view} records={rows} nowMs={nowMs} zone={0} interaction={interaction} />;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.head.querySelector('style[data-test-view-list]')?.remove();
});

const viewport = () => screen.getByTestId('view-list') as HTMLDivElement;
const track = () => viewport().querySelector<HTMLUListElement>(':scope > ul')!;
const items = () => [...track().children] as HTMLLIElement[];
const indexOf = (item: HTMLElement) => Number(item.dataset.viewIndex);
const row = (index: number) => items().find((item) => indexOf(item) === index)!;
const active = () => track().querySelector<HTMLLIElement>(':scope > li[tabindex="0"]')!;
const selected = () => track().querySelector<HTMLLIElement>(':scope > li[aria-current="true"]');
const top = (item: HTMLElement) => parseFloat(item.style.top);
const onScreen = (size: (index: number) => number = () => ROW) => items().filter((item) => {
  const start = top(item);
  return start + size(indexOf(item)) > viewport().scrollTop && start < viewport().scrollTop + viewport().clientHeight;
}).map(indexOf);

function scroll(top: number) {
  viewport().scrollTop = top;
  fireEvent.scroll(viewport());
}

function key(element: HTMLElement, key: string, options: KeyboardEventInit = {}, timeStamp?: number) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options });
  if (timeStamp !== undefined) Object.defineProperty(event, 'timeStamp', { value: timeStamp });
  return fireEvent(element, event);
}

function gestures(selection?: ViewInteraction['selection']) {
  return { enabled: () => true, send: vi.fn<(request: ViewGestureRequest) => void>(), selection };
}

function installViewStyles() {
  const style = document.createElement('style');
  style.dataset.testViewList = '';
  style.textContent = readFileSync(resolve(import.meta.dirname, '../../../src/renderers/view/view.css'), 'utf8');
  document.head.append(style);
  return style.sheet!;
}

it('keeps a bounded DOM and the correct visible indices at three stops across 5,000 public View records', () => {
  const layout = geometry();
  const styles = installViewStyles();
  const { unmount } = render(show(list(text('/name')), records(5000)));
  expect(viewport().firstElementChild).toBe(screen.getByRole('list'));
  expect(getComputedStyle(viewport()).overflow).toBe('auto');
  const scrollRule = [...styles.cssRules].find((rule): rule is CSSStyleRule =>
    rule instanceof CSSStyleRule && rule.selectorText === '.combine-view__list-scroll');
  expect(scrollRule?.style.getPropertyValue('max-block-size')).toBe('min(24rem, 50vh)');
  expect(getComputedStyle(track()).position).toBe('relative');
  expect(getComputedStyle(track()).listStyle).toBe('none');
  expect(track().style.height).toBe(`${5000 * ROW}px`);
  expect(getComputedStyle(row(0)).position).toBe('absolute');
  expect(getComputedStyle(row(0)).minBlockSize).toBe('28px');
  expect(getComputedStyle(row(0)).boxSizing).toBe('border-box');

  const first = row(1);
  let middle: HTMLElement | undefined;
  for (const start of [0, 2500, 4996]) {
    scroll(start * ROW);
    layout.notify();
    expect(onScreen()).toEqual([start, start + 1, start + 2, start + 3]);
    expect(items().length).toBeLessThanOrEqual(26);
    expect(items().every((item) => item.localName === 'li')).toBe(true);
    expect(row(start).textContent).toBe(`Item ${start}`);
    expect(row(start).getAttribute('aria-posinset')).toBe(String(start + 1));
    expect(row(start).getAttribute('aria-setsize')).toBe('5000');
    if (start === 2500) {
      middle = row(start);
      expect(first.isConnected).toBe(false);
    }
  }
  expect(middle?.isConnected).toBe(false);
  expect(row(4999).textContent).toBe('Item 4999');
  expect(active()).toBe(row(0));
  expect([...layout.observers.values()][0]?.size).toBe(items().length + 1);
  unmount();
  expect(layout.disconnect).toHaveBeenCalledOnce();
  expect(layout.observers.size).toBe(0);
});

const untitledSection = { node: 'section', title: '', collapsible: false };

it.each([
  { name: 'viewport', wrappers: [] },
  { name: 'row', wrappers: [{ node: 'row' }] },
  { name: 'stack', wrappers: [{ node: 'stack' }] },
  { name: 'section', wrappers: [untitledSection] },
  { name: 'chain of wrappers', wrappers: [untitledSection, { node: 'row' }, { node: 'stack' }, untitledSection] },
])('sizes a list-bearing $name at every horizontal View row boundary', ({ wrappers }) => {
  installViewStyles();
  const wrapped = wrappers.reduceRight<unknown>((child, wrapper) => ({ ...wrapper, children: [child] }), list(text('/name')));
  const { container } = render(show({
    node: 'row', children: [text('Label'), { node: 'stack', children: [text('Aside')] }, wrapped],
  }, records(2)));
  const outer = container.firstElementChild!;
  expect(outer.children).toHaveLength(3);
  for (const [index, label] of ['Label', 'Aside'].entries()) {
    const sibling = outer.children[index]!;
    expect(sibling.textContent).toBe(label);
    expect(getComputedStyle(sibling)).toMatchObject({ flexGrow: '0', flexBasis: 'auto' });
  }
  expect(getComputedStyle(row(0)).position).toBe('absolute');

  // jsdom has no layout engine. Check the applied flex sizing, not a stubbed viewport width.
  let boundaries = 0;
  for (let child: HTMLElement = viewport(); child !== outer; child = child.parentElement!) {
    const parent = child.parentElement!;
    if (!parent.classList.contains('combine-view__row')) continue;
    boundaries++;
    expect(getComputedStyle(parent)).toMatchObject({ display: 'flex', flexDirection: 'row' });
    const style = getComputedStyle(child);
    expect(style.flexBasis).toBe('100%');
    expect(style.flexGrow).toBe('1');
    expect(style.flexShrink).toBe('1');
    expect(style.minInlineSize).toBe('0px');
  }
  expect(boundaries).toBe(1 + wrappers.filter(({ node }) => node === 'row').length);
});

it('keeps a distant keyboard destination in view through measurement until the user scrolls', () => {
  const destination = 2500;
  let destinationHeight = 56;
  const size = (index: number) => index === destination ? destinationHeight
    : index >= destination - 20 && index < destination ? 56 : ROW;
  const layout = geometry({ size });
  const data = records(5000).map((entry, id) => ({ id, name: id === destination ? 'Jump' : entry.name }));
  const interaction = gestures({ pointer: '/id', held: 0, canClear: () => true });
  render(show(list(text('/name')), data, interaction));
  act(() => active().focus());
  expect(row(destination)).toBeUndefined();
  expect(selected()).toBe(row(0));
  expect(key(active(), 'j')).toBe(false);

  const target = row(destination);
  const expectRevealed = () => {
    const bounds = viewport().getBoundingClientRect();
    const box = target.getBoundingClientRect();
    expect(box.top).toBeGreaterThanOrEqual(bounds.top);
    expect(box.bottom).toBeLessThanOrEqual(bounds.bottom);
    expect(document.activeElement).toBe(target);
    expect(active()).toBe(target);
    expect(target.hasAttribute('aria-current')).toBe(false);
    expect(items().length).toBeLessThanOrEqual(26);
  };
  layout.notify();
  expectRevealed();

  fireEvent.scroll(viewport()); // Delivery of the scroll event from our own reveal.
  destinationHeight = 84;
  layout.notify();
  expectRevealed();

  scroll(0);
  destinationHeight = 112;
  layout.notify();
  expect(viewport().scrollTop).toBe(0);
  expect(target.getBoundingClientRect().top).toBeGreaterThan(viewport().getBoundingClientRect().bottom);
  expect(document.activeElement).toBe(target);
  expect(active()).toBe(target);
  expect(selected()).toBe(row(0));
  expect(items().length).toBeLessThanOrEqual(26);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('measures alternating border boxes, anchors past a disclosure resize and pins a focused link', () => {
  let collapsed = false;
  const size = (index: number) => index === 3 && collapsed ? 28 : index % 2 ? 56 : 28;
  const layout = geometry({ size });
  const entries = records(80).map((entry, index) => ({ ...entry, url: `https://example.test/${index}` }));
  const view = list({ node: 'section', title: '/name', children: [{ node: 'link', label: 'Details', url: '/url' }] });
  const interaction = gestures();
  render(show(view, entries, interaction));
  expect(top(row(3))).toBe(112);
  expect(top(row(4))).toBe(168);
  expect(onScreen(size)).toEqual([0, 1, 2]);
  scroll(168);
  const anchored = row(4);
  const target = within(row(3)).getByText('Item 3');
  expect(target.parentElement?.hasAttribute('open')).toBe(true);
  fireEvent.click(target);
  expect(target.parentElement?.hasAttribute('open')).toBe(false);
  collapsed = true;
  layout.notify();
  expect(row(4)).toBe(anchored);
  expect(viewport().scrollTop).toBe(140);
  expect(top(anchored)).toBe(viewport().scrollTop);

  act(() => anchored.focus());
  key(anchored, 'PageDown');
  expect(document.activeElement).toBe(row(7));
  key(row(7), 'PageUp');
  expect(document.activeElement).toBe(anchored);

  const link = within(anchored).getByRole('link', { name: 'Details' });
  act(() => link.focus());
  scroll(1400);
  layout.notify();
  expect(active()).toBe(anchored);
  expect(document.activeElement).toBe(link);
  expect(onScreen(size)[0]).toBeGreaterThan(20);
  expect(items().length).toBeLessThanOrEqual(26);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('invalidates retired heights on width and template changes but retains geometry for equal action-only redraws', () => {
  let narrow = false;
  let earlyBox = 56;
  const layout = geometry({ size: (index) => index === 2 ? earlyBox : narrow ? 56 : 28 });
  const data = records(80).map((entry) => ({ ...entry, action: 'old' }));
  const view = list(text('/name'), { click: copy('/action') });
  const interaction = gestures();
  const { rerender } = render(show(view, data, interaction));
  expect(top(row(3))).toBe(112);
  expect(track().style.height).toBe(`${81 * ROW}px`);
  const early = row(2);
  scroll(42 * ROW);
  expect(early.isConnected).toBe(false);
  earlyBox = 0;
  rerender(show(view, data.map((entry) => ({ ...entry, action: 'new' })), interaction, 60_000));
  expect(track().style.height).toBe(`${81 * ROW}px`);

  narrow = true;
  layout.dimensions.width = 320;
  layout.notify();
  expect(onScreen(() => 56)[0]).toBe(41);
  scroll(0);
  expect(top(row(3))).toBe(140); // Zero measurement falls back to 28, not the old 56px box.
  expect(early.isConnected).toBe(false);
  expect(row(2)).not.toBe(early);

  // The previously measured middle has retired. A visually different template must not reuse it.
  narrow = false;
  rerender(show(list({ node: 'badge', value: '/name' }), data, interaction));
  expect(track().style.height).toBe(`${80 * ROW}px`);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('uses estimates without an observer, clamps reduced data, and keeps just one extra active row', () => {
  const layout = geometry({ observe: false, height: 0, size: () => 56 });
  const view = list(text('/name'));
  const { rerender } = render(show(view, records(60)));
  expect(items()).toHaveLength(40);
  act(() => active().focus());
  key(active(), 'PageDown');
  expect(document.activeElement).toBe(row(10));
  key(active(), 'End');
  expect(active()).toBe(row(59));
  expect(items()).toHaveLength(41);
  expect(track().style.height).toBe(`${60 * ROW}px`);
  expect(document.activeElement).toBe(row(59));

  layout.dimensions.height = HEIGHT;
  scroll(10 * ROW);
  expect(onScreen()).toEqual([10, 11, 12, 13]);
  expect(active()).toBe(row(59));
  expect(items().length).toBeLessThanOrEqual(26);
  rerender(show(view, records(5)));
  expect(indexOf(active())).toBe(4);
  expect(document.activeElement).toBe(active());
  expect(track().style.height).toBe(`${5 * ROW}px`);
  expect(layout.observers.size).toBe(0);
});

it('roves all six movement keys and searches only first displayed text with prefix, wrap and reset', () => {
  geometry({ observe: false });
  const interaction = gestures();
  const view = list({ node: 'row', children: [
    { node: 'badge', value: '/badge' },
    { node: 'list', items: '/nested', item: text('/text') },
    text('/name'), text('/secondary'),
  ] }, { key: { 'Ctrl+ArrowDown': copy('authored'), q: copy('exact key') } });
  const names = ['Almond', 'Beta', 'Beacon', 'Bison', 'Echo', 'Quartz', 'Zulu', 'Alpine', 'Iris', 'Plum'];
  const records = names.map((name) => ({
    name, badge: 'x', secondary: 'y', nested: [{ text: 'n' }],
  }));
  const { rerender } = render(show(view, records, interaction));
  // Use the outer viewport: the nested list's first text is not part of the search.
  const outer = screen.getAllByTestId('view-list')[0]!;
  const current = () => outer.querySelector<HTMLLIElement>(':scope > ul > li[tabindex="0"]')!;
  const expectIndex = (index: number) => {
    expect(indexOf(current())).toBe(index);
    expect(document.activeElement).toBe(current());
    expect(outer.querySelectorAll(':scope > ul > li[tabindex="0"]')).toHaveLength(1);
  };
  act(() => current().focus());
  for (const [press, index, scrollTop] of [
    ['ArrowDown', 1, 0], ['ArrowUp', 0, 0], ['PageDown', 4, 28],
    ['PageUp', 0, 0], ['End', 9, 168], ['Home', 0, 0],
  ] as const) {
    expect(key(current(), press, { repeat: press === 'ArrowDown' })).toBe(false);
    expectIndex(index);
    expect(outer.scrollTop).toBe(scrollTop);
  }
  key(current(), 'ArrowDown', { ctrlKey: true });
  expectIndex(0);
  expect(key(current(), 'b', {}, 0)).toBe(false);
  expectIndex(1);
  expect(key(current(), 'E', { shiftKey: true }, 100)).toBe(false);
  expectIndex(2);
  expect(key(current(), 'b', {}, 200)).toBe(false); // No "beb"; retry "b" alone.
  expectIndex(3);
  key(current(), 'End');
  expect(key(current(), 'a', {}, 300)).toBe(false);
  expectIndex(0);
  expect(key(current(), 'p', {}, 900)).toBe(false); // "ap" expired.
  expectIndex(9);
  for (const character of ['x', 'y', 'n']) expect(key(current(), character, {}, 1550)).toBe(true);
  expect(key(current(), 'z', { repeat: true })).toBe(true);
  expect(key(current(), 'z', { isComposing: true })).toBe(true);
  expect(key(current(), 'z', { altKey: true })).toBe(true);
  expect(key(current(), 'q', {}, 1700)).toBe(false);
  expectIndex(9);
  expect(interaction.send.mock.calls.map(([{ trigger }]) => trigger)).toEqual([
    { kind: 'key', key: 'Ctrl+ArrowDown' }, { kind: 'key', key: 'q' },
  ]);
  key(current(), 'b', {}, 2200);
  expectIndex(1);
  rerender(show(view, [...records], interaction));
  key(current(), 'e', {}, 2250);
  expectIndex(4);
  expect(outer.scrollTop).toBe(ROW);
});

it('falls through unclaimed descendant keys without taking native or plain row keys', () => {
  const interaction = gestures({ pointer: '/id', canClear: () => true });
  const view = list({ node: 'stack', children: [
    { ...text('/name'), on: { key: { x: copy('child'), Enter: copy('child Enter') } } },
    { node: 'section', title: 'Disclosure', children: [text('Details')] },
    { node: 'link', label: 'Link', url: '/url' },
    { ...list(text('/name')), items: '/nested' },
  ] }, { click: copy('activate'), key: {
    x: copy('wrong owner'), y: copy('item'), 'Ctrl+ArrowDown': copy('modified'),
    ArrowDown: copy('wrong navigation'), Enter: copy('wrong activation'), Escape: copy('wrong clear'),
  } });
  render(show(view, [
    { name: 'Alpha', url: '#details', nested: [{ name: 'Nested' }] },
    { name: 'Beta', url: '#details', nested: [{ name: 'Nested' }] },
  ], interaction));
  const outer = screen.getAllByTestId('view-list')[0]!;
  const [first, second] = outer.querySelectorAll<HTMLLIElement>(':scope > ul > li');
  const piece = within(first!).getByText('Alpha');
  act(() => piece.focus());
  expect(document.activeElement).toBe(piece);
  expect(key(piece, 'x')).toBe(false);
  expect(key(piece, 'y')).toBe(false);
  expect(key(piece, 'ArrowDown', { ctrlKey: true })).toBe(false);
  expect(key(piece, 'Enter')).toBe(false);
  for (const unclaimed of ['ArrowDown', 'Escape', 'b']) expect(key(piece, unclaimed)).toBe(true);
  expect(document.activeElement).toBe(piece);
  for (const child of [
    within(first!).getByText('Disclosure'),
    within(first!).getByRole('link'),
    within(first!).getByText('Nested').closest('li')!,
  ]) {
    act(() => child.focus());
    expect(document.activeElement).toBe(child);
    expect(key(child, 'y')).toBe(true);
  }
  act(() => first!.focus());
  expect(key(first!, 'ArrowDown')).toBe(false);
  expect(document.activeElement).toBe(second);
  expect(key(second!, 'Enter')).toBe(false);
  expect(key(second!, 'Escape')).toBe(false);
  const action = (key: string, value: string) => ({ kind: 'actions', trigger: { kind: 'key', key }, actions: copy(value) });
  expect(interaction.send.mock.calls.map(([request]) => request)).toEqual([
    action('x', 'child'), action('y', 'item'), action('Ctrl+ArrowDown', 'modified'),
    action('Enter', 'child Enter'), action('Enter', 'activate'),
    { kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } },
  ]);
});

it('keeps item provenance and nearest link/collection ownership on same-label updates', () => {
  const interaction = gestures({ pointer: '/ref', canClear: () => true });
  const view = { node: 'stack', on: { click: copy('outer') }, children: [list({
    node: 'row', children: [
      text('/name'),
      { node: 'link', label: 'Read', url: '/url' },
      { ...list(text('/name')), items: '/nested' },
    ],
  }, {
    click: copy('/name'), double_click: copy('double'), context_menu: copy('menu'),
    key: { Enter: copy('wrong'), Escape: copy('wrong'), 'Ctrl+Shift+x': copy('modified') },
  })] };
  const entries = [
    { name: 'One', url: 'https://example.test/one', nested: [{ name: 'Nested' }] },
    { name: 'Two', url: 'https://example.test/two' },
  ];
  const { rerender } = render(show(view, entries, interaction));
  const outer = screen.getAllByTestId('view-list')[0]!;
  const first = outer.querySelector<HTMLLIElement>(':scope > ul > li')!;
  const link = within(first).getByRole('link', { name: 'Read' });
  expect(fireEvent.click(first, { ctrlKey: true })).toBe(false);
  expect(document.activeElement).toBe(first);
  fireEvent.doubleClick(first);
  fireEvent.contextMenu(first);
  key(first, 'X', { ctrlKey: true, shiftKey: true, code: 'KeyQ' });
  key(first, 'Enter');
  key(first, 'Escape');
  fireEvent.click(within(first).getByText('Nested'));
  const nested = within(first).getByText('Nested').closest('li')!;
  expect(document.activeElement).toBe(nested);
  act(() => link.focus());
  expect(first.tabIndex).toBe(0);
  expect(fireEvent.click(link)).toBe(false);
  expect(key(link, 'Enter')).toBe(false);
  fireEvent.doubleClick(link);
  fireEvent.contextMenu(link);
  fireEvent.click(link, { button: 1 });
  key(link, 'Enter', { repeat: true });
  key(link, 'Enter', { isComposing: true });
  key(link, 'Enter', { metaKey: true });

  const url = 'https://example.test/new';
  rerender(show(view, [{ ...entries[0], url }, entries[1]], interaction));
  expect(within(first).getByRole('link', { name: 'Read' })).toBe(link);
  expect(document.activeElement).toBe(link);
  fireEvent.click(link);
  key(link, 'Enter');
  fireEvent.click(within(outer.querySelectorAll(':scope > ul > li')[1] as HTMLElement).getByRole('link'));
  const request = (trigger: unknown, actions: unknown) => ({ kind: 'actions', trigger, actions });
  expect(interaction.send.mock.calls.map(([request]) => request)).toEqual([
    request({ kind: 'click' }, copy('One')),
    request({ kind: 'double_click' }, copy('double')),
    request({ kind: 'context_menu' }, copy('menu')),
    request({ kind: 'key', key: 'Ctrl+Shift+x' }, copy('modified')),
    request({ kind: 'key', key: 'Enter' }, copy('One')),
    { kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } },
    request({ kind: 'click' }, [{ type: 'open_url', url: entries[0]!.url }]),
    request({ kind: 'key', key: 'Enter' }, [{ type: 'open_url', url: entries[0]!.url }]),
    request({ kind: 'click' }, [{ type: 'open_url', url }]),
    request({ kind: 'key', key: 'Enter' }, [{ type: 'open_url', url }]),
    request({ kind: 'click' }, [{ type: 'open_url', url: entries[1]!.url }]),
  ]);
});

it('keeps the clicked row focused and the first match visible for synchronous and deferred intake', () => {
  geometry({ observe: false });
  const firstSync = 15;
  const firstDeferred = 30;
  const lastDeferred = 80;
  const lastSync = 99;
  const view = list(text('/name'), { click: [{ type: 'select', value: '/ref' }] });
  const data = records(100).map((entry, index) => ({
    ...entry,
    ref: index === firstSync || index === lastSync ? 'sync'
      : index === firstDeferred || index === lastDeferred ? 'deferred' : null,
  }));
  const intakeCalls = vi.fn<(candidate: unknown) => void>();
  let publishDeferred: (() => void) | undefined;

  function Owner({ selectable = true }: { selectable?: boolean }) {
    const [held, setHeld] = useState<'sync' | 'deferred'>();
    const dispatcher = createViewActionDispatcher(() => ({
      records: data,
      selection: {
        key: 'item',
        intake(candidate) {
          intakeCalls(candidate);
          if (candidate === 'sync') flushSync(() => setHeld(candidate));
          else if (candidate === 'deferred') publishDeferred = () => setHeld(candidate);
          else return 'refused';
          return 'accepted';
        },
      },
    }));
    return show(selectable ? view : list(text('/name')), data, {
      enabled: () => true,
      selection: { pointer: '/ref', held, canClear: () => false },
      send(request) {
        if (request.kind === 'actions') dispatcher.dispatch(request.trigger, request.actions);
      },
    });
  }

  function expectReveal(first: number, clicked: HTMLLIElement) {
    expect(onScreen()).toContain(first);
    expect(within(track()).getAllByRole('listitem', { current: true })).toEqual([row(first)]);
    expect(items().filter((item) => item.tabIndex === 0)).toEqual([clicked]);
    expect(document.activeElement).toBe(clicked);
    expect(items().length).toBeLessThanOrEqual(HEIGHT / ROW + 20 + 1);
  }

  const { rerender } = render(<Owner />);
  const initial = row(0);
  scroll((data.length - HEIGHT / ROW) * ROW);
  const sync = row(lastSync);
  expect(onScreen()).toContain(lastSync);
  expect(active()).toBe(initial);
  expect(sync.tabIndex).toBe(-1);
  expect(intakeCalls).not.toHaveBeenCalled();
  expect(fireEvent.click(sync)).toBe(false);
  expectReveal(firstSync, sync);
  expect(initial.isConnected).toBe(false);
  expect(intakeCalls).toHaveBeenCalledExactlyOnceWith('sync');

  const first = row(firstSync);
  expect(fireEvent.click(first)).toBe(false);
  expectReveal(firstSync, first);
  expect(intakeCalls.mock.calls).toEqual([['sync'], ['sync']]);

  scroll(lastDeferred * ROW);
  const deferred = row(lastDeferred);
  expect(fireEvent.click(deferred)).toBe(false);
  expect(onScreen()).toContain(lastDeferred);
  expect(active()).toBe(deferred);
  expect(document.activeElement).toBe(deferred);
  expect(selected()).toBeNull();
  expect(intakeCalls.mock.calls).toEqual([['sync'], ['sync'], ['deferred']]);
  act(() => publishDeferred!());
  expectReveal(firstDeferred, deferred);
  expect(intakeCalls).toHaveBeenCalledTimes(3);

  rerender(<Owner selectable={false} />);
  act(() => deferred.blur());
  expect(active()).toBe(deferred);
  expect(onScreen()).not.toContain(lastDeferred);
  expect(fireEvent.click(deferred)).toBe(true);
  expect(onScreen()).toContain(lastDeferred);
  expect(active()).toBe(deferred);
  expect(document.activeElement).toBe(deferred);
  expect(intakeCalls).toHaveBeenCalledTimes(3);
});

it('reveals the first held structural match on replacement/append, independently of a focused descendant', () => {
  geometry({ observe: false });
  const view = list({
    node: 'row', children: [text('/name'), { node: 'link', label: 'Read', url: '/url' }],
  }, { click: [{ type: 'select', value: '/candidate' }], key: { Escape: copy('wrong') } });
  const data = records(80).map(({ name }, index) => ({
    name, url: 'https://example.test/', ref: { id: index, tags: [false, 0] }, candidate: index,
  }));
  const interaction = gestures({ pointer: '/ref', canClear: () => false });
  const { rerender } = render(show(view, data, interaction));
  const link = within(row(1)).getByRole('link');
  const owner = row(1);
  act(() => link.focus());
  expect(active()).toBe(owner);
  fireEvent.click(row(0));
  expect(interaction.send).toHaveBeenLastCalledWith({
    kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'select', value: '/0/candidate' }],
  });
  expect(selected()).toBeNull();
  expect(key(row(0), 'Escape')).toBe(true);
  act(() => link.focus());
  const held = { tags: [false, 0], id: 55 };
  const updated = { ...interaction, selection: { pointer: '/ref', held, canClear: () => true } };
  const duplicate = { ...data[70]!, ref: data[55]!.ref };
  const more = data.map((item, index) => index === 70 ? duplicate : item);
  rerender(show(view, more, updated));
  expect(indexOf(selected()!)).toBe(55);
  expect(onScreen()).toContain(55);
  expect(viewport().scrollTop).toBe((55 - 3) * ROW);
  expect(document.activeElement).toBe(link);
  expect(active()).toBe(owner);
  expect(interaction.send).toHaveBeenCalledOnce();

  scroll(0);
  rerender(show(view, more, updated, 60_000));
  expect(viewport().scrollTop).toBe(0);
  expect(document.activeElement).toBe(link);
  const noMatch = data.slice(0, 40);
  rerender(show(view, noMatch, updated));
  expect(selected()).toBeNull();
  rerender(show(view, [...noMatch, duplicate], updated));
  expect(indexOf(selected()!)).toBe(40);
  expect(onScreen()).toContain(40);
  expect(document.activeElement).toBe(link);
  expect(interaction.send).toHaveBeenCalledOnce();
  key(owner, 'Escape');
  expect(interaction.send).toHaveBeenLastCalledWith({ kind: 'clear_selection', trigger: { kind: 'key', key: 'Escape' } });
  expect(indexOf(selected()!)).toBe(40);
  rerender(show(view, [...noMatch, duplicate], interaction));
  expect(selected()).toBeNull();
  expect(document.activeElement).toBe(link);
});

it('re-reveals held selection on same-key committed data, not equivalent clock work or scrolling', () => {
  const layout = geometry();
  const view = list({ node: 'row', children: [
    text('/name'), { node: 'link', label: 'Read', url: '/url' },
  ] }, { click: copy('/detail') });
  const data = records(80).map((entry, id) => ({ ...entry, id, url: '#details', detail: 'old' }));
  const interaction = gestures({ pointer: '/id', held: 55, canClear: () => true });
  const { rerender } = render(show(view, data, interaction));
  const host = viewport();
  const owner = row(0);
  const link = within(owner).getByRole('link');
  act(() => link.focus());
  expect(indexOf(selected()!)).toBe(55);
  expect(onScreen()).toContain(55);

  scroll(0);
  layout.notify();
  expect(host.scrollTop).toBe(0);
  expect(selected()).toBeNull();
  rerender(show(view, data, interaction, 60_000));
  expect(host.scrollTop).toBe(0);
  const equivalent = data.map((entry) => ({ ...entry }));
  rerender(show(view, equivalent, interaction, 120_000));
  expect(host.scrollTop).toBe(0);

  const refreshed = equivalent.map((entry) => entry.id === 55 ? { ...entry, detail: 'new' } : entry);
  rerender(show(view, refreshed, interaction, 120_000));
  expect(viewport()).toBe(host);
  expect(host.scrollTop).toBe((55 - 3) * ROW);
  expect(selected()).toBe(row(55));
  expect(onScreen()).toContain(55);
  expect(document.activeElement).toBe(link);
  expect(active()).toBe(owner);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('reordered_nested_held_object_keys_neither_change_the_match_nor_trigger_reveal', () => {
  geometry({ observe: false });
  const view = list(text('/name'), { click: [{ type: 'select', value: '/ref' }] });
  const data = records(80).map((entry, id) => ({
    ...entry, ref: { id, nested: { a: [false, 0], b: 'x' } },
  }));
  const interaction = gestures({
    pointer: '/ref', held: { nested: { b: 'x', a: [false, 0] }, id: 55 }, canClear: () => true,
  });
  const { rerender } = render(show(view, data, interaction));
  expect(indexOf(selected()!)).toBe(55);
  scroll(0);
  rerender(show(view, data, {
    ...interaction, selection: {
      pointer: '/ref', held: { id: 55, nested: { a: [false, 0], b: 'x' } }, canClear: () => true,
    },
  }));
  expect(viewport().scrollTop).toBe(0);
  expect(interaction.send).not.toHaveBeenCalled();
});

it('reveals a remeasured selection only when it was in view, without moving active focus', () => {
  let chosenHeight = ROW;
  const size = (index: number) => index === 8 ? chosenHeight : ROW;
  const layout = geometry({ size });
  const data = records(60).map((entry, id) => ({ ...entry, id }));
  const interaction = gestures({ pointer: '/id', held: 8, canClear: () => true });
  render(show(list(text('/name')), data, interaction));
  const focus = row(0);
  act(() => focus.focus());
  expect(viewport().scrollTop).toBe(5 * ROW);
  expect(selected()).toBe(row(8));

  chosenHeight = 2 * ROW;
  layout.notify();
  expect(viewport().scrollTop).toBe(6 * ROW);
  expect(onScreen(size)).toContain(8);
  expect(document.activeElement).toBe(focus);
  expect(active()).toBe(focus);

  scroll(0);
  chosenHeight = 3 * ROW;
  layout.notify();
  expect(viewport().scrollTop).toBe(0);
  expect(selected()).toBe(row(8));
  expect(document.activeElement).toBe(focus);
  expect(interaction.send).not.toHaveBeenCalled();
});

const named = (...numbers: number[]) => numbers.map((n) => ({ name: `Item ${n}` }));
const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => from + i);
const rowNamed = (name: string) => items().find((item) => item.textContent === name);
const offsetOf = (name: string) => top(rowNamed(name)!) - viewport().scrollTop;
const holding = (held: string): ViewInteraction['selection'] => ({ pointer: '/name', held, canClear: () => true });

/** A list that each new draw replaces, as a panel does, with rows taller than their estimate. */
function replaceable(first: readonly number[], held?: string, {
  size = () => 40, on, detailRows = false,
}: { size?: (index: number) => number; on?: unknown; detailRows?: boolean } = {}) {
  const sizes = geometry({ size });
  let rows = named();
  const sites = panelSites().view((at) => rows[Number(at.slice(1))]?.name ?? null);
  let draws = 0;
  const interaction = { ...gestures(held === undefined ? undefined : holding(held)), detailRows };
  const drawn = (numbers: readonly number[], selection = interaction.selection, key = draws) => {
    rows = named(...numbers);
    return (
      <>
        <button type="button">Elsewhere</button>
        <View key={key} view={list(text('/name'), on)} records={rows} nowMs={0} zone={0}
          interaction={{ ...interaction, selection }} sites={sites} />
      </>
    );
  };
  const view = render(drawn(first));
  return {
    measure: sizes.notify,
    send: interaction.send,
    replace(numbers: readonly number[]) {
      draws += 1;
      view.rerender(drawn(numbers));
    },
    /** The same draw with other records or another held selection. */
    update: (numbers: readonly number[], selection?: ViewInteraction['selection']) =>
      view.rerender(drawn(numbers, selection ?? interaction.selection)),
  };
}

/** Scrolls so that the named row starts 10 px above the viewport. */
function readFrom(name: string) {
  for (let guard = 0; guard < 5 && (rowNamed(name) === undefined || offsetOf(name) !== -10); guard += 1) {
    scroll(rowNamed(name) === undefined ? Number(name.slice(5)) * 40 : top(rowNamed(name)!) + 10);
  }
  expect(offsetOf(name)).toBe(-10);
}

it('keeps the reading position across a replacement', () => {
  const site = replaceable(range(0, 100), 'Item 2');
  readFrom('Item 40');
  const elsewhere = screen.getByRole('button', { name: 'Elsewhere' });
  elsewhere.focus();

  site.replace([...range(200, 230), ...range(0, 100)]);

  expect(offsetOf('Item 40')).toBe(-10);
  expect(rowNamed('Item 2')).toBeUndefined();
  expect(document.activeElement).toBe(elsewhere);
});

it('keeps the reading position across two replacements with no user action', () => {
  const site = replaceable(range(0, 100), 'Item 2');
  readFrom('Item 40');

  site.replace(range(0, 100).filter((n) => n !== 40));
  expect(offsetOf('Item 41')).toBe(-10);

  site.replace([...range(200, 210), ...range(0, 100).filter((n) => n !== 40), 40]);
  expect(offsetOf('Item 41')).toBe(-10);
  expect(rowNamed('Item 40')).toBeUndefined();
});

it('anchors on the selected row when it was in view', () => {
  const site = replaceable(range(0, 100), 'Item 41');
  scroll(40 * 40);
  const offset = offsetOf('Item 41');

  site.replace([...range(0, 41), ...range(200, 205), ...range(41, 100)]);

  expect(offsetOf('Item 41')).toBe(offset);
});

it('lets a scroll after a replacement stand, and anchors the next one there', () => {
  const site = replaceable(range(0, 100), 'Item 2');
  readFrom('Item 40');
  site.replace([...range(200, 205), ...range(0, 100)]);

  readFrom('Item 60');
  site.update([...range(200, 205), ...range(0, 100)]);
  expect(offsetOf('Item 60')).toBe(-10);

  site.replace(range(0, 100));
  expect(offsetOf('Item 60')).toBe(-10);
});

it('reveals a newly held row after a replacement', () => {
  const site = replaceable(range(0, 100), 'Item 2');
  readFrom('Item 40');
  site.replace([...range(200, 205), ...range(0, 100)]);

  site.update([...range(200, 205), ...range(0, 100)], holding('Item 80'));

  expect(rowNamed('Item 80')?.getAttribute('aria-current')).toBe('true');
  expect(offsetOf('Item 80')).toBeGreaterThanOrEqual(0);
  expect(offsetOf('Item 80') + 40).toBeLessThanOrEqual(HEIGHT);
});

it('reveals the held row again when the records change in place after a replacement', () => {
  const site = replaceable(range(0, 100), 'Item 2');
  readFrom('Item 40');
  site.replace(range(0, 100));
  expect(rowNamed('Item 2')).toBeUndefined();

  site.update(range(0, 101));

  expect(offsetOf('Item 2')).toBeGreaterThanOrEqual(0);
});

it('starts at the top and reveals as before when no row survives a replacement', () => {
  const site = replaceable(range(0, 100), 'Item 250');
  readFrom('Item 40');

  site.replace(range(200, 300));

  expect(offsetOf('Item 250')).toBeGreaterThanOrEqual(0);
  expect(offsetOf('Item 250') + 40).toBeLessThanOrEqual(HEIGHT);
});

it('writes the placed row and its offset while a replacement is too short to put it there', () => {
  const site = replaceable(range(0, 100));
  readFrom('Item 90');

  site.replace(range(0, 92));
  expect(offsetOf('Item 90')).toBe(HEIGHT - 2 * 40);

  site.replace(range(0, 100));
  expect(offsetOf('Item 90')).toBe(-10);
});

// Both moves land on a row already wholly in view, so nothing scrolls: only the move itself can
// end the hold. A row that then grows above the held one tells whether it did.
it.each([
  {
    name: 'a key move',
    moveFrom: () => { key(rowNamed('Item 41')!, 'ArrowDown'); },
    moved: () => { expect(document.activeElement).toBe(rowNamed('Item 42')); },
  },
  {
    name: 'a click that opens the row',
    moveFrom: () => { fireEvent.click(rowNamed('Item 42')!); },
    moved: (send: ReturnType<typeof replaceable>['send']) => { expect(send).toHaveBeenCalledOnce(); },
  },
])('stops holding the placed row after $name', ({ moveFrom, moved }) => {
  let grown = -1;
  const site = replaceable(range(0, 100), 'Item 41', {
    size: (index) => index === grown ? 42 : 40,
    on: { click: [{ type: 'select', value: '/name' }] },
    detailRows: true,
  });
  readFrom('Item 40');
  site.replace([...range(200, 205), ...range(0, 100)]);
  expect(offsetOf('Item 41')).toBe(30);
  const scrolled = viewport().scrollTop;

  moveFrom();
  moved(site.send);
  expect(viewport().scrollTop).toBe(scrolled);
  grown = indexOf(rowNamed('Item 40')!);
  site.measure();

  // The first visible row stays where it is, as it does with no replacement behind it.
  expect([offsetOf('Item 40'), offsetOf('Item 41')]).toEqual([-10, 32]);
});

/** A list drawn and placed before its stored state is known, and a way to bring that state late. */
function drawnBeforeState(held?: string) {
  geometry();
  const rows = named(...range(0, 100));
  const kept = panelSites();
  const keys = (at: string) => rows[Number(at.slice(1))]?.name ?? null;
  const interaction = gestures(held === undefined ? undefined : holding(held));
  const drawn = () => (
    <View view={list(text('/name'))} records={rows} nowMs={0} zone={0} interaction={interaction} sites={kept.view(keys)} />
  );
  const view = render(drawn());
  return (key = 'Item 30', pending: 'more' | null = null) => {
    kept.panel.pending = pending;
    kept.panel.seed({ version: 1, kind: null, sites: { '': { place: { key, index: 30, offset: -10, left: 0 } } } });
    view.rerender(drawn());
  };
}

it('a_placed_list_goes_to_a_place_that_arrives_late', () => {
  const arrive = drawnBeforeState();
  expect(viewport().scrollTop).toBe(0);

  act(() => arrive());

  expect(offsetOf('Item 30')).toBe(-10);
});

it('a_moved_list_ignores_a_place_that_arrives_late', () => {
  const arrive = drawnBeforeState();
  scroll(5 * ROW);

  act(() => arrive());

  expect(viewport().scrollTop).toBe(5 * ROW);
});

it('a_late_place_on_an_unloaded_page_is_waited_for_at_the_top', () => {
  const arrive = drawnBeforeState('Item 50');
  expect(viewport().scrollTop).toBeGreaterThan(0);

  act(() => arrive('Item 300', 'more'));

  expect(viewport().scrollTop).toBe(0);
});

it('a_list_inside_a_list_item_keeps_nothing', () => {
  geometry();
  const kept = panelSites();
  const nested = { node: 'list', item: { node: 'list', items: '/inner', item: text('/name') } };
  const rows = [{ inner: named(...range(0, 30)) }];
  render(<View view={nested} records={rows} nowMs={0} zone={0} sites={kept.view()} />);
  const [outer, inner] = screen.getAllByTestId('view-list');
  for (const scroller of [inner!, outer!]) {
    scroller.scrollTop = 2 * ROW;
    fireEvent.scroll(scroller);
  }

  expect(kept.panel.site(null, '').read()?.moved).toBe(true);
  expect(kept.panel.site(null, '/items/0/item').read()).toBeUndefined();
});

it('comes back to its row when all its rows were gone for a while', () => {
  geometry({ clamp: true });
  const sites = panelSites().view((at) => `k${at}`);
  const draw = (count: number) => (
    <View view={list(text('/name'))} records={records(count)} nowMs={0} zone={0} sites={sites} />
  );
  const { rerender } = render(draw(60));
  scroll(30 * ROW + 10);
  const before = viewport();
  rerender(draw(0));
  viewport().scrollTop = 0;
  rerender(draw(60));
  expect(viewport()).toBe(before);
  expect(top(row(30)) - viewport().scrollTop).toBe(-10);
});
