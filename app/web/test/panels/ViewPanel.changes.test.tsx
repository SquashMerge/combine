import { act, cleanup, fireEvent, screen } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { PanelRequestError, type FileBase, type SettingsListing } from '../../src/model/panels';
import { keepFileChanges, showFileChanges } from '../../src/panels/fileBase';
import { keepMarkdownPlaces } from '../../src/panels/markdownReader';
import { keepTypedBase } from '../../src/panels/panelViewMemory';
import { MAX_CHANGED } from '../../src/panels/textChanges';
import { renderSource } from '../../src/renderers/lazy';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { content, followed, HOST, listed, mountPanel } from '../support/viewPanel';

const LINE = 20;
const VIEW = 100;
let scrollTop = 0;
let hidden = false;

/** Every block is one line high, the ones that are gone too. */
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] });
  scrollTop = 0;
  hidden = false;
  vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => (hidden ? 'hidden' : 'visible'));
  const all = () => [...document.querySelectorAll('.combine-markdown > *')];
  const clamp = (value: number) => Math.max(0, Math.min(value, all().length * LINE - VIEW));
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockImplementation(function (this: Element) {
    return this.isConnected ? VIEW : 0;
  });
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(() => all().length * LINE);
  vi.spyOn(Element.prototype, 'scrollTop', 'get').mockImplementation(() => (scrollTop = clamp(scrollTop)));
  vi.spyOn(Element.prototype, 'scrollTop', 'set').mockImplementation((value) => void (scrollTop = clamp(value)));
  const box = (node: Element) => {
    const at = all().findIndex((block) => block.contains(node));
    const top = node.matches('.view-panel') ? 0 : Math.max(at, 0) * LINE - scrollTop;
    return { top, bottom: top + LINE, height: LINE, left: 0, right: 0, width: 0 } as DOMRect;
  };
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) { return box(this); });
  Range.prototype.getBoundingClientRect = function () { return box(this.startContainer.parentElement!); };
});
beforeAll(async () => { await renderSource('markdown', 'loaded'); });
afterEach(() => {
  cleanup();
  keepFileChanges(HOST, '/work', new Set());
  keepMarkdownPlaces(HOST, '/work', new Set());
  keepTypedBase(HOST, '/work', 'p', null);
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const lines = (...own: string[]) => [...own, ...Array.from({ length: 20 }, (_, i) => `line ${i + 1}`)].join('\n\n');
const settings = (base = ''): SettingsListing => ({ state: 'loaded', reason: null, values: new Map([['git.base', base]]) } as unknown as SettingsListing);
const text = (of: string, base = 'origin/main', path = 'docs/plan.md'): FileBase => ({ path, base, commit: '9c1185a5c5e9', version: { type: 'text', blob: `blob of ${of}`, text: of } });
const same: FileBase = { path: 'docs/plan.md', base: 'origin/main', commit: '9c1185a5c5e9', version: { type: 'same' } };

const pass = async (ms = 0) => {
  for (let i = 0; i < 8; i += 1) await act(() => vi.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};
const turn = async (on: boolean) => {
  act(() => showFileChanges(HOST, '/work', 'p', on));
  await pass();
};
const gone = () => [...document.querySelectorAll('.combine-removed')].map((piece) => piece.textContent);
const details = () => document.querySelector('.changes-details')?.textContent ?? null;
const sentence = () => document.querySelector('.changes-bar > .data-panel-status')?.textContent ?? null;
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const at = (of: string) => [...document.querySelectorAll('.combine-markdown > *')]
  .find((block) => block.textContent === of)!.getBoundingClientRect().top;
const scroll = (to: number) => {
  scrollTop = to;
  document.querySelector('.view-panel')!.dispatchEvent(new Event('scroll'));
};

async function mount(source: string, over: Parameters<typeof mountPanel>[0] = {}) {
  const port = new MemoryPanelPort();
  let [now, revision, path] = [source, 1, 'docs/plan.md'];
  port.autoAnswer(() => content(String(revision), now));
  const panel = mountPanel({ port, render: renderSource, settings: settings(), entry: followed('1'), ...over });
  await pass();
  return {
    port, panel,
    asked: () => port.bases.length,
    answer: async (found: FileBase | PanelRequestError, i = port.bases.length - 1) => {
      if (found instanceof PanelRequestError) port.bases[i]!.reject(found);
      else port.bases[i]!.resolve(found);
      await pass();
    },
    async save(next: string, other = path) {
      [now, revision, path] = [next, revision + 1, other];
      panel.update({ entry: followed(String(revision), other) });
      await pass();
    },
  };
}

describe('380, 18: turned on and off', () => {
  it('keeps the reader’s place, also when the answer comes late', async () => {
    const { answer } = await mount(lines('first'));
    scroll(8 * LINE + 7);
    const before = at('line 8');
    await turn(true);
    expect([gone(), details(), at('line 8')]).toEqual([[], 'Reading…', before]);
    await pass(3_000);
    await answer(text(lines('gone', 'gone too', 'first')));
    expect([gone(), at('line 8')]).toEqual([['gone', 'gone too'], before]);
    expect(details()).toBe('9c1185a · 1 change');
    await turn(false);
    expect([gone(), at('line 8'), details()]).toEqual([[], before, null]);
  });
});

describe('380, 21: only the newest pair', () => {
  it('compares a save made while the host is asked, and asks once more after', async () => {
    const { answer, save, asked } = await mount('one\n\ntwo');
    await turn(true);
    await save('one\n\ntwo\n\nthree');
    await save('one\n\ntwo\n\nthree four');
    expect(asked()).toBe(1);
    await answer(text('zero\n\none\n\ntwo'));
    expect([gone(), details()]).toEqual([['zero'], '9c1185a · 2 changes']);
    expect(asked()).toBe(2);
  });

  it('drops the answers of an earlier base, and says no count of it', async () => {
    const { panel, answer, port } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    panel.update({ settings: settings('v1') });
    await pass();
    expect([details(), button(/^Compared/).textContent]).toEqual(['Reading…', 'Compared with v1']);
    panel.update({ settings: settings('v2') });
    await pass();
    expect(port.bases.map(({ signal }) => signal.aborted)).toEqual([true, true, false]);
    await answer(text('from v1\n\none\n\ntwo', 'v1'), 1);
    expect(gone()).toEqual(['zero']);
    await answer(text('from v2\n\none\n\ntwo', 'v2'));
    expect([gone(), details()]).toEqual([['from v2'], '9c1185a · 1 change']);
  });

  it('counts nothing until both texts are drawn', async () => {
    const drawn = new Map<string, () => void>();
    const render: typeof renderSource = async (renderer, source, max) => {
      await new Promise<void>((done) => { drawn.set(source, done); });
      return renderSource(renderer, source, max);
    };
    const { answer } = await mount('one', { render });
    await turn(true);
    drawn.get('one')!();
    await pass();
    await answer(text('one'));
    expect(details()).toBe('9c1185a · Reading…');
    drawn.get('one')!();
    await pass();
    expect(details()).toBe('9c1185a · No changes');
    await pass(5_000);
    await answer({ ...text('gone\n\none'), commit: 'abcdef0123' });
    expect(details()).toBe('abcdef0 · Reading…');
    drawn.get('gone\n\none')!();
    await pass();
    expect(details()).toBe('abcdef0 · 1 change');
  });

  it('says nothing of a document that isn’t there yet', async () => {
    const render: typeof renderSource = (renderer, source, max) => (source === 'one' ? new Promise(() => {}) : renderSource(renderer, source, max));
    const { answer } = await mount('one', { render });
    await turn(true);
    await answer(text('zero'));
    expect(details()).toBe('9c1185a');
  });

  it('tells an answer for the automatic base from the one before it', async () => {
    const { panel, answer } = await mount('one', { settings: settings('origin/main') });
    await turn(true);
    await answer(text('one'));
    expect(details()).toBe('9c1185a · No changes');
    panel.update({ settings: settings('') });
    await pass();
    expect(details()).toBe('Reading…');
    await answer(same);
    expect(details()).toBe('9c1185a · No changes');
  });

  it('never compares another file with the old text of the first', async () => {
    const { answer, save, port } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    await pass(5_000);
    await save('of the other', 'docs/other.md');
    expect([gone(), details(), document.querySelector('.combine-new, .combine-edit')]).toEqual([[], 'Reading…', null]);
    await answer(text('zero\n\none\n\ntwo'), 1);
    expect(gone()).toEqual([]);
    expect(port.bases.at(-1)!.known).toBeNull();
    await answer(text('gone\n\nof the other', 'origin/main', 'docs/other.md'));
    expect(gone()).toEqual(['gone']);
  });

  it('leaves an answer about a file the list doesn’t name yet, and keeps what it has', async () => {
    const { answer, save, port } = await mount('one\n\ntwo');
    await turn(true);
    const other = text('of the other then', 'origin/main', 'docs/other.md');
    await answer(other);
    expect([gone(), details()]).toEqual([[], 'Reading…']);
    await pass(5_000);
    await answer(text('zero\n\none\n\ntwo'));
    await pass(5_000);
    await answer({ ...other, version: { type: 'absent' } });
    expect([gone(), sentence(), details()]).toEqual([['zero'], null, '9c1185a · 1 change']);
    await save('of the other now', 'docs/other.md');
    expect(port.bases.at(-1)!.known).toBeNull();
    await answer(other);
    expect(document.querySelector('.combine-markdown')!.textContent).toContain('then');
  });

  it('stops asking when the panel closes', async () => {
    const { panel, port, asked } = await mount('one');
    await turn(true);
    panel.view.unmount();
    await pass(60_000);
    expect([asked(), port.bases[0]!.signal.aborted]).toEqual([1, true]);
  });
});

describe('380, 22 and 25: asking again', () => {
  it('sees a commit within 5 s of its last answer, without a save', async () => {
    const { answer, asked, port } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('one'));
    expect(details()).toBe('9c1185a · 1 change');
    await pass(4_999);
    expect(asked()).toBe(1);
    await pass(1);
    expect([asked(), port.bases[1]!.known]).toEqual([2, 'blob of one']);
    await answer({ ...text('one\n\ntwo'), commit: 'abcdef0123' });
    expect(details()).toBe('abcdef0 · No changes');
    // The same text can be at another commit.
    await pass(5_000);
    await answer({ ...same, commit: '1234567890' });
    expect(details()).toBe('1234567 · No changes');
  });

  it('asks at once at a save, and when the host was away between two looks', async () => {
    const { panel, answer, asked, save } = await mount('one');
    await turn(true);
    await answer(text('one'));
    await save('two');
    expect(asked()).toBe(2);
    await answer(same);
    panel.update({ session: 2 });
    await pass();
    expect(asked()).toBe(3);
  });

  it('waits 30 times as long as a slow answer took', async () => {
    const { answer, asked } = await mount('one');
    await turn(true);
    await pass(1_000);
    await answer(text('one'));
    await pass(29_999);
    expect(asked()).toBe(1);
    await pass(1);
    expect(asked()).toBe(2);
  });

  it('asks again after 5 s when the host only waited for the settings', async () => {
    const { answer, asked } = await mount('one\n\ntwo');
    const unread: FileBase = { path: 'docs/plan.md', base: null, commit: null, version: { type: 'problem', code: 'settings_unread', message: "The space's settings are still being read." } };
    await turn(true);
    await pass(5_000);
    await answer(unread);
    expect(sentence()).toBe("The space's settings are still being read.");
    await pass(5_000);
    expect(asked()).toBe(2);
    await answer(text('zero\n\none\n\ntwo'));
    expect([gone(), sentence()]).toEqual([['zero'], null]);
    await pass(5_000);
    await answer(unread);
    expect([gone(), sentence(), details()]).toEqual([['zero'], null, '9c1185a · 1 change']);
  });

  it('asks nothing while it is off, for a note, or while the window can’t be seen', async () => {
    const { panel, asked, answer, save } = await mount('one');
    await save('two');
    await pass(60_000);
    expect(asked()).toBe(0);
    await turn(true);
    await answer(text('one'));
    hidden = true;
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    await save('three');
    await pass(60_000);
    expect(asked()).toBe(1);
    hidden = false;
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    expect(asked()).toBe(2);
    await turn(false);
    await pass(60_000);
    expect(asked()).toBe(2);
    await turn(true);
    panel.update({ entry: listed('9') });
    await pass(60_000);
    expect([asked(), document.querySelector('.changes-bar')]).toEqual([3, null]);
  });
});

describe('380: turned off, and a host that fails', () => {
  it('stays off when the answer comes just as it is turned off', async () => {
    const { port } = await mount('one');
    await turn(true);
    await act(async () => {
      port.bases[0]!.resolve(text('zero\n\none'));
      showFileChanges(HOST, '/work', 'p', false);
      for (let i = 0; i < 8; i += 1) await Promise.resolve();
    });
    await pass();
    expect([gone(), document.querySelector('.changes-bar')]).toEqual([[], null]);
  });

  it('says why another base couldn’t be read, and asks again within a minute', async () => {
    const { panel, answer, asked } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    panel.update({ settings: settings('v1') });
    await pass(90_000);
    expect([details(), sentence()]).toEqual(['Reading…', null]);
    await answer(new PanelRequestError(null, 'No reply.'));
    expect([details(), sentence()]).toEqual([null, "Couldn't read what the file was: No reply."]);
    await pass(59_999);
    expect(asked()).toBe(2);
    await pass(1);
    expect(asked()).toBe(3);
    await answer(text('from v1\n\none\n\ntwo', 'v1'));
    expect([gone(), details(), sentence()]).toEqual([['from v1'], '9c1185a · 1 change', null]);
  });

  it('says so too when the setting wasn’t known at the last answer', async () => {
    const { panel, answer } = await mount('one\n\ntwo', { settings: null });
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    panel.update({ settings: settings('v1') });
    await pass(5_000);
    expect(details()).toBe('Reading…');
    await answer(new PanelRequestError(null, 'No reply.'));
    expect([details(), sentence()]).toEqual([null, "Couldn't read what the file was: No reply."]);
  });

  it('takes a named base for no automatic one when the setting changed while the panel was away', async () => {
    const first = await mount('one\n\ntwo', { settings: settings('v1') });
    await turn(true);
    await first.answer(text('zero\n\none\n\ntwo', 'v1'));
    first.panel.view.unmount();
    const again = await mount('one\n\ntwo');
    expect([button(/^Compared/).textContent, details()]).toEqual(['Compared with where the branch began', 'Reading…']);
    await again.answer(text('zero\n\none\n\ntwo'));
    expect([button(/^Compared/).textContent, details()]).toEqual(['Compared with origin/main', '9c1185a · 1 change']);
  });

  it('says there are no changes of the text on screen, not of one that can’t be drawn', async () => {
    const render: typeof renderSource = async (renderer, source, max) =>
      (source === 'bad' ? { ok: false, error: { message: 'No.' } } : renderSource(renderer, source, max)) as Awaited<ReturnType<typeof renderSource>>;
    const { answer, save } = await mount('one', { render });
    await turn(true);
    await save('bad');
    await answer(text('one'));
    expect(details()).toBe('9c1185a · No changes');
  });
});

describe('380, 23: the panel shown again', () => {
  it('is on, with its marks at once, in another tile too, and off once the panel was removed', async () => {
    const first = await mount('one\n\ntwo');
    await turn(true);
    await first.answer(text('zero\n\none\n\ntwo'));
    first.panel.view.unmount();
    const again = await mount('one\n\ntwo');
    expect([gone(), details(), again.asked()]).toEqual([['zero'], '9c1185a · 1 change', 1]);
    expect(again.port.bases[0]!.known).toBe('blob of zero\n\none\n\ntwo');
    again.panel.view.unmount();
    keepFileChanges(HOST, '/work', new Set(['other']));
    await mount('one\n\ntwo');
    expect([gone(), details()]).toEqual([[], null]);
  });

  it('keeps a base typed and not saved', async () => {
    const first = await mount('one');
    await turn(true);
    fireEvent.click(button(/^Compared/));
    expect(screen.getByRole('menu').textContent).toContain('Also for Local changes');
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Another branch or commit…' }));
    fireEvent.change(screen.getByRole('textbox'), { target: { value: 'v0.1' } });
    first.panel.view.unmount();
    // The panel's own draw doesn't drop it.
    (await mount('one')).panel.view.unmount();
    const again = await mount('one');
    expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('v0.1');
    fireEvent.click(button('Compare'));
    expect(again.port.saves.at(-1)).toMatchObject({ space: '/work', key: 'git.base', value: 'v0.1', expected: '' });
  });
});

describe('380, 24: offline, and settings', () => {
  it('keeps the marks while the host is away, without a menu, and asks when it is back', async () => {
    const { panel, answer, asked } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    for (const entry of [followed('1'), { kind: 'loading' } as const]) {
      panel.update({ connected: false, entry });
      await pass(60_000);
      expect([gone(), details()]).toEqual([['zero'], "This host isn't connected · 9c1185a · 1 change"]);
    }
    expect(button(/^Compared/).getAttribute('aria-disabled')).toBe('true');
    expect(asked()).toBe(1);
    panel.update({ connected: true, session: 2, entry: followed('1') });
    await pass();
    expect(asked()).toBe(2);
  });

  it('has no menu until the settings are there, and asks once', async () => {
    const { panel, asked } = await mount('one', { settings: null });
    await turn(true);
    expect(button(/^Compared/).getAttribute('aria-disabled')).toBe('true');
    panel.update({ settings: settings() });
    await pass();
    expect([button(/^Compared/).getAttribute('aria-disabled'), asked()]).toEqual([null, 1]);
  });
});

describe('380, 26: from change to change', () => {
  const now = () => [document.querySelector('.changes-said')!.textContent, scrollTop / LINE];
  const source = lines().replace('line 3\n', 'line 3, new\n').replace('line 18', 'line 18\n\nnew at the end');
  const old = lines().replace('line 10\n', 'gone\n\nline 10\n');

  it('goes round at both ends, scrolls there, stands in what is gone, and starts where the reader is', async () => {
    const { answer } = await mount(source);
    await turn(true);
    await answer(text(old));
    expect(details()).toBe('9c1185a · 3 changes');
    const [previous, next] = [button('Previous change'), button('Next change')];
    next.focus();
    fireEvent.click(next);
    expect(now()).toEqual(['Change 1 of 3, line 5', 0]);
    fireEvent.click(next);
    // The line that is there now.
    expect(now()).toEqual(['Change 2 of 3, line 19', 7]);
    fireEvent.click(next);
    expect(now()).toEqual(['Change 3 of 3, line 37', 17]);
    expect(details()).toBe('9c1185a · Change 3 of 3, line 37');
    fireEvent.click(next);
    expect(now()).toEqual(['Change 1 of 3, line 5', 0]);
    fireEvent.click(previous);
    expect(now()[0]).toBe('Change 3 of 3, line 37');
    fireEvent.click(previous);
    expect(now()[0]).toBe('Change 2 of 3, line 19');
    expect(document.activeElement).toBe(next);
    scroll(12 * LINE);
    fireEvent.click(previous);
    expect(now()[0]).toBe('Change 2 of 3, line 19');
    scroll(12 * LINE);
    fireEvent.click(next);
    expect(now()[0]).toBe('Change 3 of 3, line 37');
  });

  it('leaves the focus in the find field', async () => {
    const { answer } = await mount(source, { focused: true });
    await turn(true);
    await answer(text(old));
    fireEvent.keyDown(document.body, { key: 'f', metaKey: true });
    const field = screen.getByRole('textbox', { name: 'Find' });
    field.focus();
    // A press that isn't prevented would take it.
    expect(fireEvent.mouseDown(button('Next change'))).toBe(false);
    fireEvent.click(button('Next change'));
    expect([document.activeElement, now()[0]]).toEqual([field, 'Change 1 of 3, line 5']);
  });
});

describe('380: what can’t be marked', () => {
  const problem = (code: string, message: string, over: Partial<FileBase> = {}): FileBase =>
    ({ path: 'docs/plan.md', base: 'origin/main', commit: '9c1185a5c5e9', version: { type: 'problem', code, message }, ...over });

  it.each<[string, FileBase, string, string | null, string?]>([
    ['a file the base has not', { ...same, version: { type: 'absent' } }, "This file isn't in origin/main, so there is nothing to compare it with.", '9c1185a'],
    ['the last commit has it not', { ...same, base: 'HEAD', version: { type: 'absent' } }, "This file isn't in the last commit, so there is nothing to compare it with.", '9c1185a', 'HEAD'],
    ['a link then', problem('base_link', "The version in origin/main can't be shown: it was a link."), "The version in origin/main can't be shown: it was a link.", '9c1185a'],
    ['no repository', problem('changes_failed', "This folder isn't in a git repository.", { base: null, commit: null }), "This folder isn't in a git repository.", null],
  ])('%s', async (_, found, says, more, base = '') => {
    const { answer, panel } = await mount('one', { settings: settings(base) });
    await turn(true);
    await answer(text('zero', base === '' ? 'origin/main' : base));
    await pass(5_000);
    await answer(found);
    expect([sentence(), details(), gone()]).toEqual([says, more, []]);
    if (more !== null) {
      panel.update({ settings: settings('v9') });
      await pass();
      expect([sentence(), details()]).toEqual([null, 'Reading…']);
    }
    expect(button('Next change').getAttribute('aria-disabled')).toBe('true');
  });

  it('too much changed, and the same words from another source', async () => {
    const { answer } = await mount(Array.from({ length: MAX_CHANGED + 1 }, (_, i) => `new ${i}`).join('\n\n'));
    await turn(true);
    await answer(text('one'));
    expect(sentence()).toBe('Too much changed to mark. Local changes has the diff.');
    cleanup();
    keepFileChanges(HOST, '/work', new Set());
    const other = await mount('one\ntwo');
    await turn(true);
    await other.answer(text('one two'));
    expect([details(), sentence()]).toEqual(['9c1185a · No changes in the text as shown', null]);
  });

  it('keeps the last text and marks when the file is deleted, or the host doesn’t answer', async () => {
    const { answer, asked } = await mount('one\n\ntwo');
    await turn(true);
    await answer(text('zero\n\none\n\ntwo'));
    await pass(5_000);
    await answer(problem('file_missing', "the file doesn't exist"));
    expect([gone(), sentence(), details()]).toEqual([['zero'], null, '9c1185a · 1 change']);
    await pass(5_000);
    await answer(new PanelRequestError(null, 'No reply.'));
    expect([gone(), sentence()]).toEqual([['zero'], "Couldn't read what the file was: No reply."]);
    await pass(5_000);
    expect(asked()).toBe(4);
    await answer(same);
    expect([gone(), sentence()]).toEqual([['zero'], null]);
  });
});
