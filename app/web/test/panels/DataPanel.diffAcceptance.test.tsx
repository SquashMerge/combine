import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import type { DecimalU64, HostId } from '../../src/model/ids';
import { PanelRequestError, type PanelEntry } from '../../src/model/panels';
import type { JsonObject } from '../../src/model/records';
import { DataPanel, type DataPanelProps } from '../../src/panels/DataPanel';
import { forgetPanelView } from '../../src/panels/panelViewMemory';
import { View } from '../../src/renderers/view/View';
import { PANEL, SPACE, pageContent, pagedAnnouncement, pagedSummary } from '../fixtures/paging';
import { MemoryPanelPort } from '../support/memoryPanelPort';
import { diffBox, geometry } from '../support/viewGeometry';

/** The shipped `combine/diff` kind, as the daemon serves it. */
const SHIPPED = JSON.parse(readFileSync(
  resolve(import.meta.dirname, '../../../../crates/combined/src/core/kinds/diff.json'), 'utf8',
)) as { paging: JsonObject; view: JsonObject };
const KIND: JsonObject = { record: { type: 'object' }, paging: SHIPPED.paging, view: SHIPPED.view };
const HOST = 'host-1' as HostId;

const patch = (lines: number) => ['index a1a1a1a..b1b1b1b 100644', `@@ -1,${lines} +1,${lines} @@`,
  ...Array.from({ length: lines }, (_, i) => ` line ${i + 1}`), ''].join('\n');
const file = (index: number) => ({
  path: `src/file-${index}.ts`, status: 'Modified', binary: false, additions: 0, deletions: 0,
  patch: patch(100), truncated: false,
});
const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => file(from + i));

const lineHeight = (row: HTMLElement) => (row.closest('[data-wrap]') === null ? 18 : 36);

function laidOut(row: HTMLElement): number {
  const last = row.querySelector('.combine-view__diff-lines')?.lastElementChild as HTMLElement | null | undefined;
  const box = last == null ? null : diffBox(last, lineHeight);
  return box === null ? 28 : box.top + box.height;
}

const sizes = (width = 640) => geometry({
  width, height: 600, clamp: true, line: lineHeight, size: (_index, row) => laidOut(row),
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  forgetPanelView(HOST, SPACE, PANEL);
});

type Geometry = ReturnType<typeof sizes>;

function mount(sized: Geometry, storedView: unknown = null) {
  const port = new MemoryPanelPort();
  let saved: unknown;
  let target = '1';
  const props = (): DataPanelProps => {
    const summary = pagedSummary('10', ['11']);
    const announcement = { ...pagedAnnouncement('10', ['11']), targetGeneration: target as DecimalU64 };
    const entry: PanelEntry = { kind: 'listed', summary: {
      ...summary, plugin: { ...summary.plugin!, announcement },
    } };
    return {
      hostId: HOST, space: SPACE, panelId: PANEL, focused: false, session: 1, connected: true, port, entry, storedView,
      onPanelView: (value) => { saved = value; },
    };
  };
  const rendered = render(<DataPanel {...props()} />);
  let results = 0;
  let kinds = 0;
  const settle = () => { for (let pass = 0; pass < 3; pass += 1) sized.notify(); };
  const next = async () => {
    await waitFor(() => expect(port.resultSends.length).toBeGreaterThan(results));
    results += 1;
    return port.resultSends[results - 1]!;
  };
  return {
    settle,
    unmount: () => rendered.unmount(),
    saved: () => saved,
    async pull(records: JsonObject[], cursor: string | null = null) {
      const send = await next();
      await act(async () => send.resolve(pageContent(send.resultId, records, cursor)));
      while (port.kindSends.length > kinds) {
        const pending = port.kindSends[kinds]!;
        kinds += 1;
        await act(async () => pending.resolve(KIND));
      }
      settle();
    },
    async refuse() {
      const send = await next();
      await act(async () => send.reject(new PanelRequestError('result_gone', 'gone')));
      settle();
    },
    /** The same pages, listed again under a new target generation. */
    offerAgain() {
      target = '2';
      rendered.rerender(<DataPanel {...props()} />);
      settle();
    },
  };
}

const viewport = () => screen.getByTestId<HTMLDivElement>('view-list');
const items = () => [...viewport().querySelectorAll<HTMLLIElement>(':scope > ul > li')];
const rowNamed = (index: number) =>
  items().find((item) => item.getAttribute('aria-label')!.startsWith(`src/file-${index}.ts`));
const expanded = (index: number) => rowNamed(index)!.querySelector('h3 > button')!.getAttribute('aria-expanded');
const lineAt = (index: number, n: number) =>
  rowNamed(index)?.querySelector<HTMLElement>(`.combine-view__diff-row[data-new-line="${n}"]`) ?? null;
const offsetOf = (index: number, n: number) => lineAt(index, n)?.getBoundingClientRect().top;
const wrapped = () => screen.getByRole('button', { name: 'Wrap long lines' }).getAttribute('aria-pressed');

function scroll(to: number) {
  viewport().scrollTop = to;
  fireEvent.scroll(viewport());
}

/** Wrap on, the first file folded, read at line 40 of the fifth file, which the second page brought. */
async function readOnTheSecondPage() {
  const sized = sizes();
  const panel = mount(sized);
  await panel.pull(range(0, 2), 'c2');
  await panel.pull(range(3, 5));
  fireEvent.click(screen.getByRole('button', { name: 'Wrap long lines' }));
  fireEvent.click(rowNamed(0)!.querySelector('h3 > button')!);
  panel.settle();
  scroll(parseFloat(rowNamed(4)!.style.top));
  panel.settle();
  for (let pass = 0; pass < 3; pass += 1) {
    const element = lineAt(4, 40);
    scroll(element === null ? viewport().scrollTop + 40 * 36 : viewport().scrollTop + element.getBoundingClientRect().top - 28);
    panel.settle();
  }
  expect(offsetOf(4, 40)).toBe(28);
  panel.unmount();
  const stored = panel.saved();
  forgetPanelView(HOST, SPACE, PANEL);
  vi.restoreAllMocks();
  return stored;
}

function expectBack() {
  expect(wrapped()).toBe('true');
  expect(expanded(0)).toBe('false');
  expect(offsetOf(4, 40)).toBe(28);
}

it('AC10: restores a line in a file the second page brings, after a restart', async () => {
  const stored = await readOnTheSecondPage();
  const back = mount(sizes(), stored);
  await back.pull(range(0, 2), 'c2');
  await back.pull(range(3, 5));
  expectBack();
});

it('AC10: restores that line when the second page is refused and then pulled again', async () => {
  const stored = await readOnTheSecondPage();
  const back = mount(sizes(), stored);
  await back.pull(range(0, 2), 'c2');
  await back.refuse();
  expect(rowNamed(4)).toBeUndefined();
  back.offerAgain();
  await back.pull(range(3, 5));
  expectBack();
});

it('AC10: keeps wrap and folds, and starts the file at its top, when its diff changed before a restart', async () => {
  const stored = await readOnTheSecondPage();
  const back = mount(sizes(), stored);
  await back.pull(range(0, 2), 'c2');
  const changed = { ...file(4), patch: file(4).patch.replace('b1b1b1b', 'c2c2c2c') };
  await back.pull([file(3), changed, file(5)]);
  expect(wrapped()).toBe('true');
  expect(expanded(0)).toBe('false');
  expect(viewport().scrollTop).toBe(parseFloat(rowNamed(4)!.style.top));
});

it('AC5, AC12: restores in two columns a line left in one, with both addresses on its row', async () => {
  const stored = await readOnTheSecondPage();
  const back = mount(sizes(1_000), stored);
  await back.pull(range(0, 2), 'c2');
  await back.pull(range(3, 5));
  const diff = rowNamed(4)!.querySelector<HTMLElement>('.combine-view__diff')!;
  expect(diff.dataset).toMatchObject({ layout: 'two', path: 'src/file-4.ts', oldId: 'a1a1a1a', newId: 'b1b1b1b' });
  expectBack();
  expect(lineAt(4, 40)!.dataset.oldLine).toBe('40');
});

/** What the starter plugin's `diff` source answers for `text`, run as the file is written. */
async function starterRecords(text: string): Promise<JsonObject[]> {
  const source = readFileSync(resolve(import.meta.dirname, '../../../../plugins/github/diff.js'), 'utf8')
    .replace('import { ok } from "@combine/loader";', '')
    .replace('export default async function load', 'async function load');
  const load = new Function('ok', `${source}\nreturn load;`)((_type: string, records: JsonObject[]) => ({ records })) as
    (ctx: unknown) => Promise<{ records: JsonObject[] }>;
  return (await load({
    state: { selected_pr: { backend: 'github', site: 'github.com', scope: 'sample/repo', id: '7' } },
    page: { cursor: null },
    cli: { run: async () => ({ text }) },
  })).records;
}

const drawShipped = (records: JsonObject[]) => {
  sizes();
  return render(<View view={SHIPPED.view} records={records} nowMs={0} zone={0} />);
};

it('AC1, AC14: the shipped kind draws what the starter plugin\'s diff source answers', async () => {
  const records = await starterRecords([
    'diff --git a/src/old.ts b/src/new.ts', 'similarity index 90%', 'rename from src/old.ts', 'rename to src/new.ts',
    'index 1111111..2222222 100644', '--- a/src/old.ts', '+++ b/src/new.ts', '@@ -1 +1,2 @@', '-one', '+uno', '+dos',
    'diff --git a/run.sh b/run.sh', 'old mode 100644', 'new mode 100755',
    'diff --git a/logo.png b/logo.png', 'index 3333333..4444444 100644', 'Binary files a/logo.png and b/logo.png differ',
    '',
  ].join('\n'));
  expect(records).toHaveLength(3);
  const { container } = drawShipped(records);
  expect([...container.querySelectorAll('h3 > button')].map((button) => button.getAttribute('aria-label'))).toEqual([
    'src/new.ts, renamed, 2 added, 1 removed',
    'run.sh, modified, 0 added, 0 removed',
    'logo.png, modified, 0 added, 0 removed',
  ]);
  expect(container.querySelector('.combine-view__diff-renamed')!.textContent).toBe('from src/old.ts');
  expect([...container.querySelectorAll('.combine-view__diff-note')].map((note) => note.textContent))
    .toEqual(['File mode changed: 100644 → 100755.', 'Binary file, contents not shown.']);
  expect([...container.querySelectorAll('.combine-view__diff-text')].map((cell) => cell.textContent))
    .toEqual(['one', 'uno', 'dos']);
  expect(container.textContent).not.toMatch(/diff --git|rename from|index 1|@@|Binary files|old mode/);
});

it('AC7, AC13: the shipped kind draws a malformed patch as plain lines and a cut one with its cut row', () => {
  const { container } = drawShipped([
    { ...file(0), patch: '@@ -1,2 +1,2 @@\n one\n<img src=x onerror=alert(1)>\n@@ -9 +9 @@\n nine\n' },
    { ...file(1), patch: '@@ -1,3 +1,3 @@\n one\n+tw', truncated: true },
    { ...file(2), patch: '@@ nonsense @@\n\u0000\u202e<script>x</script>\n' },
  ]);
  const drawn = (index: number) => container.querySelectorAll<HTMLElement>('.combine-view__diff')[index]!;
  const plain = [...drawn(0).querySelectorAll<HTMLElement>('.combine-view__diff-row')]
    .find((row) => row.textContent === '<img src=x onerror=alert(1)>')!;
  expect([plain.dataset.oldLine, plain.dataset.newLine]).toEqual([undefined, undefined]);
  expect(drawn(0).querySelector('[data-new-line="9"]')!.textContent).toBe('nine');
  expect(drawn(1).querySelector('[data-new-line="2"]')!.textContent).toBe('tw');
  expect(drawn(1).querySelector('.combine-view__diff-cut')!.textContent)
    .toBe("Patch cut here. The rest of this file wasn't loaded.");
  expect(drawn(1).querySelector('h3')!.textContent).toContain('partly loaded');
  expect(drawn(2).textContent).toContain('<script>x</script>');
  expect(container.querySelector('img, script')).toBeNull();
  expect(container.querySelectorAll('.combine-view__diff-cut')).toHaveLength(1);
});

it('AC5, AC6: moves both sides of a wide diff sideways by one offset, and none once wrapped', () => {
  const { container } = (sizes(1_000), render(<View view={SHIPPED.view} nowMs={0} zone={0}
    records={[{ ...file(0), patch: `@@ -1 +1 @@\n-${'old '.repeat(100)}\n+${'new '.repeat(100)}\n` }]} />));
  const diff = container.querySelector<HTMLElement>('.combine-view__diff')!;
  expect(diff.dataset.layout).toBe('two');
  const strips = diff.querySelectorAll<HTMLElement>('.combine-view__diff-scroll');
  expect(strips).toHaveLength(1);
  strips[0]!.scrollLeft = 80;
  fireEvent.scroll(strips[0]!);
  expect(diff.style.getPropertyValue('--diff-x')).toBe('-80px');
  // Both sides' text reads that one offset, and neither sets its own.
  const texts = [...diff.querySelectorAll<HTMLElement>('.combine-view__diff-text')];
  expect(texts.map((cell) => cell.closest<HTMLElement>('[data-side]')!.dataset.side)).toEqual(['old', 'new']);
  expect(texts.map((cell) => cell.style.cssText)).toEqual(['', '']);
  const css = readFileSync(resolve(import.meta.dirname, '../../src/renderers/view/diff.css'), 'utf8');
  expect(css).toMatch(/\.combine-view__diff-text\s*\{[^}]*translateX\(var\(--diff-x\)\)/);
  fireEvent.click(screen.getByRole('button', { name: 'Wrap long lines' }));
  expect(diff.querySelector('.combine-view__diff-scroll')).toBeNull();
  expect(diff.style.getPropertyValue('--diff-x')).toBe('');
});
