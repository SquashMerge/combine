import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useLayoutEffect, useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { ThreadSpace } from '../../src/model/panelThreads';
import { type Asked, QuitQuestion } from '../../src/shell/QuitQuestion';
import { DetailCommentStore, type DetailKey } from '../../src/shell/useDetailComments';
import { MemoryPromptPort } from '../support/memoryPromptPort';
import { MemoryQuitPort } from '../support/memoryQuitPort';

const CHOICE = { terminal: 'term-1' as TermId, seen: null, instance: 'core-a' };
const SPACE: ThreadSpace = {
  terminals: [], agents: [{ id: CHOICE.terminal, name: 'Claude' }],
  session: { connectionNumber: '1' as DecimalU64, instance: 'core-a' }, instance: 'core-a', lastAgent: null,
};
const keyOf = (path: string): DetailKey => ({ space: { hostId: 'host-1' as HostId, path }, subject: { id: 'pr/12', label: 'acme/widgets#12' } });
const ALPHA = keyOf('/src/alpha');
const BETA = keyOf('/src/beta');

function mount() {
  const port = new MemoryQuitPort();
  const prompts = new MemoryPromptPort();
  const store = new DetailCommentStore(prompts);
  function Host() {
    const [asked, setAsked] = useState<Asked | null>(null);
    // As a browser does once the page under the question is inert.
    useLayoutEffect(() => { if (asked !== null) screen.getByLabelText('before').blur(); }, [asked]);
    return (
      <>
        {/* Nor does it take the focus meanwhile. */}
        <input aria-label="before" onFocus={(event) => { if (asked !== null) event.currentTarget.blur(); }} />
        <QuitQuestion port={port} store={store} asked={asked} onAsked={setAsked} />
      </>
    );
  }
  render(<Host />);
  return { port, prompts, store };
}
type App = ReturnType<typeof mount>;
const run = (change: () => unknown) => act(async () => { await change(); });
const pick = ({ store }: App, key: DetailKey, start: number, text: string) => run(() => {
  store.pick(key, {
    type: 'diff', path: 'src/a.ts', side: 'new', section: 0, start, end: start, blob: null,
    lines: [{ text: 'a', changed: false, cut: false }], subject: key.subject, lost: false,
  }, 'pointer', false, CHOICE);
  store.write(key, text);
});
const comment = async (app: App, key: DetailKey, start: number) => { await pick(app, key, start, 'Why?'); await run(() => app.store.leave(key)); };
const dialogs = () => screen.queryAllByRole('alertdialog');
const button = (name: string) => screen.getByRole('button', { name });

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it('76: tells the app each count, of every space, with the box and a send that is out', async () => {
  const app = mount();
  expect(app.port.counts).toEqual([]);
  await comment(app, ALPHA, 3);
  await comment(app, BETA, 3);
  await pick(app, BETA, 8, 'Half a thought');
  expect(app.port.counts).toEqual([1, 2, 3]);
  expect(app.store.unsentOn([ALPHA.space.hostId])).toBe(3);
  expect(app.store.unsentOn(['host-2' as HostId])).toBe(0);
  app.prompts.defer();
  await run(() => void app.store.send(BETA, SPACE));
  expect(app.port.counts).toEqual([1, 2, 3]);
  await run(() => app.prompts.resolve('sent'));
  expect(app.port.counts).toEqual([1, 2, 3, 1]);
  await run(() => app.store.discard(ALPHA));
  expect(app.port.counts).toEqual([1, 2, 3, 1, 0]);
});

it('76: has one count on its way at a time, so the last to arrive is the newest, and goes on after a failure', async () => {
  const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const app = mount();
  app.port.held = true;
  for (const line of [3, 5, 8]) await comment(app, ALPHA, line);
  expect(app.port.counts).toEqual([1]);
  app.port.failing = true;
  await run(() => app.port.release());
  expect(app.port.counts).toEqual([1, 3]);
  expect(error).toHaveBeenCalledTimes(2);
  app.port.failing = false;
  await run(() => app.store.discard(ALPHA));
  expect(app.port.counts).toEqual([1, 3, 0]);
});

it('77: asks once for all, answers each request, and only Quit anyway leaves, once', async () => {
  const app = mount();
  await comment(app, ALPHA, 3);
  screen.getByLabelText('before').focus();
  await run(() => app.port.request('quit'));
  await run(() => app.port.request('quit'));
  expect(app.port.answers).toEqual(['shown', 'shown']);
  expect(dialogs()).toHaveLength(1);
  expect(document.activeElement).toBe(button('Keep open'));
  for (const keep of [() => fireEvent.click(button('Keep open')), () => fireEvent.keyDown(document.activeElement!, { key: 'Escape' })]) {
    await run(() => app.port.request('quit'));
    keep();
    expect(dialogs()).toHaveLength(0);
    expect(document.activeElement).toBe(screen.getByLabelText('before'));
  }
  expect(app.store.unsentInAll()).toBe(1);
  expect(app.port.answers).toEqual(['shown', 'shown', 'shown', 'shown']);
  await run(() => app.port.request('quit'));
  await run(() => { for (let i = 0; i < 2; i += 1) fireEvent.click(button('Quit anyway')); });
  expect(app.port.answers.slice(4)).toEqual(['shown', 'leave']);
});

it('77: can be tried again when the app didn’t hear it', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const app = mount();
  await comment(app, ALPHA, 3);
  app.port.failing = true;
  await run(() => app.port.request('quit'));
  await run(() => fireEvent.click(button('Quit anyway')));
  await run(() => fireEvent.click(button('Quit anyway')));
  expect(app.port.answers).toEqual(['shown', 'leave', 'leave']);
  // A reload that never came doesn't take the button away for good.
  app.port.failing = false;
  await run(() => fireEvent.click(button('Quit anyway')));
  await run(() => app.port.request('reload'));
  await run(() => fireEvent.click(button('Reload anyway')));
  expect(app.port.answers.slice(3)).toEqual(['leave', 'shown', 'leave']);
});

it('77: goes away by itself once nothing is unsent, and doesn’t come back with the next comment', async () => {
  const app = mount();
  await run(() => app.port.request('quit'));
  await comment(app, ALPHA, 3);
  expect(dialogs()).toHaveLength(0);
  app.prompts.defer();
  await run(() => void app.store.send(ALPHA, SPACE));
  screen.getByLabelText('before').focus();
  await run(() => app.port.request('quit'));
  expect(dialogs()).toHaveLength(1);
  await run(() => app.prompts.resolve('sent'));
  expect(dialogs()).toHaveLength(0);
  expect(document.activeElement).toBe(screen.getByLabelText('before'));
  await comment(app, ALPHA, 5);
  expect(dialogs()).toHaveLength(0);
  expect(app.port.answers).toEqual(['shown']);
});

it('78: says how many, what goes, and that some may have arrived', async () => {
  const app = mount();
  await comment(app, ALPHA, 3);
  await run(() => app.port.request('quit'));
  expect(screen.getByRole('alertdialog', { name: 'Quit and drop 1 unsent comment?', description: "Comments made in a popup aren't saved." })).toBeTruthy();
  await comment(app, ALPHA, 5);
  await comment(app, BETA, 3);
  await run(() => app.port.request('reload'));
  expect(screen.getByRole('alertdialog', { name: 'Reload and drop 3 unsent comments?' })).toBeTruthy();
  button('Reload anyway');
  app.prompts.fail('lost');
  await run(() => app.store.send(ALPHA, SPACE));
  expect(screen.getByRole('alertdialog', { description: "Comments made in a popup aren't saved. Some may have been sent already." })).toBeTruthy();
});

it('77: lets no key through to the page while it asks', async () => {
  const app = mount();
  await comment(app, ALPHA, 3);
  await run(() => app.port.request('quit'));
  const heard = vi.fn();
  for (const target of [document, window]) target.addEventListener('keydown', heard);
  for (const target of [button('Keep open'), document.body]) fireEvent.keyDown(target, { key: 'k', metaKey: true });
  expect(heard).not.toHaveBeenCalled();
  fireEvent.click(button('Keep open'));
  fireEvent.keyDown(document.body, { key: 'k', metaKey: true });
  expect(heard).toHaveBeenCalledTimes(2);
  for (const target of [document, window]) target.removeEventListener('keydown', heard);
});
