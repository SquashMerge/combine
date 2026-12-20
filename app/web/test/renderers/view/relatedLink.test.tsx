import { act, createEvent, fireEvent, render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { createViewActionDispatcher } from '../../../src/panels/viewActionDispatcher';
import { View } from '../../../src/renderers/view/View';
import type { ViewEvent } from '../../../src/renderers/view/viewEvents';
import type { ViewInteraction } from '../../../src/renderers/view/viewInteraction';

const trusted = vi.hoisted(() => new WeakSet<Event>());
vi.mock(import('../../../src/renderers/view/viewEvents'), async (original) => {
  const events = await original();
  return {
    ...events,
    // jsdom dispatch always produces untrusted events. Only opt in specific test inputs.
    isTrustedViewInput: (event: ViewEvent) => trusted.has(event) || events.isTrustedViewInput(event),
  };
});

const issue = {
  type: 'issue',
  ref: { backend: 'github', site: 'github.com', scope: 'acme/widget', id: '42' },
};
const copy = [{ type: 'copy', value: 'parent' }];
const browserLink = { node: 'link', label: 'Open in browser', url: '/url', optional: true };
const refLink = { node: 'link', label: 'Open issue detail', related_ref: true };
const view = {
  node: 'list',
  items: '/links',
  on: { click: copy, double_click: copy, context_menu: copy, key: { Enter: copy } },
  item: {
    node: 'row',
    children: [browserLink, refLink],
  },
};

function draw(records: readonly unknown[], interaction: ViewInteraction) {
  return <View view={view} records={records} nowMs={0} zone={0} interaction={interaction} />;
}

function userInput(element: HTMLElement, event: Event) {
  trusted.add(event);
  return fireEvent(element, event);
}

it('keyboard/ref uses the original slot once and leaves the browser and parent alone', () => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  render(draw([{ links: [{ url: 'https://example.test/first' }, issue] }], {
    enabled: () => true, send, relatedRef,
  }));
  const ref = screen.getByRole('link', { name: 'Open issue detail' });
  act(() => ref.focus());
  fireEvent.keyDown(ref, { key: 'Enter' });
  expect(relatedRef).not.toHaveBeenCalled();
  expect(userInput(ref, createEvent.keyDown(ref, { key: 'Enter' }))).toBe(false);
  expect(relatedRef.mock.calls).toEqual([[{ locator: { list: 'detail', index: 1 }, element: ref, via: 'enter' }]]);
  expect(send).not.toHaveBeenCalled();
});

it('keyboard/browser and trusted clicks reach only their separate controls', () => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  const url = 'https://example.test/both';
  render(draw([{ links: [{ ...issue, url }] }], { enabled: () => true, send, relatedRef }));
  const browser = screen.getByRole('link', { name: 'Open in browser' });
  const ref = screen.getByRole('link', { name: 'Open issue detail' });
  expect(browser).toBe(screen.getByTestId('view-optional-url'));
  expect(ref).toBe(screen.getByTestId('view-related-ref'));
  expect(browser.hasAttribute('href')).toBe(false);

  fireEvent.click(browser);
  fireEvent.click(ref);
  act(() => browser.focus());
  fireEvent.keyDown(browser, { key: 'Enter' });
  userInput(browser, createEvent.keyDown(browser, { key: 'Enter', repeat: true }));
  userInput(browser, createEvent.keyDown(browser, { key: 'Enter', metaKey: true }));
  userInput(ref, createEvent.keyDown(ref, { key: 'Enter' })); // not the focused control
  userInput(ref, createEvent.dblClick(ref));
  userInput(ref, createEvent.contextMenu(ref));
  expect(send).not.toHaveBeenCalled();
  expect(relatedRef).not.toHaveBeenCalled();

  userInput(browser, createEvent.keyDown(browser, { key: 'Enter' }));
  userInput(browser, createEvent.click(browser));
  expect(send.mock.calls).toEqual([
    [{ kind: 'actions', trigger: { kind: 'key', key: 'Enter' }, actions: [{ type: 'open_url', url }] }],
    [{ kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url }] }],
  ]);
  expect(relatedRef).not.toHaveBeenCalled();
  userInput(ref, createEvent.click(ref));
  expect(document.activeElement).toBe(ref);
  expect(relatedRef.mock.calls).toEqual([[{ locator: { list: 'detail', index: 0 }, element: ref, via: 'click' }]]);
  expect(send).toHaveBeenCalledTimes(2);
});

it('guarded URL uses the existing dispatcher and does not navigate the WebView on refusal', async () => {
  const url = 'file:///not-opened';
  const openUrl = vi.fn().mockRejectedValue(new Error('the host refused this URL'));
  const records = [{ links: [{ ...issue, url }] }];
  const dispatcher = createViewActionDispatcher(() => ({ records, openUrl }));
  const relatedRef = vi.fn();
  render(draw(records, {
    enabled: () => true, relatedRef,
    send: (request) => {
      if (request.kind === 'actions') dispatcher.dispatch(request.trigger, request.actions);
    },
  }));
  const location = window.location.href;
  const browser = screen.getByRole('link', { name: 'Open in browser' });
  await act(async () => {
    expect(userInput(browser, createEvent.click(browser))).toBe(false);
  });
  expect(openUrl.mock.calls).toEqual([[url]]);
  expect(window.location.href).toBe(location);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(relatedRef).not.toHaveBeenCalled();
});

it('missing URL and missing Ref omit only their controls, even with invalid display inputs', () => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  const url = 'https://example.test/url-only';
  const records = [{ links: [
    { ...issue, browser_label: issue.ref, browser_tip: [] },
    { url, detail_label: [], detail_tip: {} },
  ] }];
  const mixed = { ...view, item: { ...view.item, children: [
    { ...browserLink, label: '{/browser_label|Open in browser}', tooltip: '/browser_tip' },
    { ...refLink, label: '{/detail_label|Open issue detail}', tooltip: '/detail_tip' },
  ] } };
  render(<View view={mixed} records={records} nowMs={0} zone={0} interaction={{ enabled: () => true, send, relatedRef }} />);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getAllByRole('link')).toHaveLength(2);
  const browser = screen.getByRole('link', { name: 'Open in browser' });
  const ref = screen.getByRole('link', { name: 'Open issue detail' });
  userInput(browser, createEvent.click(browser));
  userInput(ref, createEvent.click(ref));
  expect(send.mock.calls).toEqual([
    [{ kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url }] }],
  ]);
  expect(relatedRef.mock.calls).toEqual([[{ locator: { list: 'detail', index: 0 }, element: ref, via: 'click' }]]);
});

it('a Ref without a sink is inert', () => {
  const send = vi.fn();
  render(draw([{ links: [issue] }], {
    enabled: () => true, send,
  }));
  const ref = screen.getByRole('link', { name: 'Open issue detail' });
  expect(ref.getAttribute('aria-disabled')).toBe('true');
  expect(ref.hasAttribute('tabindex')).toBe(false);
  userInput(ref, createEvent.click(ref));
  expect(send).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(document.body);
});

it.each([
  ['issue', 'github', 'github.example'],
  ['pull_request', 'github', 'github.example'],
  ['issue', 'linear', 'linear.example'],
  ['check', 'github', 'github.com'],
  ['issue', 'other', 'example.test'],
])('does not activate %s from %s at %s or affect its browser sibling', (type, backend, site) => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  const url = 'https://example.test/both';
  render(draw([{ links: [{ type, ref: { ...issue.ref, backend, site }, url }] }], {
    enabled: () => true, send, relatedRef,
  }));
  const browser = screen.getByTestId('view-optional-url');
  const unsupported = screen.getByTestId('view-related-ref');
  expect(unsupported.getAttribute('aria-disabled')).toBe('true');
  expect(unsupported.hasAttribute('tabindex')).toBe(false);
  act(() => {
    browser.focus();
    unsupported.focus();
  });
  userInput(unsupported, createEvent.click(unsupported));
  userInput(unsupported, createEvent.keyDown(unsupported, { key: 'Enter' }));
  expect(document.activeElement).toBe(browser);
  expect(send).not.toHaveBeenCalled();
  userInput(browser, createEvent.click(browser));
  expect(send.mock.calls).toEqual([
    [{ kind: 'actions', trigger: { kind: 'click' }, actions: [{ type: 'open_url', url }] }],
  ]);
  expect(relatedRef).not.toHaveBeenCalled();
});

it('no draw navigation: drawing, refreshing, hiding and retiring a link cannot dispatch', () => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  const interaction = { enabled: () => true, send, relatedRef };
  const records = [{ links: [{ ...issue, url: 'https://example.test/both' }] }];
  const { rerender } = render(<div>{draw(records, interaction)}</div>);
  const ref = screen.getByTestId('view-related-ref');
  rerender(<div hidden>{draw([{ links: [...records[0]!.links] }], interaction)}</div>);
  userInput(ref, createEvent.click(ref));
  rerender(<div>{draw([], interaction)}</div>);
  expect(ref.isConnected).toBe(false);
  userInput(ref, createEvent.click(ref));
  expect(relatedRef).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
});

it('uses the committed embedded locator after a same-label redraw', () => {
  const send = vi.fn();
  const relatedRef = vi.fn();
  const interaction = { enabled: () => true, send, relatedRef };
  const { rerender } = render(draw([{ links: [issue] }], interaction));
  const ref = screen.getByTestId('view-related-ref');
  act(() => ref.focus());
  rerender(<View
    view={{ ...view, items: '/issue/links' }}
    records={[{ issue: { links: [issue] } }]}
    nowMs={0}
    zone={0}
    interaction={interaction}
  />);
  const embedded = screen.getByTestId('view-related-ref');
  expect(relatedRef).not.toHaveBeenCalled();
  userInput(ref, createEvent.click(ref));
  expect(ref.isConnected).toBe(false);
  expect(relatedRef).not.toHaveBeenCalled();
  userInput(embedded, createEvent.click(embedded));
  expect(relatedRef.mock.calls).toEqual([[{ locator: { list: 'record', index: 0 }, element: embedded, via: 'click' }]]);
  expect(send).not.toHaveBeenCalled();
});
