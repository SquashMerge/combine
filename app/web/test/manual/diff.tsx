/**
 * Draws the real View in a real layout engine and prints what jsdom can't show: that a file's header
 * sticks, that columns line up, that copied text is only code and that the modal has one scroller;
 * in two columns that pairs are level, that the line being read stays put across the layout's width
 * and wrap, and that both sides scroll sideways together; that syntax colour arriving changes no
 * height, that marks show and that a focused line stays clear of the header; and that the tree of
 * files sits beside the diff, follows it and leaves its headers stuck.
 *
 * `diff.html?timing` runs the timing instead: how long the parts take, on large made-up patches.
 * Run it on a quiet machine. `diff.html?comments` and `diff.html?timing&comments` run the same with lines
 * that can be commented on, and `diff.html?pick=900` draws one such panel that wide, to press on.
 * `diff.html?cards=900` draws one with a card in each state, `diff.html?scroll` times scrolling 5,000
 * lines and `diff.html?scroll&cards` the same with 50 drafts. `diff.html?tree` and `diff.html?tree=light`
 * draw one panel with the tree across the window, to look at. `diff.html?popup=draft` draws the pull request
 * popup with comments, by what is in it: `draft`, `list`, `box`, `ask`,
 * `unsure`, or `address` for a review thread handed over, with `&light` too. `diff.html?reviews=900` draws one
 * panel that wide with a reviewer's thread in each state, with `&light` in the light theme, and
 * `diff.html?threads` runs the checks of those alone (`diff.html?place` the last three). The patches, people and comments are made up.
 */
import { useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import '../../src/panels/dataPanel.css';
import { colourLines } from '../../src/renderers/markdown/diffColour';
import { SETTINGS_DEFAULTS } from '../../src/model/appSettings';
import { resolveLook } from '../../src/model/look';
import { applyLookToRoot } from '../../src/shell/applyLook';
import { View } from '../../src/renderers/view/View';
import type { BoundThread } from '../../src/renderers/view/binder';
import { DiffCommentsContext } from '../../src/renderers/view/diffComments';
import type { DecimalU64, HostId, TermId } from '../../src/model/ids';
import type { DetailPanelPort } from '../../src/ipc/port';
import { TerminalActionError } from '../../src/model/terminalActions';
import { DetailModal } from '../../src/shell/DetailModal';
import { DetailCommentStore } from '../../src/shell/useDetailComments';
import type { ViewSites } from '../../src/renderers/view/viewSites';
import { PanelSites } from '../../src/panels/panelViewMemory';
import type { DiffAnchor, DiffCard, DiffComments, GoTo } from '../../src/renderers/view/diffComments';
import { COLOUR_LINE_CHARACTERS, COLOUR_PIECE_CHARACTERS, parseDiff } from '../../src/renderers/view/diffModel';

interface Check {
  name: string;
  pass: boolean;
  measured: unknown;
}

const FILE = {
  node: 'diff', patch: '/patch', path: '/path', status: '/status', additions: '/additions', deletions: '/deletions',
};
const BARE = { node: 'list', item: FILE };
const SECTIONS = { node: 'list', item: { node: 'section', title: '/path', collapsible: false, children: [FILE] } };

const code = (file: number, line: number) =>
  `  const total_${file}_${line} = add(items) + ${line}; // ${'round the figure '.repeat(line % 7 === 0 ? 12 : 1)}`;

function record(file: number, lines: number) {
  const body: string[] = [];
  for (let line = 1; line <= lines; line += 1) {
    if (line % 10 === 3) body.push(`-\tconst old_${file}_${line} = 0;`, `+${code(file, line)}`);
    else body.push(` ${code(file, line)}`);
  }
  return {
    path: `src/example/cart/totals/file-${file}.ts`, status: 'Modified', additions: lines, deletions: 3,
    patch: [`@@ -${file * 100},${lines} +${file * 100},${lines} @@ function total(items)`, ...body, ''].join('\n'),
  };
}

const RECORDS = Array.from({ length: 8 }, (_, file) => record(file + 1, 150));

const settle = () => new Promise<void>((done) => {
  requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(done, 150)));
});
const near = (a: number, b: number) => Math.abs(a - b) < 0.6;
const all = (root: ParentNode, selector: string) => [...root.querySelectorAll<HTMLElement>(selector)];
const one = (root: ParentNode, selector: string) => root.querySelector<HTMLElement>(selector)!;

const host = document.getElementById('root')!;
const root = createRoot(host);
let drawn = 0;

const QUERY = new URLSearchParams(location.search);
let offered = QUERY.has('comments') || QUERY.has('pick');
const picks: DiffAnchor[] = [];
Object.assign(window, { picks });

/** The comments drawn, and how to draw others and go to one. */
let cards: readonly DiffCard[] = [];
let setCards: (next: readonly DiffCard[]) => void = () => {};
let goTo: GoTo = () => {};
const reach: DiffComments['reach'] = (go) => {
  goTo = go;
  return () => {};
};

/** Takes the lines picked and marks them, as the panel's box will. */
function Comments({ children }: { children: ReactNode }) {
  const [picked, setPicked] = useState<DiffComments['picked']>(null);
  const [shown, setShown] = useState(cards);
  setCards = setShown;
  const comments = useMemo((): DiffComments => ({
    subject: null, picked, reach, cards: shown,
    pick: (anchor) => {
      picks.push(anchor);
      setPicked({ anchor, fixed: false });
    },
    address: (anchor) => {
      picks.push(anchor);
      setPicked({ anchor, fixed: true });
    },
  }), [picked, shown]);
  return <DiffCommentsContext.Provider value={offered ? comments : undefined}>{children}</DiffCommentsContext.Provider>;
}

/** A panel of a fixed height, as a tile or the detail modal lays it out. */
async function show(
  view: unknown, records: readonly unknown[], modal = false, width: number | string = 760, again = false, sites?: ViewSites,
): Promise<HTMLElement> {
  const panel = (
    <section className="data-panel" data-fill="true">
      {modal && <p className="data-panel-error">A made-up alert above the files.</p>}
      <div className="data-panel-content" data-fill="true">
        <Comments><View view={view} records={records} nowMs={0} zone={0} sites={sites} /></Comments>
      </div>
    </section>
  );
  if (!again) drawn += 1;
  flushSync(() => root.render(
    <div key={drawn} style={{ width, height: 520, display: 'flex', flexDirection: 'column' }}>
      {modal ? (
        <div className="detail-modal" style={{ height: '100%' }}>
          <div className="detail-modal-body">{panel}</div>
        </div>
      ) : panel}
    </div>,
  ));
  await settle();
  return host.firstElementChild as HTMLElement;
}

const scroller = (stage: ParentNode) => one(stage, '.combine-view__list-scroll');
const fileRow = (stage: ParentNode, index: number) => one(stage, `li[data-view-index="${index}"]`);

async function scrollTo(element: HTMLElement, top: number) {
  element.scrollTop = top;
  await settle();
}

/** Puts the reader in the middle of the second file. */
async function midFile(stage: ParentNode): Promise<HTMLElement> {
  const list = scroller(stage);
  // Twice: the first move mounts the rows whose heights place the second file.
  for (let pass = 0; pass < 2; pass += 1) await scrollTo(list, parseFloat(fileRow(stage, 1).style.top) + 1_200);
  return list;
}

async function sticky(name: string, view: unknown): Promise<Check> {
  const stage = await show(view, RECORDS);
  const list = await midFile(stage);
  const header = one(fileRow(stage, 1), 'h3').getBoundingClientRect();
  const box = list.getBoundingClientRect();
  const under = document.elementFromPoint(box.left + 40, box.top + 10);
  return {
    name,
    pass: near(header.top, box.top) && under?.closest('h3') !== null,
    measured: { headerTop: header.top, scrollerTop: box.top, scrollTop: list.scrollTop, headerHeight: header.height },
  };
}

async function ancestors(): Promise<Check> {
  const stage = await show(SECTIONS, RECORDS);
  const found: string[] = [];
  for (let at = one(stage, 'h3').parentElement!; !at.classList.contains('combine-view__list-scroll'); at = at.parentElement!) {
    const style = getComputedStyle(at);
    if (style.overflowX !== 'visible' || style.overflowY !== 'visible' || style.transform !== 'none'
      || style.contain !== 'none') found.push(at.className);
  }
  return { name: 'nothing between the list and a header clips or transforms', pass: found.length === 0, measured: found };
}

async function columns(): Promise<Check> {
  const stage = await show(BARE, RECORDS);
  const seen = new Set<string>();
  const rows = all(fileRow(stage, 0), '.combine-view__diff-row');
  for (const row of rows) {
    const [old, next, sign, text] = [...row.children].map((cell) => cell.getBoundingClientRect());
    seen.add(JSON.stringify([old!.left, old!.width, next!.left, next!.width, sign!.left, text!.left].map(Math.round)));
  }
  return {
    name: 'columns are equal across rows',
    pass: rows.length > 10 && seen.size === 1,
    measured: { rows: rows.length, layouts: [...seen] },
  };
}

async function heights(): Promise<Check> {
  const stage = await show(SECTIONS, RECORDS);
  const rows = new Set(all(stage, '.combine-view__diff-row').map((row) => row.getBoundingClientRect().height));
  const folds = new Set(all(stage, '.combine-view__diff-fold').map((row) => row.getBoundingClientRect().height));
  const headers = new Set(all(stage, 'h3').map((header) => header.getBoundingClientRect().height));
  const gaps = all(stage, 'li').slice(1).map((li, index) => {
    const before = all(stage, 'li')[index]!;
    return li.getBoundingClientRect().top - before.getBoundingClientRect().bottom;
  });
  return {
    name: 'rows are 18px, fold lines 24px, headers 28px, and files neither overlap nor gap',
    pass: [...rows].join() === '18' && [...folds].join() === '24' && [...headers].join() === '28'
      && gaps.every((gap) => near(gap, 0)),
    measured: { rows: [...rows], folds: [...folds], headers: [...headers], gaps },
  };
}

async function copy(): Promise<Check> {
  const stage = await show(BARE, RECORDS);
  const texts = all(fileRow(stage, 0), '.combine-view__diff-text').slice(0, 4);
  const selection = document.getSelection()!;
  // By child, not by character: colour splits a line into spans.
  selection.setBaseAndExtent(texts[0]!, 0, texts[3]!, texts[3]!.childNodes.length);
  let written = '';
  const event = new Event('copy', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { setData: (_type: string, data: string) => { written = data; } } });
  texts[0]!.dispatchEvent(event);
  const native = selection.toString();
  selection.removeAllRanges();
  const expected = texts.map((text) => text.textContent).join('\n');
  return {
    name: 'copied text is only code',
    pass: written === expected && !/[−~]|(^|\n)\s*\d+\s/.test(native),
    measured: { written, nativeSelection: native },
  };
}

/** From the first line to one far below in another file, through what is no longer mounted. */
async function copyFar(): Promise<Check> {
  const stage = await show(BARE, CROWD, false, NARROW);
  const list = scroller(stage);
  const text = () => all(stage, '.combine-view__diff-text');
  const first = text()[0]!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(first, 0, first, first.childNodes.length);
  await settle();
  list.scrollTop = list.scrollHeight;
  await settleLayout();
  const last = text().at(-1)!;
  selection.extend(last, last.childNodes.length);
  await settle();
  let written = '';
  const event = new Event('copy', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { setData: (_type: string, data: string) => { written = data; } } });
  const from = performance.now();
  first.dispatchEvent(event);
  const ms = performance.now() - from;
  selection.removeAllRanges();
  const mounted = text().length;
  const lines = written.split('\n').length;
  return {
    name: 'a selection through every file copies the lines that are not mounted',
    pass: event.defaultPrevented && first.isConnected && written.startsWith(first.textContent!)
      && written.endsWith(last.textContent!) && lines > 5 * mounted && ms < 1_000,
    measured: { files: CROWD.length, mounted, lines, characters: written.length, ms },
  };
}

async function sideways(): Promise<Check> {
  const stage = await show(BARE, RECORDS);
  const row = fileRow(stage, 0);
  const strip = one(row, '.combine-view__diff-scroll');
  const text = one(row, '.combine-view__diff-text');
  const number = one(row, '.combine-view__diff-num');
  const before = [text.getBoundingClientRect().left, number.getBoundingClientRect().left];
  strip.scrollLeft = 120;
  await settle();
  const after = [text.getBoundingClientRect().left, number.getBoundingClientRect().left];
  const box = strip.getBoundingClientRect();
  const list = scroller(stage).getBoundingClientRect();
  return {
    name: 'the strip moves the code and not the numbers, and stays at the bottom of the panel',
    pass: near(before[0]! - after[0]!, 120) && near(before[1]!, after[1]!) && near(box.bottom, list.bottom),
    measured: { before, after, stripBottom: box.bottom, scrollerBottom: list.bottom, stripHeight: box.height },
  };
}

async function fold(): Promise<Check> {
  const stage = await show(BARE, RECORDS);
  const list = await midFile(stage);
  one(fileRow(stage, 1), 'h3 > button').click();
  await settle();
  const header = one(fileRow(stage, 1), 'h3').getBoundingClientRect();
  return {
    name: 'a file folded from under its header keeps the header at the top',
    pass: near(header.top, list.getBoundingClientRect().top),
    measured: { headerTop: header.top, scrollerTop: list.getBoundingClientRect().top },
  };
}

/** One path in two rows: a fold and a sideways offset are one file's, and the line read stays as the other folds. */
async function repeatedPath(): Promise<Check> {
  const twin = { ...PAIRS[1]!, path: PAIRS[0]!.path };
  const stage = await show(BARE, [PAIRS[0]!, twin, PAIRS[2]!], false, WIDE);
  await midFile(stage);
  const strip = one(fileRow(stage, 1), '.combine-view__diff-scroll');
  strip.scrollLeft = 120;
  await settle();
  const line = lineAtTop(stage)!;
  const before = line.top();
  one(fileRow(stage, 0), 'h3 > button').click();
  await settleLayout();
  const opens = [0, 1].map((index) => one(fileRow(stage, index), 'h3 > button').getAttribute('aria-expanded'));
  const kept = one(fileRow(stage, 1), '.combine-view__diff-scroll').scrollLeft;
  const moved = Math.abs(line.top() - before);
  one(fileRow(stage, 0), 'h3 > button').click();
  await settleLayout();
  const first = one(fileRow(stage, 0), '.combine-view__diff-scroll').scrollLeft;
  return {
    name: 'two files with one path fold and scroll sideways apart',
    pass: opens.join() === 'false,true' && kept === 120 && first === 0 && moved < 1.5, measured: { opens, kept, first, moved, key: line.key },
  };
}

/** Enough files that the folded list is still taller than the panel. */
const MANY = Array.from({ length: 60 }, (_, file) => record(file + 1, 150));

async function foldAllFromHeader(name: string, foldOne: boolean): Promise<Check> {
  const stage = await show(BARE, MANY);
  const list = scroller(stage);
  const at = 10;
  // The first moves mount the rows whose heights place the file.
  for (let pass = 0; pass < 2; pass += 1) await scrollTo(list, at * 2_900);
  for (let pass = 0; pass < 6 && !stage.querySelector(`li[data-view-index="${at}"]`); pass += 1) {
    await scrollTo(list, at * (2_900 - pass * 50));
  }
  for (let pass = 0; pass < 2; pass += 1) await scrollTo(list, parseFloat(fileRow(stage, at).style.top));
  if (foldOne) {
    await scrollTo(list, list.scrollTop + 900);
    one(fileRow(stage, at), 'h3 > button').click();
    await settle();
  }
  one(stage, '[aria-label="Fold all files"], [aria-label="Unfold all files"]').click();
  await settle();
  const row = stage.querySelector<HTMLElement>(`li[data-view-index="${at}"]`);
  const headerTop = row === null ? null : one(row, 'h3').getBoundingClientRect().top;
  const scrollerTop = list.getBoundingClientRect().top;
  return {
    name,
    pass: headerTop !== null && near(headerTop, scrollerTop),
    measured: { headerTop, scrollerTop, scrollTop: list.scrollTop },
  };
}

async function modal(): Promise<Check> {
  const stage = await show(BARE, RECORDS, true);
  const scrollers = all(stage, '*').filter((element) =>
    element.scrollHeight > element.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(element).overflowY))
    .map((element) => element.className);
  const list = await midFile(stage);
  const header = one(fileRow(stage, 1), 'h3').getBoundingClientRect();
  return {
    name: 'the modal has one scroller, and a header sticks in it',
    pass: scrollers.join() === 'combine-view__list-scroll' && near(header.top, list.getBoundingClientRect().top),
    measured: { scrollers, headerTop: header.top, scrollerTop: list.getBoundingClientRect().top },
  };
}

const WIDE = 1_000;
const NARROW = 760;

/** Pairs, lines added and removed alone, and long lines on each side in turn. */
function paired(file: number) {
  const body: string[] = [];
  const long = (at: number) => (at % 3 === 0 ? ' // a longer note on this line'.repeat(8) : '');
  for (let line = 1; line <= 120; line += 1) {
    if (line % 10 === 3) body.push(`-const before_${line} = ${line};${long(line)}`, `+const after_${line} = ${line};${long(line + 1)}`);
    else if (line % 10 === 6) body.push(`+const added_${line} = ${line};${long(line)}`);
    else if (line % 10 === 8) body.push(`-const removed_${line} = ${line};${long(line)}`);
    else body.push(` ${code(file, line)}`);
  }
  return { path: `src/example/pairs/file-${file}.ts`, patch: ['@@ -1,120 +1,120 @@', ...body, ''].join('\n') };
}

/** A file whose endings changed: every row is a pair with a chip, short and long ones. */
const CHIPS = {
  path: 'docs/endings.txt',
  patch: ['@@ -1,30 +1,30 @@', ...Array.from({ length: 30 }, (_, at) => {
    const text = at % 3 === 1 ? Array.from({ length: 60 }, (__, word) => `word${word}`).join(' ') : `line ${at + 1}`;
    return `-${text}\r\n+${text}`;
  }), ''].join('\n'),
};

const PAIRS = [paired(1), paired(2), paired(3)];

const layouts = (stage: ParentNode) => [...new Set(all(stage, '.combine-view__diff').map((file) => file.dataset.layout))];

/** Waits for a new width or wrap to be measured and drawn. */
async function settleLayout() {
  for (let pass = 0; pass < 3; pass += 1) await settle();
}

async function toggleWrap(stage: ParentNode) {
  one(stage, '[aria-label="Wrap long lines"]').click();
  await settleLayout();
}

async function level(wrapped: boolean): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, WIDE);
  if (wrapped) await toggleWrap(stage);
  const rows = all(fileRow(stage, 0), '.combine-view__diff-row');
  const uneven: unknown[] = [];
  let tall = 0;
  for (const row of rows) {
    const [old, next] = (['old', 'new'] as const)
      .map((side) => one(row, `.combine-view__diff-code[data-side="${side}"]`).getBoundingClientRect());
    if (row.getBoundingClientRect().height > 18.5) tall += 1;
    if (!near(old!.top, next!.top) || !near(old!.height, next!.height) || !near(old!.width, next!.width)) {
      uneven.push({ old, next });
    }
  }
  return {
    name: `both sides of a pair are level, wrap ${wrapped ? 'on' : 'off'}`,
    pass: rows.length > 20 && uneven.length === 0 && (wrapped ? tall > 0 : tall === 0),
    measured: { layouts: layouts(stage), rows: rows.length, tallRows: tall, uneven: uneven.slice(0, 3) },
  };
}

/** A row with a chip has the columns of any other, and its code ends where the chip starts. */
async function chips(wrapped: boolean): Promise<Check> {
  const stage = await show(BARE, [CHIPS], false, WIDE);
  if (wrapped) await toggleWrap(stage);
  const box = (row: HTMLElement, part: string) => one(row, part).getBoundingClientRect();
  const side = (row: HTMLElement, name: string) => box(row, `.combine-view__diff-code[data-side="${name}"]`);
  const bad: unknown[] = [];
  const rows = all(fileRow(stage, 0), '.combine-view__diff-row');
  for (const row of rows) {
    const [old, next, chip] = [side(row, 'old'), side(row, 'new'), box(row, '.combine-view__diff-chip')];
    const height = row.getBoundingClientRect().height;
    const code = one(row, '.combine-view__diff-code[data-side="new"]');
    const end = next.right - parseFloat(getComputedStyle(code).paddingRight);
    // Wrapped, the chip holds a place on the first line only; unwrapped, the code is cut before it.
    const textOf = (name: string) => one(row, `.combine-view__diff-code[data-side="${name}"] > .combine-view__diff-text`);
    const range = document.createRange();
    range.selectNodeContents(textOf('new'));
    const covered = wrapped && [...range.getClientRects()]
      .some((text) => text.top < chip.bottom - 0.5 && text.right > chip.left + 0.5);
    const room = wrapped ? 0 : chip.left - end;
    if (!near(next.right, row.getBoundingClientRect().right) || !near(next.width, old.width) || !near(old.top, next.top)
      || covered || room < 0 || chip.right > next.right + 0.5 || chip.height > 18.5
      || (wrapped ? height > textOf('old').getBoundingClientRect().height + 18.5 : height > 18.5)) {
      bad.push({ old, next, chip, height, room });
    }
  }
  return {
    name: `rows with a chip keep their columns, wrap ${wrapped ? 'on' : 'off'}`,
    pass: rows.length > 20 && bad.length === 0,
    measured: { layouts: layouts(stage), rows: rows.length, bad: bad.slice(0, 3) },
  };
}

/** In one column a wrapped line's chip is one line high, at the line's top. */
async function chipHeight(): Promise<Check> {
  const stage = await show(BARE, [CHIPS], false, NARROW);
  await toggleWrap(stage);
  const rows = all(stage, '.combine-view__diff-chip').map((chip) => {
    const row = chip.closest('.combine-view__diff-row')!.getBoundingClientRect();
    const box = chip.getBoundingClientRect();
    return { row: row.height, chip: box.height, down: box.top - row.top };
  });
  return {
    name: 'a chip on a wrapped line in one column is one line high',
    pass: layouts(stage).join() === 'one' && rows.some((each) => each.row > 30)
      && rows.every((each) => each.chip <= 18.5 && near(each.down, 0)),
    measured: { layouts: layouts(stage), rows: rows.length, tallest: rows.sort((a, b) => b.chip - a.chip)[0] },
  };
}

async function kept(wrapped: boolean): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, NARROW);
  if (wrapped) await toggleWrap(stage);
  const list = scroller(stage);
  const line = () => one(fileRow(stage, 1), '.combine-view__diff-row[data-new-line="62"]');
  const offset = () => line().getBoundingClientRect().top - list.getBoundingClientRect().top;
  // The first moves mount the rows whose heights place the line.
  for (let pass = 0; pass < 2; pass += 1) await scrollTo(list, parseFloat(fileRow(stage, 1).style.top) + 1_100);
  for (let pass = 0; pass < 2; pass += 1) await scrollTo(list, list.scrollTop + offset() - 28);
  const seen = [{ layout: layouts(stage), offset: offset() }];
  for (const width of [WIDE, NARROW]) {
    stage.style.width = `${width}px`;
    await settleLayout();
    seen.push({ layout: layouts(stage), offset: offset() });
  }
  if (!wrapped) {
    for (let toggle = 0; toggle < 2; toggle += 1) {
      await toggleWrap(stage);
      seen.push({ layout: layouts(stage), offset: offset() });
    }
  }
  return {
    name: wrapped ? 'the line being read is kept across 896px both ways, wrapped'
      : 'the line being read is kept across 896px both ways, and as wrap is toggled',
    pass: seen[1]!.layout.join() === 'two' && seen[2]!.layout.join() === 'one'
      && seen.every((each) => Math.abs(each.offset - seen[0]!.offset) < 1.5),
    measured: seen,
  };
}

async function together(width: number): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, width);
  const texts = (index: number) => all(fileRow(stage, index), '.combine-view__diff-row')[0]!;
  const lefts = () => [
    ...all(texts(0), '.combine-view__diff-text'), ...all(texts(0), '.combine-view__diff-num'),
  ].map((element) => element.getBoundingClientRect().left);
  const strip = one(fileRow(stage, 0), '.combine-view__diff-scroll');
  const before = lefts();
  strip.scrollLeft = 80;
  await settle();
  const after = lefts();
  const count = all(texts(0), '.combine-view__diff-text').length;
  const other = one(fileRow(stage, 1), '.combine-view__diff').style.getPropertyValue('--diff-x');
  return {
    name: `one strip moves the code of both sides together, and no other file, at ${width}px`,
    pass: before.every((left, at) => near(left - after[at]!, at < count ? 80 : 0)) && (other === '' || other === '0px'),
    measured: { layout: layouts(stage), strips: all(fileRow(stage, 0), '.combine-view__diff-scroll').length, before, after, other },
  };
}

/** A script can't press a scrollbar; focusing the strip is what the press does. */
async function stripFocus(): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, WIDE);
  const row = fileRow(stage, 0);
  one(row, '.combine-view__diff-scroll').focus();
  await settle();
  const active = document.activeElement;
  return {
    name: 'focus given to the strip goes on to its file row',
    pass: active === row,
    // Without the page's focus an engine sends no focus event, so this can't pass.
    measured: { active: active?.className, pageHasFocus: document.hasFocus() },
  };
}

async function windowWidth(): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, '100%');
  const width = scroller(stage).offsetWidth;
  const expected = width >= 896 ? 'two' : 'one';
  return {
    name: 'the layout follows the width the window gives',
    pass: layouts(stage).join() === expected,
    measured: { window: window.innerWidth, scroller: width, layouts: layouts(stage) },
  };
}

const SHORT = Array.from({ length: 20 }, (_, file) => record(file + 1, 60));

/** Folds all, opens file 5, then opens a folded file above it with its header `down` px from the top. */
async function openAbove(index: number, down: number, by: 'press' | 'Right'): Promise<Check> {
  const stage = await show(BARE, SHORT);
  const list = scroller(stage);
  one(stage, '[aria-label="Fold all files"]').click();
  await settleLayout();
  await scrollTo(list, parseFloat(fileRow(stage, 5).style.top));
  one(fileRow(stage, 5), 'h3 > button').click();
  await settleLayout();
  await scrollTo(list, parseFloat(fileRow(stage, index).style.top) - down);
  const offset = () => one(fileRow(stage, index), 'h3').getBoundingClientRect().top - list.getBoundingClientRect().top;
  const before = offset();
  if (by === 'press') one(fileRow(stage, index), 'h3 > button').click();
  else fileRow(stage, index).dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
  await settleLayout();
  const after = offset();
  return {
    name: `file ${index}, opened by ${by} ${down}px down above the line read, stays`,
    pass: near(before, down) && near(after, down)
      && one(fileRow(stage, index), 'h3 > button').getAttribute('aria-expanded') === 'true',
    measured: { before, after },
  };
}

async function moreAtTheButton(): Promise<Check> {
  const stage = await show(BARE, [record(1, 600), record(2, 60), record(3, 60)]);
  const list = scroller(stage);
  one(fileRow(stage, 0), 'h3 > button').click();
  await settleLayout();
  for (let pass = 0; pass < 3; pass += 1) await scrollTo(list, parseFloat(fileRow(stage, 1).style.top) - 36);
  const drawnLines = () => all(fileRow(stage, 0), '.combine-view__diff-row[data-new-line]');
  const last = drawnLines().at(-1)!;
  const number = last.dataset.newLine;
  const top = () => one(fileRow(stage, 0), `.combine-view__diff-row[data-new-line="${number}"]`)
    .getBoundingClientRect().top;
  const before = top();
  one(fileRow(stage, 0), '.combine-view__diff-more').click();
  await settleLayout();
  const after = top();
  return {
    name: 'more lines, asked for with only the button in sight, appear where it was',
    pass: near(before, after) && Number(drawnLines().at(-1)!.dataset.newLine) > Number(number),
    measured: { line: number, before, after },
  };
}

/** A slow scroll, a pixel at a time, is never pulled back. */
async function pixels(): Promise<Check> {
  const stage = await show(BARE, SHORT);
  const list = scroller(stage);
  await scrollTo(list, 300);
  const frame = () => new Promise<void>((done) => { requestAnimationFrame(() => setTimeout(done, 20)); });
  for (let step = 0; step < 30; step += 1) { list.scrollTop += 1; await frame(); }
  await settle();
  const down = list.scrollTop;
  for (let step = 0; step < 30; step += 1) { list.scrollTop -= 1; await frame(); }
  await settle();
  return {
    name: '30 scrolls of 1px from 300 end at 330, and back at 300',
    pass: near(down, 330) && near(list.scrollTop, 300),
    measured: { down, back: list.scrollTop },
  };
}

/** One long line in three, so a file's height unwrapped says little of it wrapped. */
const UNEVEN = Array.from({ length: 20 }, (_, file) => ({
  path: `src/example/uneven/file-${file}.ts`,
  patch: ['@@ -1,60 +1,60 @@', ...Array.from({ length: 60 }, (_, at) => (at % 3 === 0
    ? ` const long_${at + 1} = add(items); // ${'round the figure '.repeat(12)}`
    : ` const short_${at + 1} = ${at};`)), ''].join('\n'),
}));

/** Scrolls up into files not yet measured: what is in sight moves by the step and no more. */
async function upWrapped(width: number): Promise<Check> {
  const stage = await show(BARE, UNEVEN, false, width);
  await toggleWrap(stage);
  const list = scroller(stage);
  await scrollTo(list, list.scrollHeight / 2);
  await settleLayout();
  const inSight = () => {
    const box = list.getBoundingClientRect();
    return all(stage, '.combine-view__diff-row')
      .map((row) => ({
        row, top: row.getBoundingClientRect().top - box.top,
        file: row.closest('li')!.dataset.viewIndex!, line: row.dataset.newLine!,
      }))
      .filter(({ top }) => top >= 28 && top < box.height - 80)
      .sort((a, b) => a.top - b.top)[0]!;
  };
  const files = new Set<string>();
  const off: unknown[] = [];
  for (let step = 0; step < 120; step += 1) {
    const seen = inSight();
    files.add(seen.file);
    list.scrollTop -= 40;
    await settle();
    const now = one(fileRow(stage, Number(seen.file)), `.combine-view__diff-row[data-new-line="${seen.line}"]`);
    const moved = now === null ? null : now.getBoundingClientRect().top - list.getBoundingClientRect().top - seen.top;
    if (moved === null || Math.abs(moved - 40) > 1.5) off.push({ step, at: `${seen.file}:${seen.line}`, moved });
  }
  return {
    name: `up through unmeasured wrapped files at ${width}px, each step moves what is in sight by itself`,
    pass: off.length === 0 && files.size > 2,
    measured: { layout: layouts(stage), files: [...files], off: off.slice(0, 4) },
  };
}

/** Source with every kind of colour, long enough in places to wrap. `salt` makes it new. */
function source(salt: string, count: number) {
  const body = Array.from({ length: count }, (_, at) => {
    const tail = at % 4 === 0 ? ' and a long trailing remark that goes on'.repeat(4) : '';
    if (at % 10 === 3) {
      return `-const before_${salt}_${at}: number = ${at}; // was${tail}\n+const after_${salt}_${at}: number = ${at + 1}; // now${tail}`;
    }
    return ` export function ${salt}_${at}(value: string) { return value + "text ${at}"; } /* note${tail} */`;
  });
  return {
    path: `src/example/colour/${salt}.ts`,
    patch: [`@@ -1,${count} +1,${count} @@`, ...body, ''].join('\n'),
  };
}

const textNode = (element: Node): Node => (element.firstChild === null ? element : textNode(element.firstChild));
const coloured = (stage: ParentNode) => all(stage, '.combine-view__diff-text [class*="hljs-"]').length;
const boxes = (stage: ParentNode) => all(stage, '.combine-view__diff-row')
  .map((row) => { const box = row.getBoundingClientRect(); return `${Math.round(box.top * 10)}:${box.height}`; });

/** Colour puts spans in the lines: the rows are measured with them and with the same text in one. */
async function colourHeights(width: number, wrapped: boolean): Promise<Check> {
  const stage = await show(BARE, [source(`h${width}${wrapped ? 'w' : ''}`, 80)], false, width);
  if (wrapped) await toggleWrap(stage);
  await settleLayout();
  const spans = coloured(stage);
  const marks = all(stage, '.combine-view__diff-mark').length;
  const before = boxes(stage);
  for (const text of all(stage, '.combine-view__diff-text')) text.textContent = text.textContent;
  const after = boxes(stage);
  const differ = before.flatMap((box, at) => (box === after[at] ? [] : [{ at, coloured: box, plain: after[at] }]));
  return {
    name: `colour and marks change no row's height at ${width}px, wrap ${wrapped ? 'on' : 'off'}`,
    pass: spans > 0 && marks > 0 && differ.length === 0,
    measured: { layout: layouts(stage), rows: before.length, spans, marks, differ: differ.slice(0, 3) },
  };
}

/** The colour of a file not coloured before arrives after its first draw, under a selection too. */
async function lateColour(): Promise<Check> {
  const stage = await show(BARE, [source('first', 30)]);
  const next = [source('late', 100)];
  const panel = (records: readonly unknown[]) => (
    <div key={drawn} style={{ width: NARROW, height: 520, display: 'flex', flexDirection: 'column' }}>
      <section className="data-panel" data-fill="true">
        <div className="data-panel-content" data-fill="true">
          <Comments><View view={BARE} records={records} nowMs={0} zone={0} /></Comments>
        </div>
      </section>
    </div>
  );
  drawn += 1;
  flushSync(() => root.render(panel(next)));
  const list = () => one(host, '.combine-view__list-scroll');
  const text = textNode(one(host, '.combine-view__diff-text'));
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(text, 0, text, 6);
  const held = selection.toString();
  const before = { spans: coloured(host), top: list().scrollTop, height: list().scrollHeight };
  await settleLayout();
  const during = { spans: coloured(host), selected: selection.toString() };
  selection.removeAllRanges();
  await settleLayout();
  const after = { spans: coloured(host), top: list().scrollTop, height: list().scrollHeight };
  return {
    name: 'late colour waits for a selection, and moves and resizes nothing',
    pass: before.spans === 0 && during.spans === 0 && during.selected === held && after.spans > 0
      && after.top === before.top && after.height === before.height,
    measured: { before, during, held, after },
  };
}

async function markStyle(): Promise<Check> {
  const stage = await show(BARE, [source('mark', 20)]);
  await settleLayout();
  const mark = one(stage, '.combine-view__diff-mark');
  // A changed word inside a comment, which a tinted row otherwise quietens.
  const quiet = all(stage, '.combine-view__diff-mark.hljs-comment');
  const style = getComputedStyle(mark);
  const measured = {
    background: style.backgroundColor, shadow: style.boxShadow, color: style.color,
    text: getComputedStyle(one(stage, '.combine-view__diff')).color,
    inComments: [...new Set(quiet.map((each) => getComputedStyle(each).color))],
  };
  return {
    name: 'a mark has its own background and underline, and the text colour',
    pass: measured.background !== 'rgba(0, 0, 0, 0)' && measured.shadow.includes('inset') && measured.color === measured.text
      && measured.inComments.join() === measured.text,
    measured,
  };
}

const press = (name: string) => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }));
};

/** Arrows over the lines, down past the panel and back up under the header. */
async function lineFocus(width: number): Promise<Check> {
  const stage = await show(BARE, RECORDS, false, width);
  const list = await midFile(stage);
  const file = fileRow(stage, 1);
  one(file, '[role="region"]').focus();
  const hidden: unknown[] = [];
  const moved = new Set<string>();
  for (const [name, times] of [['ArrowDown', 40], ['ArrowUp', 60]] as const) {
    for (let step = 0; step < times; step += 1) {
      press(name);
      await new Promise<void>((done) => { requestAnimationFrame(() => setTimeout(done, 10)); });
      const line = document.activeElement as HTMLElement;
      moved.add(line.getAttribute('aria-label') ?? line.className);
      const box = line.getBoundingClientRect();
      const top = one(file, 'h3').getBoundingClientRect().bottom;
      const bottom = list.getBoundingClientRect().bottom;
      if (box.top < top - 0.6 || box.bottom > bottom + 0.6) hidden.push({ name, step, box: [box.top, box.bottom], top, bottom });
    }
  }
  press('Escape');
  return {
    name: `a line focused by the arrows stays clear of the header, at ${width}px; Escape returns to the file`,
    pass: hidden.length === 0 && moved.size > 30 && document.activeElement === file,
    measured: { lines: moved.size, hidden: hidden.slice(0, 3), active: document.activeElement?.className },
  };
}

/**
 * A press as near to a real one as a page can make: the events in order, and what the engine does
 * on a press it was not stopped from, which is to focus the nearest thing that can be.
 */
function pressAt(target: HTMLElement, clientX: number, clientY: number, shiftKey: boolean) {
  const init = { bubbles: true, cancelable: true, shiftKey, button: 0, clientX, clientY, detail: 1 };
  const kept = target.dispatchEvent(new MouseEvent('mousedown', init));
  if (kept) {
    target.closest<HTMLElement>('[tabindex]')?.focus();
    const caret = document.caretRangeFromPoint(clientX, clientY)!;
    if (!shiftKey) document.getSelection()!.collapse(caret.startContainer, caret.startOffset);
  }
  target.dispatchEvent(new MouseEvent('mouseup', init));
  target.dispatchEvent(new MouseEvent('click', init));
}

/** Click a line, Shift-click another: down, up, and into another file, in one and two columns. */
async function shiftClick(width: number): Promise<Check> {
  const stage = await show(BARE, [record(1, 8), record(2, 8)], false, width);
  await settleLayout();
  const text = (index: number, line: number) => all(fileRow(stage, index),
    '.combine-view__diff-code:not([data-side="old"]) > .combine-view__diff-text')[line]!;
  const press = (element: HTMLElement, shift: boolean) => {
    const box = element.getBoundingClientRect();
    pressAt(element, box.left + 40, box.top + 9, shift);
  };
  const selection = document.getSelection()!;
  const seen: unknown[] = [];
  let pass = true;
  for (const [name, from, to] of [['down', [0, 0], [0, 3]], ['up', [0, 3], [0, 0]], ['across', [0, 1], [1, 2]]] as const) {
    selection.removeAllRanges();
    press(text(from[0], from[1]), false);
    press(text(to[0], to[1]), true);
    const characters = selection.toString().length;
    const ends = [fileRow(stage, from[0]).contains(selection.anchorNode), fileRow(stage, to[0]).contains(selection.focusNode),
      text(to[0], to[1]).parentElement!.parentElement!.contains(selection.focusNode)];
    pass &&= characters > 40 && ends.every(Boolean);
    seen.push({ name, characters, ends });
  }
  selection.removeAllRanges();
  return {
    name: `Shift-click extends a selection down, up and into another file, at ${width}px`,
    pass, measured: { layout: layouts(stage), seen },
  };
}

/** A change across a few folders, with files enough that the tree scrolls too. */
const PLACES = [
  ['README.md', 'Modified'], ['app/cart/README.md', 'Added'], ['app/cart/src/items/item-list.ts', 'Modified'],
  ['app/cart/src/items/item-list-with-a-rather-long-name.test.ts', 'Added'], ['app/cart/src/items/totals.ts', 'Modified'],
  ['app/cart/src/main.ts', 'Modified'], ['app/cart/src/old-totals.ts', 'Deleted'], ['docs/cart.md', 'Renamed'],
  ...Array.from({ length: 24 }, (_, at) => [`lib/round/step-${at + 1}.ts`, 'Modified']),
] as const;
const NESTED = PLACES.map(([path, status], at) => ({
  ...record(at + 1, 40 + (at % 5) * 30), path, status, additions: 12 + at, deletions: at % 4,
  ...(status === 'Renamed' ? { old_path: 'docs/basket.md' } : {}),
}));
const NAMED = { node: 'list', item: { ...FILE, old_path: '/old_path' } };

const treeOf = (stage: ParentNode) => stage.querySelector<HTMLElement>('[role="tree"]');
const currentRow = (stage: ParentNode) => stage.querySelector<HTMLElement>('[role="treeitem"][aria-current]');
const treeButton = (stage: ParentNode) => stage.querySelector<HTMLElement>('[aria-label="Changed files"][aria-pressed]');

/** The tree beside the diff, or none, at a panel's width, and what it leaves the diff. */
async function treeAt(width: number, opened: boolean | null, layout: string): Promise<Check> {
  const stage = await show(NAMED, NESTED, false, width);
  const byItself = treeOf(stage) !== null;
  if (!byItself) treeButton(stage)?.click();
  await settleLayout();
  const tree = treeOf(stage)?.getBoundingClientRect();
  const list = await midFile(stage);
  const box = list.getBoundingClientRect();
  const header = one(fileRow(stage, 1), 'h3').getBoundingClientRect();
  const rows = all(stage, '[role="treeitem"]').map((row) => row.getBoundingClientRect().height);
  const beside = tree === undefined ? opened === null && treeButton(stage) === null && near(box.width, width)
    : byItself === opened && near(tree.right, box.left) && near(tree.top, box.top) && near(tree.height, box.height)
      && near(tree.width + box.width, width) && new Set(rows).size === 1 && rows[0] === 24;
  return {
    name: opened === null ? `no tree and no button at ${width}px`
      : `the tree is beside the diff at ${width}px, ${opened ? 'by itself' : 'once opened'}, and headers stick`,
    pass: beside && near(header.top, box.top) && layouts(stage).join() === layout,
    measured: { byItself, tree: tree?.width, list: box.width, layout: layouts(stage), headerTop: header.top, top: box.top,
      rowHeights: [...new Set(rows)] },
  };
}

/** Scrolls the diff through every file: the tree marks the one at the top, in view, and nothing else scrolls. */
async function follows(): Promise<Check> {
  const stage = await show(NAMED, NESTED, false, 1_200);
  const list = scroller(stage);
  const tree = treeOf(stage)!;
  const wrong: unknown[] = [];
  const seen = new Set<string>();
  for (let step = 0; step < 400 && list.scrollTop + list.clientHeight < list.scrollHeight - 1; step += 1) {
    list.scrollTop += 300;
    await settleFrame();
    await settleFrame();
    const top = list.getBoundingClientRect().top;
    const read = all(list, 'li').find((row) => {
      const box = row.getBoundingClientRect();
      return box.top <= top + 0.5 && box.bottom > top + 0.5;
    });
    const row = currentRow(stage);
    const name = read?.getAttribute('aria-label')?.split(',')[0];
    const box = row?.getBoundingClientRect();
    const view = tree.getBoundingClientRect();
    seen.add(name ?? '');
    if (row?.title.split('\n')[0] !== name || box === undefined || box.top < view.top - 0.6 || box.bottom > view.bottom + 0.6) {
      wrong.push({ step, name, marked: row?.title, box, view });
    }
  }
  return {
    name: 'the tree marks the file at the top, in view, as the diff scrolls through them all',
    pass: wrong.length === 0 && seen.size > 25 && tree.scrollTop > 0 && window.scrollY === 0,
    measured: { files: seen.size, treeScroll: tree.scrollTop, wrong: wrong.slice(0, 3) },
  };
}

/** A press on a file far down, and on the short last one. */
async function chosen(): Promise<Check> {
  const stage = await show(NAMED, [...NESTED, { ...record(99, 3), path: 'z/last.ts' }], false, 1_200);
  const list = scroller(stage);
  const seen: unknown[] = [];
  let pass = true;
  for (const name of ['step-15.ts', 'item-list.ts', 'last.ts', 'main.ts']) {
    all(stage, '[role="treeitem"]').find((row) => row.getAttribute('aria-label')!.startsWith(name))!.click();
    await settleLayout();
    const row = all(list, 'li').find((each) => each.getAttribute('aria-label')!.includes(`/${name}`));
    const down = row === undefined ? null : one(row, 'h3').getBoundingClientRect().top - list.getBoundingClientRect().top;
    const marked = currentRow(stage)?.getAttribute('aria-label');
    const atEnd = near(list.scrollTop + list.clientHeight, list.scrollHeight);
    pass &&= down !== null && (near(down, 0) || (name === 'last.ts' && atEnd)) && marked?.startsWith(name) === true;
    seen.push({ name, down, marked, atEnd });
  }
  return { name: 'a file chosen in the tree has its header at the top, and is the one marked', pass, measured: seen };
}

async function treeKeepsLine(): Promise<Check> {
  const stage = await show(NAMED, NESTED, false, 1_000);
  const list = await midFile(stage);
  const middle = () => all(list, '.combine-view__diff-row[data-new-line]')
    .filter((row) => row.getBoundingClientRect().top >= list.getBoundingClientRect().top + 28);
  const row = middle()[0]!;
  const file = row.closest('li')!.dataset.viewIndex;
  const line = row.dataset.newLine;
  const down = () => one(list, `li[data-view-index="${file}"] .combine-view__diff-row[data-new-line="${line}"]`)
    .getBoundingClientRect().top - list.getBoundingClientRect().top;
  const seen = [{ layout: layouts(stage), down: down() }];
  for (let toggle = 0; toggle < 2; toggle += 1) {
    treeButton(stage)!.click();
    await settleLayout();
    seen.push({ layout: layouts(stage), down: down() });
  }
  return {
    name: 'the line being read is kept as the tree opens and closes at 1,000px',
    pass: seen.map((each) => each.layout.join()).join() === 'two,one,two'
      && seen.every((each) => Math.abs(each.down - seen[0]!.down) < 1.5),
    measured: seen,
  };
}

/** Overlay scrollbars take the clicks on a scroller's last 17px while they show, as after a scroll. */
async function ticksClear(): Promise<Check> {
  const stage = await show(NAMED, NESTED, false, 1_200);
  await midFile(stage);
  const seen: unknown[] = [];
  let pass = true;
  for (const host of [treeOf(stage)!, scroller(stage)]) {
    host.scrollTop += 60;
    await settleFrame();
    await settleFrame();
    const view = host.getBoundingClientRect();
    const ticks = all(host, 'button.combine-view__diff-viewed').filter((each) => {
      const box = each.getBoundingClientRect();
      return box.top >= view.top && box.bottom <= view.bottom;
    });
    const covered = ticks.flatMap((tick) => {
      const box = tick.getBoundingClientRect();
      return Array.from({ length: Math.floor(box.width) }, (_, x) => Math.ceil(box.left) + x)
        .flatMap((x) => {
          const hit = document.elementFromPoint(x, Math.round(box.top + box.height / 2));
          return tick.contains(hit) ? [] : [{ fromRight: box.right - x, hit: hit?.className }];
        });
    });
    const gap = Math.min(...ticks.map((tick) => view.right - tick.getBoundingClientRect().right));
    pass &&= ticks.length > 0 && covered.length === 0 && gap >= 18;
    seen.push({ host: host.className, ticks: ticks.length, covered: covered.length, first: covered[0], gap,
      scrollbar: host.offsetWidth - host.clientWidth });
  }
  return { name: 'no scrollbar covers a tick in the tree or in a header', pass, measured: seen };
}

/** In a narrow tree the counts go before any of the name does. */
async function namesFirst(): Promise<Check> {
  const stage = await show(NAMED, NESTED, false, 800);
  treeButton(stage)!.click();
  await settleLayout();
  const rows = all(stage, '[role="treeitem"]').filter((row) => row.querySelector('.combine-view__diff-tree-counts') !== null)
    .map((row) => {
      const label = one(row, '.combine-view__diff-tree-label').getBoundingClientRect();
      const name = one(row, '.combine-view__diff-tree-name');
      const counts = one(row, '.combine-view__diff-tree-counts').getBoundingClientRect();
      return { name: name.textContent, cut: name.scrollWidth > name.clientWidth, shown: counts.top < label.bottom,
        whole: counts.right <= label.right + 0.6, nameWidth: name.getBoundingClientRect().width, label: label.width };
    });
  return {
    name: 'a name in a narrow tree has the whole row before the counts show',
    pass: rows.some((row) => row.shown) && rows.some((row) => row.cut)
      && rows.every((row) => (row.shown ? !row.cut && row.whole : near(row.nameWidth, row.label))),
    measured: { rows: rows.length, cut: rows.filter((row) => row.cut), hidden: rows.filter((row) => !row.shown).length },
  };
}

/** A very narrow header cuts its counts before the Viewed button. */
async function narrowHeader(): Promise<Check> {
  const view = { node: 'list', item: { ...FILE, truncated: '/truncated' } };
  const stage = await show(view, [{ ...NESTED[0]!, additions: 12_345, deletions: 6_789, truncated: true }, NESTED[1]!], false, 240);
  const header = one(fileRow(stage, 0), 'h3');
  const viewed = one(header, '.combine-view__diff-viewed').getBoundingClientRect();
  const toggle = one(header, 'button');
  const past = all(toggle, 'span').filter((each) => each.getBoundingClientRect().right > viewed.left + 0.5).length;
  return {
    name: 'a header 240px wide paints nothing over its Viewed button',
    pass: past > 0 && getComputedStyle(toggle).overflowX === 'hidden'
      && toggle.getBoundingClientRect().right <= viewed.left + 0.5,
    measured: { past, toggle: toggle.getBoundingClientRect(), viewed },
  };
}

/** Tab goes from a file's row into its lines, and Shift+Tab back, without moving the reader. */
async function tabStays(): Promise<Check> {
  const stage = await show(BARE, [record(1, 150), record(2, 8), record(3, 150)]);
  await settleLayout();
  const list = scroller(stage);
  const seen: { at: string; into: number; back: number }[] = [];
  /** Presses Tab as a page can: where nothing stops the key, the engine focuses `next` and scrolls to it. */
  const tab = async (next: HTMLElement, shiftKey: boolean) => {
    const from = list.scrollTop;
    const init = { key: 'Tab', shiftKey, bubbles: true, cancelable: true };
    if (document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', init))) next.focus();
    await settle();
    return document.activeElement === next ? list.scrollTop - from : NaN;
  };
  const second = () => parseFloat(fileRow(stage, 1).style.top);
  for (const [at, index, top] of [['the top', 0, () => 0], ['a short file above', 1, () => second() + 100],
    ['a short file below', 1, () => second() - 450], ['mid-file', 0, () => 700]] as const) {
    await scrollTo(list, top());
    const row = fileRow(stage, index);
    row.focus({ preventScroll: true });
    await settle();
    await scrollTo(list, top());
    const region = one(row, '[role="region"]');
    seen.push({ at, into: await tab(region, false), back: await tab(row, true) });
  }
  return {
    name: "Tab from a file's row into its lines, and Shift+Tab back, scroll nothing",
    pass: seen.every(({ into, back }) => into === 0 && back === 0),
    measured: seen,
  };
}

/** A press with Shift that goes on as a drag extends the selection until the button is let go. */
async function shiftDrag(width: number): Promise<Check> {
  const stage = await show(BARE, [record(1, 8), record(2, 8)], false, width);
  await settleLayout();
  const text = (index: number, line: number) => all(fileRow(stage, index),
    '.combine-view__diff-code:not([data-side="old"]) > .combine-view__diff-text')[line]!;
  const point = (element: HTMLElement) => {
    const box = element.getBoundingClientRect();
    return [box.left + 40, box.top + 9] as const;
  };
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  pressAt(text(0, 0), ...point(text(0, 0)), false);
  const send = (type: string, element: HTMLElement, buttons: number) => {
    const [clientX, clientY] = point(element);
    return element.dispatchEvent(new MouseEvent(type, {
      bubbles: true, cancelable: true, shiftKey: true, button: 0, buttons, clientX, clientY, detail: 1,
    }));
  };
  send('mousedown', text(0, 2), 1);
  const seen = [];
  for (const [index, line] of [[0, 4], [1, 3], [0, 1]] as const) {
    send('mousemove', text(index, line), 1);
    seen.push(text(index, line).contains(selection.focusNode));
  }
  send('mouseup', text(0, 1), 0);
  send('mousemove', text(1, 5), 0);
  const after = text(0, 1).contains(selection.focusNode);
  const from = text(0, 0).contains(selection.anchorNode);
  selection.removeAllRanges();
  return {
    name: `a Shift-press that goes on as a drag extends the selection until it ends, at ${width}px`,
    pass: seen.every(Boolean) && after && from,
    measured: { layout: layouts(stage), seen, after, from },
  };
}

/** Code scrolled sideways ends short of the signs, and each side of a change has its bar, clear of the sign. */
async function edges(width: number): Promise<Check> {
  const stage = await show(BARE, PAIRS, false, width);
  await settleLayout();
  one(fileRow(stage, 0), '.combine-view__diff-scroll').scrollLeft = 200;
  await settle();
  const gaps: number[] = [];
  const bars = new Set<string>();
  const signs = new Set<string>();
  for (const row of all(fileRow(stage, 0), '.combine-view__diff-row:not([data-kind="context"])')) {
    for (const sign of all(row, '.combine-view__diff-sign:not([data-filler])')) {
      const { side } = sign.dataset;
      const code = one(row, side === undefined ? '.combine-view__diff-code' : `.combine-view__diff-code[data-side="${side}"]`);
      const [a, b] = [sign.getBoundingClientRect(), code.getBoundingClientRect()];
      // Code is cut at its cell's edge.
      gaps.push(side === 'old' ? a.left - (b.left + code.clientLeft + code.clientWidth) : b.left + code.clientLeft - a.right);
      const number = side === undefined ? one(row, '.combine-view__diff-num') : one(row, `.combine-view__diff-num[data-side="${side}"]`);
      bars.add(`${row.dataset.kind} ${side ?? '-'}: ${/3px 0px 0px 0px inset/.test(getComputedStyle(number).boxShadow)}`);
      if (side !== undefined) signs.add(getComputedStyle(sign).textAlign);
    }
  }
  return {
    name: `code scrolled sideways stays clear of the signs, which have a bar on each changed side, at ${width}px`,
    pass: gaps.length > 5 && Math.min(...gaps) >= 3.5 && [...bars].every((bar) => bar.endsWith('true'))
      && [...signs].every((align) => align === 'center'),
    measured: { layout: layouts(stage), rows: gaps.length, least: Math.min(...gaps), bars: [...bars], signs: [...signs] },
  };
}

/** The popup is as tall as its content up to its limit, and at most 960px wide. */
async function treeInModal(records: readonly unknown[], name: string): Promise<Check> {
  const stage = await show(NAMED, records, true, 960);
  // As tall as its content, as the app lays it out.
  Object.assign(one(stage, '.detail-modal').style, { height: 'auto', maxHeight: '100%' });
  await settleLayout();
  const closed = one(stage, '.combine-view__diff-frame').getBoundingClientRect().height;
  treeButton(stage)!.click();
  await settleLayout();
  const scrollers = all(stage, '*').filter((element) =>
    element.scrollHeight > element.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(element).overflowY))
    .map((element) => element.className);
  const list = scroller(stage).getBoundingClientRect();
  const tree = treeOf(stage)!.getBoundingClientRect();
  const modal = one(stage, '.detail-modal').getBoundingClientRect();
  return {
    name: `the popup scrolls only its diff and its tree, ${name}`,
    pass: scrollers.every((each) => /list-scroll|diff-tree$/.test(each)) && near(tree.height, list.height)
      && list.height > 40 && list.bottom <= modal.bottom,
    measured: { scrollers, closed, list: list.height, tree: tree.height, modal: modal.height },
  };
}

const frame = () => new Promise<void>((done) => { requestAnimationFrame(() => setTimeout(done, 0)); });
const round = (ms: number) => Math.round(ms * 10) / 10;

/** Runs after the frame now being drawn has been painted. */
const afterPaint = () => new Promise<void>((done) => {
  const channel = new MessageChannel();
  channel.port1.onmessage = () => done();
  channel.port2.postMessage(null);
});
const nextFrame = () => new Promise<void>((done) => { requestAnimationFrame(() => done()); });
/** Lets what the last step left to do be done before the next is timed. */
const settleFrame = () => nextFrame().then(afterPaint);

/**
 * From an act at the start of a frame, through React's render and the layout, to that frame's
 * paint, or to the paint of the first frame that has what the act asked for. No wait for the first
 * frame is counted.
 */
async function painted(act: () => void, there: () => boolean): Promise<{ ms: number; frames: number }> {
  await nextFrame();
  const from = performance.now();
  flushSync(act);
  await afterPaint();
  let frames = 1;
  for (; !there() && frames < 30; frames += 1) {
    await nextFrame();
    await afterPaint();
  }
  return { ms: there() ? round(performance.now() - from) : Infinity, frames };
}

/** One file at about the loader's cap, one character to a line. */
const CAPPED = {
  path: 'src/example/capped.ts',
  patch: ['@@ -0,0 +1,28000 @@', ...Array.from({ length: 28_000 }, () => '+x'), ''].join('\n'),
};
const CROWD = Array.from({ length: 300 }, (_, file) => ({
  path: `src/example/crowd/file-${file}.ts`,
  patch: ['@@ -0,0 +1,100 @@', ...Array.from({ length: 100 }, (_, at) => `+let a${at} = ${file};`), ''].join('\n'),
}));
const LONG = {
  path: 'src/example/long.ts',
  patch: ['@@ -0,0 +1,450 @@', ...Array.from({ length: 450 }, (_, at) => `+const s${at} = "${'long '.repeat(36)}";`), '']
    .join('\n'),
};

const lineNumbers = () => all(host, '.combine-view__diff-row[data-new-line]');
const chunkIds = () => all(host, '.combine-view__diff-chunk').map((chunk) => chunk.dataset.chunk!);

function draw(records: readonly unknown[], width = WIDE) {
  drawn += 1;
  flushSync(() => root.render(null));
  return painted(() => root.render(
    <div key={drawn} style={{ width, height: 520, display: 'flex', flexDirection: 'column' }}>
      <section className="data-panel" data-fill="true">
        <div className="data-panel-content" data-fill="true">
          <Comments><View view={BARE} records={records} nowMs={0} zone={0} /></Comments>
        </div>
      </section>
    </div>,
  ), () => host.querySelector('h3') !== null);
}

/**
 * Scrolls an opened file through by its scroll position, timing each step that mounts a chunk. React
 * renders a scroll in a task of its own, not at once, so the work is timed to that task and the
 * layout after it, and the next frame's paint is added: all of the work and none of the waiting.
 */
async function mounts(times: number[], step: number, steps: number) {
  const list = one(host, '.combine-view__list-scroll');
  for (let at = 0; at < steps; at += 1) {
    const before = new Set(chunkIds());
    await nextFrame();
    const from = performance.now();
    list.scrollTop += step;
    list.dispatchEvent(new Event('scroll'));
    // Task by task until the chunk is there; a step that mounts none gives up.
    let added = 0;
    while (added === 0 && performance.now() - from < 50) {
      await afterPaint();
      added = chunkIds().filter((id) => !before.has(id)).length;
    }
    void host.offsetHeight;
    const rendered = performance.now() - from;
    await nextFrame();
    const painting = performance.now();
    await afterPaint();
    // A step that mounts more than one counts each as its share.
    for (let chunk = 0; chunk < added; chunk += 1) times.push(round((rendered + performance.now() - painting) / added));
    await settleFrame();
  }
}

async function timing() {
  const checks: Check[] = [];
  const add = (name: string, ms: number, target: number, more: object = {}) => {
    checks.push({ name, pass: ms <= target, measured: { ms, target, ...more } });
  };
  for (const [name, records] of [['the capped file', [CAPPED]], ['300 files', CROWD], ['long lines', [LONG]]] as const) {
    const from = performance.now();
    for (const each of records) parseDiff(each.patch, false);
    add(`parse: ${name}`, round(performance.now() - from), 100);
  }
  const crowd = await draw(CROWD);
  add('first draw: 300 files', crowd.ms, 100, { frames: crowd.frames, lines: lineNumbers().length });
  await settleLayout();
  const chunkTimes: number[] = [];
  for (const [name, each] of [['the capped file', CAPPED], ['long lines', LONG]] as const) {
    const first = await draw([each]);
    add(`first draw: ${name}`, first.ms, 100, { frames: first.frames });
    await settleLayout();
    const header = one(host, 'h3 > button');
    if (header.getAttribute('aria-expanded') === 'false') {
      const open = await painted(() => header.click(), () => lineNumbers().length > 0);
      add(`opening a file: ${name}`, open.ms, 100, { frames: open.frames, lines: lineNumbers().length });
      await settleLayout();
    }
    const more = host.querySelector<HTMLElement>('.combine-view__diff-more');
    if (more) {
      const height = () => one(host, '.combine-view__diff-lines').getBoundingClientRect().height;
      const before = height();
      const next = await painted(() => more.click(), () => height() > before);
      add(`opening a step: ${name}`, next.ms, 100, { frames: next.frames, height: [before, height()] });
      // Every step the file has, up to ten, so the scroll goes through a large opened file.
      for (let step = 0; step < 8; step += 1) {
        flushSync(() => host.querySelector<HTMLElement>('.combine-view__diff-more')?.click());
        await settle();
      }
    }
    await settleLayout();
    one(host, '.combine-view__list-scroll').scrollTop = 0;
    await settleLayout();
    await mounts(chunkTimes, 900, 100);
  }
  const sorted = [...chunkTimes].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)] ?? Infinity;
  add('mounting a chunk, median', median, 16, { mounts: sorted.length });
  add('mounting a chunk, worst', sorted.at(-1) ?? Infinity, 50, { mounts: sorted.length });

  for (const count of [300, 1_000]) {
    const files = Array.from({ length: count }, (_, at) => ({
      path: `src/area-${Math.floor(at / 30)}/part-${Math.floor(at / 10) % 3}/file-${at}.ts`, status: 'Modified',
      additions: at, deletions: 3, patch: CROWD[at % CROWD.length]!.patch,
    }));
    // Without the tree first, so that opening it is timed apart from drawing the files.
    const first = await draw(files, WIDE);
    await settleLayout();
    const opening: number[] = [];
    for (let pass = 0; pass < 5; pass += 1) {
      const open = await painted(() => treeButton(host)!.click(), () => treeOf(host) !== null);
      opening.push(open.ms);
      await settleLayout();
      if (pass < 4) {
        treeButton(host)!.click();
        await settleLayout();
      }
    }
    add(`opening the tree: ${count} files, median`, [...opening].sort((a, b) => a - b)[2]!, 50,
      { all: opening, drawn: all(host, '[role="treeitem"]').length, firstDraw: first.ms });
    const list = one(host, '.combine-view__list-scroll');
    const moves: number[] = [];
    for (let step = 0; step < 40; step += 1) {
      const before = currentRow(host);
      await nextFrame();
      const from = performance.now();
      list.scrollTop += 1_900;
      list.dispatchEvent(new Event('scroll'));
      while (currentRow(host) === before && performance.now() - from < 200) await afterPaint();
      void host.offsetHeight;
      const rendered = performance.now() - from;
      await nextFrame();
      const painting = performance.now();
      await afterPaint();
      moves.push(round(rendered + performance.now() - painting));
      await settleFrame();
    }
    moves.sort((a, b) => a - b);
    add(`a scroll into another file beside the tree: ${count} files, worst`, moves.at(-1)!, 50, { median: moves[20] });
    one(host, '[role="tree"]').scrollTop = 0;
    await settleLayout();
    const button = all(host, '[role="treeitem"] button')[5]!;
    const marked = await painted(() => button.click(), () => button.getAttribute('aria-pressed') === 'true');
    add(`marking a file in the tree: ${count} files`, marked.ms, 50);
    button.click();
    await settleLayout();
  }

  // One task colours one piece: the densest sources of the size it may have.
  const full = (line: string) => line.repeat(Math.ceil(COLOUR_PIECE_CHARACTERS / line.length))
    .slice(0, COLOUR_PIECE_CHARACTERS - 1);
  const dense: [string, string][] = [
    ['typescript', 'const a = f("b", 1); // c\n'], ['typescript', 'x\n'], ['rust', 'let a: u8 = f("b", 1); // c\n'],
    ['json', '{"a": [1, true, "b"]},\n'], ['bash', 'a="$b" && echo ${c} # d\n'], ['python', 'def a(b="c"): return 1\n'],
    ['yaml', 'a: [1, "b"] # c\n'], ['javascript', 'const a = `b ${c}`;\n'], ['toml', 'a = "b" # c\n'],
    ['c', 'int a = f("b", 1); // c\n'], ['css', '.a #b { color: #fff; }\n'], ['go', 'a := f("b", 1) // c\n'],
    ['markdown', '- **a** `b` [c](d)\n'], ['sql', "select a from b where c = 'd';\n"], ['swift', 'let a = f("b", 1) // c\n'],
    ['dockerfile', 'RUN a "b" # c\n'], ['markdown', `${'['.repeat(COLOUR_LINE_CHARACTERS)}\n`],
    ['dockerfile', `#${' '.repeat(COLOUR_LINE_CHARACTERS - 1)}\n`],
    // Unbroken runs, as long as a coloured line may be.
    ['toml', `${'a'.repeat(COLOUR_LINE_CHARACTERS)}\n`], ['typescript', `${'a'.repeat(COLOUR_LINE_CHARACTERS)}\n`],
    // A word that is matched again from each letter to the end of the blank lines after it.
    ...['typescript', 'c'].map((language): [string, string] => (
      [language, 'a'.repeat(COLOUR_LINE_CHARACTERS).padEnd(COLOUR_PIECE_CHARACTERS, '\n')])),
    // Spaces in a comment, searched again from each one to the end of the line: the slowest found.
    ...['typescript', 'javascript', 'json', 'rust', 'c', 'css', 'go', 'sql', 'swift'].map((language): [string, string] => (
      [language, `/*${' '.repeat(COLOUR_LINE_CHARACTERS - 2)}\n`])),
  ];
  const tasks = dense.map(([language, line], at) => {
    const source = `${full(line)}${at % 10}`;
    const from = performance.now();
    colourLines(source, language);
    return { language, line: line.trim().slice(0, 40), ms: round(performance.now() - from) };
  });
  add('one highlight task', Math.max(...tasks.map((task) => task.ms)), 50, { characters: COLOUR_PIECE_CHARACTERS, tasks });
  flushSync(() => root.render(null));
  return checks;
}

/** A drag over the numbers picks what is under it, and offering that moves nothing. */
async function picking(width: number): Promise<Check> {
  const before = offered;
  const boxes: string[] = [];
  let stage = host;
  for (offered of [false, true]) {
    stage = await show(BARE, PAIRS, false, width);
    boxes.push(JSON.stringify(all(fileRow(stage, 0), '.combine-view__diff-row > *').slice(0, 300).map((cell) => {
      const { left, top, width: wide, height } = cell.getBoundingClientRect();
      return [left, top, wide, height].map(round);
    })));
  }
  const cell = (n: number) => all(one(fileRow(stage, 0), `.combine-view__diff-row[data-new-line="${n}"]`), '.combine-view__diff-num[data-n]').at(-1)!;
  const at = (type: string, on: HTMLElement, buttons: number) => {
    const box = on.getBoundingClientRect();
    on.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, buttons, clientX: box.left + 5, clientY: box.top + 9 }));
  };
  at('mousedown', cell(4), 1);
  at('mousemove', cell(9), 1);
  await settle();
  const marked = () => all(stage, '.combine-view__diff-num[data-picked]').map((each) => each.dataset.n);
  const during = marked();
  at('mouseup', cell(9), 0);
  await settle();
  const last = picks.at(-1);
  const after = marked();
  const selected = document.getSelection()!.toString();
  const layout = layouts(stage);
  offered = before;
  return {
    name: `a drag over numbers picks lines and moves nothing, at ${width}px`,
    pass: boxes[0] === boxes[1] && during.join() === '4,5,6,7,8,9' && after.join() === during.join()
      && last?.side === 'new' && last.start === 4 && last.end === 9 && selected === '',
    measured: { layout, same: boxes[0] === boxes[1], during, after, last, selected },
  };
}

/** Lines of a made-up patch as a comment anchors them, found again by their text. */
function anchorAt(file: { path: string; patch: string }, side: 'old' | 'new', start: number, end = start): DiffAnchor {
  let n = 0;
  const lines = file.patch.split('\n').slice(1).filter((line) => line !== '' && line[0] !== (side === 'new' ? '-' : '+'))
    .flatMap((line) => ((n += 1) >= start && n <= end ? [{ text: line.slice(1), changed: false, cut: false }] : []));
  return { type: 'diff', path: file.path, side, section: 0, start, end, blob: '', lines, subject: null, lost: false };
}
function cardAt(id: number, anchor: DiffAnchor, over: Partial<DiffCard> = {}): DiffCard {
  return {
    id: String(id) as DecimalU64, anchor, text: 'Return early only when max is set.', label: 'Not sent', said: null, note: null,
    buttons: [{ action: 'edit', label: 'Edit' }, { action: 'remove', label: 'Delete' }, { action: 'send_draft', label: 'Send to codex' }],
    finished: false, waiting: false, ...over,
  };
}

const LONG_TEXT = `${'This paragraph goes on for a while, to fill more than the lines a card has. '.repeat(12)}\n${'unbroken'.repeat(40)}`;
const DROP = { action: 'close', label: 'Drop request' } as const;
const STATES: DiffCard[] = [
  cardAt(1, { ...anchorAt(PAIRS[0]!, 'new', 2, 3), blob: 'c1c1c1c', lines: [
    { text: 'const gone = wait;', changed: true, cut: false }, { text: `return ${'very '.repeat(60)}long;`, changed: true, cut: true },
  ] }),
  cardAt(2, anchorAt(PAIRS[0]!, 'new', 2, 3)),
  cardAt(3, anchorAt(PAIRS[0]!, 'new', 3), { label: 'Working', note: 'Reading the tests', buttons: [DROP] }),
  cardAt(4, anchorAt(PAIRS[0]!, 'old', 3), {
    label: 'codex asks', waiting: true, said: { by: 'codex', text: 'Should max stay optional, or do all callers pass it?' },
    buttons: [DROP, { action: 'answer', label: 'Answer' }],
  }),
  cardAt(5, anchorAt(PAIRS[0]!, 'new', 5), {
    label: 'Done', finished: true, said: { by: 'codex', text: 'Done. The check now needs max to be positive, and the tests cover zero and none.' },
    buttons: [{ action: 'remove', label: 'Remove' }],
  }),
  cardAt(6, anchorAt(PAIRS[0]!, 'new', 7), {
    text: LONG_TEXT, label: 'Sent to codex', said: { by: 'codex', text: LONG_TEXT }, buttons: [DROP],
  }),
];

/** Cards stay in the panel and on their side, and take the room they are laid out with. */
async function cardLayout(width: number, wrapped: boolean): Promise<Check> {
  offered = true;
  cards = STATES;
  const stage = await show(BARE, PAIRS, false, width);
  if (wrapped) await toggleWrap(stage);
  const file = fileRow(stage, 0);
  const lines = one(file, '.combine-view__diff-lines').getBoundingClientRect();
  const rects = () => all(file, '[data-comment]').map((each) => each.getBoundingClientRect());
  const before = rects();
  const inside = before.every((box) => box.left >= lines.left && box.right <= lines.right + 0.6 && box.width > 100);
  const two = one(file, '.combine-view__diff').dataset.layout === 'two';
  const sided = !two || all(file, '[data-cards] > [data-on]').every((each) => {
    const box = each.getBoundingClientRect();
    const middle = (lines.left + lines.right) / 2;
    return each.dataset.on === 'old' ? box.right <= middle : box.left >= middle;
  });
  const chunks = all(file, '.combine-view__diff-chunk').map((each) => each.getBoundingClientRect());
  const joined = chunks.every((box, at) => at === 0 || near(box.top, chunks[at - 1]!.bottom));
  const next = near(fileRow(stage, 0).getBoundingClientRect().bottom, fileRow(stage, 1).getBoundingClientRect().top);
  const strip = file.querySelector<HTMLElement>('.combine-view__diff-scroll');
  if (strip !== null) strip.scrollLeft = 150;
  await settle();
  const after = rects();
  const still = before.every((box, at) => near(box.left, after[at]!.left) && near(box.top, after[at]!.top));
  const more = all(file, '[data-comment]').filter((each) => all(each, 'button').some(({ textContent }) => textContent === 'Show all'))
    .map((each) => each.dataset.comment);
  const spill = all(file, '[data-comment], [data-comment] button').filter((each) => {
    const card = each.closest('[data-comment]')!.getBoundingClientRect();
    return each.scrollWidth > each.clientWidth + 1 || each.getBoundingClientRect().right > card.right + 0.6;
  }).length;
  cards = [];
  offered = QUERY.has('comments');
  return {
    name: `cards stay in view, on their side and in their room, at ${width}px${wrapped ? ', wrapped' : ''}`,
    pass: inside && sided && joined && next && still && spill === 0 && more.join() === '5,6',
    measured: { inside, two, sided, joined, next, still, spill, more, heights: before.map((box) => round(box.height)) },
  };
}

/** A card above, at or below the line being read, and one that grows, moves it nowhere; going to one does. */
async function cardsKeepLine(width: number): Promise<Check> {
  offered = true;
  cards = [];
  const stage = await show(BARE, PAIRS, false, width);
  await midFile(stage);
  const list = scroller(stage);
  const header = one(fileRow(stage, 1), 'h3').getBoundingClientRect().bottom;
  const line = all(fileRow(stage, 1), '.combine-view__diff-row[data-new-line]').find((each) => each.getBoundingClientRect().top >= header)!;
  const n = Number(line.dataset.newLine);
  const top = () => all(fileRow(stage, 1), `.combine-view__diff-row[data-new-line="${n}"]`)[0]?.getBoundingClientRect().top ?? NaN;
  const from = top();
  const moved: number[] = [];
  const at = (path: number, start: number, over: Partial<DiffCard> = {}) => cardAt(path * 100 + start, anchorAt(PAIRS[path]!, 'new', start), over);
  for (const next of [
    [at(1, n - 5)], [at(1, n - 5), at(0, 4)], [at(1, n - 5, { text: LONG_TEXT }), at(0, 4)], [at(1, n), at(1, n + 2)],
    [at(1, n - 5, { finished: true })], [],
  ]) {
    flushSync(() => setCards(next));
    await settle();
    moved.push(round(top() - from));
  }
  const far = anchorAt(PAIRS[2]!, 'new', 57);
  flushSync(() => setCards([cardAt(1, far), ...STATES]));
  goTo(far);
  await settleLayout();
  const reached = one(fileRow(stage, 2), '.combine-view__diff-row[data-new-line="57"]').getBoundingClientRect().top;
  const under = one(fileRow(stage, 2), 'h3').getBoundingClientRect().bottom;
  offered = QUERY.has('comments');
  return {
    name: `cards move no line that is being read, and going to a comment shows its line, at ${width}px`,
    pass: moved.every((by) => Math.abs(by) < 1) && near(reached - under, 36),
    measured: { n, moved, reached: round(reached - under), height: list.clientHeight },
  };
}

const REVIEWED = { node: 'list', item: { ...FILE, threads: '/threads' } };
const ago = (hours: number) => new Date(Date.now() - hours * 3_600_000).toISOString();
let comments = 0;
const said = (author: string, body_markdown: string, hours = 50, over: Partial<BoundThread['comments'][number]> = {}) => ({
  author, created_at: ago(hours), url: `https://example.com/pull/12#c${comments += 1}`, body_markdown, cut: false, hidden: false, ...over,
});

/** A thread on the line of the file, or on what it was if `over` says so. */
function threadAt(id: string, file: { path: string; patch: string }, side: 'old' | 'new', start: number, end: number,
  comments: BoundThread['comments'], over: Partial<BoundThread> = {}): BoundThread {
  const { lines } = anchorAt(file, side, start, end);
  return {
    id, url: `https://example.com/pull/12#${id}`, side, start, end, was: { start, end, lines: lines.slice(-20) },
    resolved: false, outdated: false, comments, comments_total: comments.length, ...over,
  };
}
function lost(thread: BoundThread, lines: string[]): BoundThread {
  const { start: _start, end: _end, ...rest } = thread;
  return { ...rest, outdated: true, was: { start: 40, end: 39 + lines.length, lines: lines.map((text) => ({ text, changed: true, cut: false })) } };
}
const RICH = ['This still overflows for a **large base**. Clamp it to the cap, as [the notes on retries](https://example.com/notes) say:', '',
  '```ts', 'const wait = Math.min(cap, base * 2 ** attempt);', 'return jitter(wait, { least: 50, most: cap, seed: request.id, unit: "milliseconds" });', '```', '',
  '- the tests cover only small bases', '- `cap` has no default', '', 'After that it reads well to me.'].join('\n');
const [FIRST, SECOND, THIRD] = PAIRS as [typeof PAIRS[number], typeof PAIRS[number], typeof PAIRS[number]];
const with_ = (file: typeof PAIRS[number], items: BoundThread[], all?: { total: number; loaded: number }) => ({
  ...file, status: 'Modified', additions: 24, deletions: 18, threads: { items, total: items.length, ...(all === undefined ? {} : { all }) },
});
const OPEN_THREADS = [
  lost(threadAt('t1', FIRST, 'new', 1, 1, [said('alice', 'Name the unit: `wait_ms`.', 120)]), ['let wait = base * 2;', 'sleep(wait);']),
  lost(threadAt('t2', FIRST, 'new', 1, 1, [said('bob', 'Typo in the comment.', 130), said('alice', 'Fixed.', 100)], { resolved: true }), ['// reties']),
  (({ start: _s, end: _e, was: _w, ...rest }) => rest)(threadAt('t3', FIRST, 'new', 1, 1, [said('carol', 'Does this file need a test of its own?', 30)])),
  threadAt('t4', FIRST, 'new', 2, 3, [said('alice', RICH, 50), said('dave', 'Agreed.', 40), said('bob', 'And a test, please.', 3)], { comments_total: 5 }),
  threadAt('t5', FIRST, 'old', 3, 3, [said('bob', 'Why did this go?', 26)]),
  threadAt('t6', FIRST, 'new', 5, 5, [said('alice', 'This one was a question about naming, long since settled between us.', 90), said('bob', 'Done.', 80)], { resolved: true }),
  threadAt('t7', FIRST, 'new', 7, 7, [said('ghost', '', 200, { hidden: true }), said('erin', 'Please keep to the code.', 190)]),
];
const REVIEWS = [
  with_(FIRST, OPEN_THREADS, { total: 9, loaded: 9 }),
  with_(SECOND, [threadAt('t8', SECOND, 'new', 12, 12, [said('bob', 'Same here.', 1)])]),
  { path: 'src/example/pairs/moved-away.ts', status: 'Modified', additions: 0, deletions: 0, patch: '', threads: { total: 1, items: [
    lost(threadAt('t9', FIRST, 'new', 1, 1, [said('carol', 'Was this file dropped on purpose?', 20)]), ['export const gone = true;']),
  ] } },
];

const threadCard = (stage: ParentNode, id: string) => stage.querySelector<HTMLElement>(`[data-thread="${id}"]`);

/** Threads keep to the panel, their side and the room they are laid out with, closed and open. */
async function threadLayout(width: number, wrapped: boolean): Promise<Check> {
  offered = true;
  cards = [STATES[1]!];
  const stage = await show(REVIEWED, REVIEWS, false, width);
  if (wrapped) await toggleWrap(stage);
  const found: unknown[] = [];
  for (const open of [false, true]) {
    if (open) {
      for (const id of ['t2', 't4', 't6']) threadCard(stage, id)?.querySelector<HTMLElement>('button[aria-expanded]')!.click();
      await settleLayout();
    }
    const file = fileRow(stage, 0);
    const box = one(file, '.combine-view__diff').getBoundingClientRect();
    const two = one(file, '.combine-view__diff').dataset.layout === 'two';
    for (const card of all(file, '[data-thread]')) {
      const { left, right } = card.getBoundingClientRect();
      const middle = (box.left + box.right) / 2;
      if (left < box.left || right > box.right + 0.6) found.push(['out of the panel', card.dataset.thread, open]);
      if (two && card.closest('[data-cards]') !== null && (card.dataset.on === 'old' ? right > middle : left < middle)) found.push(['on the wrong side', card.dataset.thread]);
      for (const part of all(card, '*')) {
        if (part.getBoundingClientRect().right > right + 0.6 && part.closest('pre, table, .combine-view__diff-quote, .combine-view__diff-thread-line') === null) {
          found.push(['spills', card.dataset.thread, part.className, open]);
        }
      }
    }
    const chunks = all(file, '.combine-view__diff-chunk').map((each) => each.getBoundingClientRect());
    chunks.forEach((each, at) => { if (at > 0 && !near(each.top, chunks[at - 1]!.bottom)) found.push(['a chunk hangs over', at, open]); });
    if (!near(file.getBoundingClientRect().bottom, fileRow(stage, 1).getBoundingClientRect().top)) found.push(['the files overlap or gap', open]);
  }
  const under = threadCard(stage, 't4')!.closest('[data-cards]')!;
  const order = all(under, '[data-thread], [data-comment]').map((each) => each.dataset.thread ?? 'own');
  cards = [];
  offered = QUERY.has('comments');
  return {
    name: `threads stay in view, on their side and in their room, at ${width}px${wrapped ? ', wrapped' : ''}`,
    pass: found.length === 0 && order.indexOf('own') === order.length - 1, measured: { found, order, height: round(threadCard(stage, 't4')!.offsetHeight) },
  };
}

/** The line at the top of the view, and where it is, now and later. */
function lineAtTop(stage: ParentNode) {
  const box = scroller(stage).getBoundingClientRect();
  for (const file of all(stage, '.combine-view__diff')) {
    if (file.getBoundingClientRect().bottom <= box.top) continue;
    const edge = Math.max(box.top, one(file, 'h3').getBoundingClientRect().bottom);
    const line = all(file, '.combine-view__diff-row[data-new-line]').find((each) => each.getBoundingClientRect().top >= edge - 0.6);
    if (line === undefined || line.getBoundingClientRect().top > box.bottom) continue;
    const { key } = file.dataset;
    const n = line.dataset.newLine!;
    return {
      n: Number(n), key,
      top: () => all(stage, '.combine-view__diff').find((each) => each.dataset.key === key)
        ?.querySelector(`.combine-view__diff-row[data-new-line="${n}"]`)?.getBoundingClientRect().top ?? NaN,
    };
  }
  return null;
}

/**
 * Runs once in the next frame, after every other observer has had its say and just before the paint.
 * A frame's callbacks run too early: what changed since the last paint isn't put back yet.
 */
const beforePaint = (then: () => void) => requestAnimationFrame(() => {
  const last = new ResizeObserver(() => {
    last.disconnect();
    then();
  });
  last.observe(document.body);
});

/** The furthest the line gets from where it is, on any frame painted while `act` and what follows it settle. */
async function furthest(line: { top: () => number }, act: () => void): Promise<number> {
  const from = line.top();
  let most = 0;
  let watching = true;
  const watch = () => {
    const by = Math.abs(line.top() - from);
    most = Math.max(most, Number.isNaN(by) ? Infinity : by);
    if (watching) beforePaint(watch);
  };
  act();
  beforePaint(watch);
  await settleLayout();
  watching = false;
  return round(most);
}

/** Threads that come, get replies, are resolved, opened, closed, hidden and go move no line that is read. */
async function threadsKeepLine(width: number): Promise<Check> {
  offered = false;
  const quiet = [with_(FIRST, []), with_(SECOND, []), with_(THIRD, [])];
  const stage = await show(REVIEWED, quiet, false, width);
  await midFile(stage);
  const line = lineAtTop(stage)!;
  const { n } = line;
  const above = (comments: BoundThread['comments'], over: Partial<BoundThread> = {}) => threadAt('above', SECOND, 'new', n - 6, n - 5, comments, over);
  const on = threadAt('on', SECOND, 'new', n, n, [said('bob', RICH)]);
  const top = (id: string, body: string) => lost(threadAt(id, SECOND, 'new', 1, 1, [said('alice', body)]), ['gone();', 'gone();']);
  const steps: Record<string, BoundThread[][]> = {
    'a thread above': [[], [above([said('alice', RICH)])], []],
    'a reply to it': [[], [above([said('alice', RICH), said('bob', `${RICH}\n\nAnother reply.`)])], []],
    'edited': [[], [above([said('alice', 'Short now.'), said('bob', `${RICH}\n\n${RICH}`)])], []],
    'resolved': [[], [above([said('alice', 'Short now.')], { resolved: true })], []],
    'on the line, and one at the top of the file': [[], [top('t', RICH), on], []],
    'a hundred in the file above': [Array.from({ length: 100 }, (_, at) => threadAt(`f${at}`, FIRST, 'new', at + 1, at + 1, [said('alice', at % 2 ? RICH : 'Short.')])), [on], []],
    'gone': [[], [], []],
  };
  const moved: Record<string, number> = {};
  for (const [name, [a, b, c]] of Object.entries(steps)) {
    moved[name] = await furthest(line, () => void show(REVIEWED, [with_(FIRST, a!), with_(SECOND, b!), with_(THIRD, c!)], false, width, true));
  }
  // That this check sees a jump at all: one of 40px, for a few frames.
  const nudged = one(stage, '.combine-view__list-scroll > ul');
  const seen = await furthest(line, () => {
    nudged.style.transform = 'translateY(40px)';
    // By frames, not by time: a busy machine may paint none in a while.
    beforePaint(() => beforePaint(() => beforePaint(() => { nudged.style.transform = ''; })));
  });
  // A picture or a font that comes late: nothing of the app's draws again for it.
  await show(REVIEWED, [with_(FIRST, []), with_(SECOND, [above([said('alice', RICH)])]), with_(THIRD, [])], false, width, true);
  await settleLayout();
  moved['a card that grows by itself'] = await furthest(line, () => {
    setTimeout(() => { one(threadCard(stage, 'above')!, '.combine-markdown').style.paddingTop = '37px'; threadCard(stage, 'above')!.style.paddingBottom = '40px'; }, 60);
  });
  // By hand: the line above the card stays as it opens and closes.
  await show(REVIEWED, [with_(FIRST, []), with_(SECOND, [threadAt('hand', SECOND, 'new', n + 3, n + 3, [said('alice', RICH), said('bob', RICH), said('carol', RICH)])]), with_(THIRD, [])], false, width, true);
  await settleLayout();
  const button = () => threadCard(stage, 'hand')!.querySelector<HTMLElement>('button[aria-expanded]')!;
  const list = scroller(stage);
  // The card's head is just under the header, so the first line in sight is below the card.
  await scrollTo(list, list.scrollTop + threadCard(stage, 'hand')!.getBoundingClientRect().top - one(fileRow(stage, 1), 'h3').getBoundingClientRect().bottom - 2);
  await settleLayout();
  const card = { top: () => threadCard(stage, 'hand')!.getBoundingClientRect().top };
  moved['opened by hand'] = await furthest(card, () => button().click());
  moved['closed by hand'] = await furthest(card, () => button().click());
  button().click();
  await settleLayout();
  // Closed from its lower end: the card comes back under the header.
  await scrollTo(list, list.scrollTop + button().getBoundingClientRect().top - list.getBoundingClientRect().top - 200);
  await settleLayout();
  button().click();
  await settleLayout();
  moved['closed from its end, off the header'] = round(Math.abs(card.top() - one(fileRow(stage, 1), 'h3').getBoundingClientRect().bottom));
  const now = lineAtTop(stage)!;
  one(stage, '.combine-view__diff-reviews').click();
  await settleLayout();
  const hiddenAll = all(stage, '[data-thread]').length === 0;
  one(stage, '.combine-view__diff-reviews').click();
  await settleLayout();
  offered = QUERY.has('comments');
  return {
    name: `threads move no line that is being read, on any frame, at ${width}px`,
    pass: hiddenAll && seen === 40 && Object.values(moved).every((by) => by < 1.5) && Number.isFinite(now.top()), measured: { n, seen, moved, hiddenAll },
  };
}

/** A folded file above, and one folded while its threads change. */
async function threadsWhereFolded(width: number): Promise<Check> {
  const quiet = [with_(FIRST, []), with_(SECOND, []), with_(THIRD, [])];
  const stage = await show(REVIEWED, quiet, false, width);
  one(fileRow(stage, 0), 'h3 > button').click();
  await settleLayout();
  await midFile(stage);
  const list = scroller(stage);
  await scrollTo(list, parseFloat(fileRow(stage, 1).style.top) + 900);
  const line = lineAtTop(stage)!;
  const many = (file: typeof FIRST, id: string) => Array.from({ length: 30 }, (_, at) => threadAt(`${id}${at}`, file, 'new', at + 1, at + 1, [said('alice', RICH)]));
  const moved = [
    await furthest(line, () => void show(REVIEWED, [with_(FIRST, many(FIRST, 'a')), with_(SECOND, []), with_(THIRD, many(THIRD, 'c'))], false, width, true)),
  ];
  const folded = one(fileRow(stage, 0), '.combine-view__diff').querySelectorAll('[data-thread]').length;
  const count = one(fileRow(stage, 0), '.combine-view__diff-reviewed').textContent;
  return {
    name: `threads of a folded file are counted and move nothing, at ${width}px`,
    pass: moved.every((by) => by < 1.5) && folded === 0 && count === '30', measured: { line: line.key, moved, folded, count },
  };
}

/** 5,000 lines with 100 threads of many heights, read upwards and downwards: a frame moves by what was scrolled. */
async function threadsScrolled(width: number): Promise<Check> {
  offered = false;
  const file = {
    path: 'src/example/five-thousand.ts',
    patch: ['@@ -1,5000 +1,5000 @@', ...Array.from({ length: 5_000 }, (_, at) => ` const value_${at} = ${at};`), ''].join('\n'),
  };
  const items = Array.from({ length: 100 }, (_, at) => threadAt(`s${at}`, file, 'new', at * 50 + 20, at * 50 + 20,
    [said('alice', [RICH, 'Short.', `${'A longer paragraph that goes on. '.repeat(8)}\n\n> quoted\n\n1. one\n2. two`][at % 3]!), ...(at % 2 ? [said('bob', `Reply ${at}. ${RICH}`)] : [])],
    { resolved: at % 7 === 0 }));
  const stage = await show(REVIEWED, [with_(file, items), with_(SECOND, [])], false, width);
  one(stage, 'h3 > button').click();
  await settleLayout();
  for (let step = 0; step < 9; step += 1) {
    host.querySelector<HTMLElement>('.combine-view__diff-more')!.click();
    await settle();
  }
  const list = scroller(stage);
  await scrollTo(list, 60_000);
  await settleLayout();
  const frame = () => new Promise<void>((done) => { beforePaint(done); });
  let worst = 0;
  let jumps = 0;
  let frames = 0;
  const seen = new Set<string>();
  for (const by of [-90, 90, -300]) {
    for (let step = 0; step < (by === -300 ? 140 : 220); step += 1) {
      const line = lineAtTop(stage);
      const from = line?.top() ?? NaN;
      list.scrollTop += by;
      await frame();
      for (const card of all(stage, '[data-thread]')) seen.add(card.dataset.thread!);
      const off = Math.abs((line?.top() ?? NaN) - from + by);
      if (Number.isNaN(off)) continue;
      frames += 1;
      worst = Math.max(worst, off);
      if (off > 1.5) jumps += 1;
    }
  }
  await settleLayout();
  const line = lineAtTop(stage)!;
  // Everything the reviewers said is new: every card and every height, the ones above too.
  const changed = await furthest(line, () => void show(REVIEWED, [with_(file, items.map((item) => ({
    ...item, comments: [said('alice', `${item.id} ${RICH}`), said('bob', 'Again.')], comments_total: 2, resolved: false,
  }))), with_(SECOND, [])], false, width, true));
  return {
    name: `5,000 lines with 100 threads scroll by what was scrolled, and a refresh moves nothing, at ${width}px`,
    pass: worst < 1.5 && frames > 300 && seen.size > 30 && changed < 1.5, measured: { frames, worst: round(worst), jumps, cards: seen.size, changed },
  };
}

/** A panel's memory for the lists drawn one after the other, as each result has a list of its own. */
function memoryOf(records: readonly { path: string }[], name: string): ViewSites {
  const memory = new PanelSites('host' as HostId, '/work', name, () => undefined, null);
  return {
    site: () => memory.site('kind', ''), pending: () => memory.pending,
    keyAt: (at) => records[Number(at.slice(1))]?.path ?? null, focused: new Map(),
  };
}

/** New results, and another width, while only threads are in sight: the words being read stay where they are. */
async function threadsHoldPlace(width: number): Promise<Check> {
  offered = false;
  const tall = threadAt('tall', SECOND, 'new', 30, 30, Array.from({ length: 10 }, (_, at) => said('alice', `${at}. ${RICH}\n\n${LONG_TEXT}`)));
  const stack = Array.from({ length: 14 }, (_, at) => lost(threadAt(`k${at}`, SECOND, 'new', 1, 1, [said('bob', `Outdated ${at}. ${RICH}`)]), ['gone();', 'gone();']));
  const measured: Record<string, unknown> = {};
  let pass = true;
  const read = async (name: string, records: { path: string }[], id: string, open: boolean, downs: number[]) => {
    const sites = memoryOf(records, `${name}-${width}`);
    let stage = await show(REVIEWED, records, false, width, false, sites);
    await midFile(stage);
    const reach = async (down: number) => {
      for (let step = 0; step < 40; step += 1) {
        const card = threadCard(stage, id);
        const list = scroller(stage);
        const by = card === null ? -200 : card.getBoundingClientRect().top - list.getBoundingClientRect().top + down;
        if (card !== null && Math.abs(by) < 1) return;
        await scrollTo(list, list.scrollTop + by);
        await settleLayout();
      }
    };
    await reach(-60);
    if (open) {
      threadCard(stage, id)!.querySelector<HTMLElement>('button[aria-expanded="false"]')?.click();
      await settleLayout();
    }
    for (const down of downs) {
      await reach(down);
      const top = scroller(stage).getBoundingClientRect().top;
      const place = () => threadCard(stage, id)?.getBoundingClientRect().top ?? NaN;
      const words = all(threadCard(stage, id)!, 'p').findIndex((each) => each.getBoundingClientRect().bottom > top + 40);
      const wordsAt = () => (threadCard(stage, id) === null ? NaN : all(threadCard(stage, id)!, 'p')[words]!.getBoundingClientRect().top);
      const lines = lineAtTop(stage) !== null;
      const from = place();
      stage = await show(REVIEWED, records, false, width, false, sites);
      await settleLayout();
      const refreshed = Math.abs(place() - from);
      const again = await furthest({ top: place }, () => void show(REVIEWED, records, false, width, true, sites));
      const before = wordsAt();
      await show(REVIEWED, records, false, width - 90, true, sites);
      await settleLayout();
      const narrower = Math.abs(wordsAt() - before);
      await show(REVIEWED, records, false, width, true, sites);
      await settleLayout();
      const back = Math.abs(wordsAt() - before);
      measured[`${name}, ${down}px in`] = { lines, refreshed, again, narrower, back };
      pass &&= !lines && refreshed < 1.5 && again < 1.5 && narrower < 1.5 && back < 1.5;
    }
    // The focus stays on the card's link in the next result.
    const link = () => threadCard(stage, id)?.querySelector<HTMLElement>('.combine-view__diff-comment-buttons a');
    link()?.focus({ preventScroll: true });
    stage = await show(REVIEWED, records, false, width, false, sites);
    await settleLayout();
    const focused = link() != null && document.activeElement === link();
    measured[`${name}: the focus stays`] = focused;
    pass &&= focused;
  };
  await read('a tall thread', [with_(FIRST, []), with_(SECOND, [tall]), with_(THIRD, [])], 'tall', true, [500, 1_200, 2_600]);
  await read('at the top of a file', [with_(FIRST, []), with_(SECOND, stack), with_(THIRD, [])], 'k5', false, [10, 70]);
  offered = QUERY.has('comments');
  return { name: `a new result keeps the place in a thread, with no line in sight, at ${width}px`, pass, measured };
}

/**
 * What the page has complained of so far, by the check it was in. One message is expected at times: a
 * list draws within its observer's callback, so that nothing moves on a painted frame, and a row it has
 * just been told of may get another height by it. The list reads that in the same draw.
 */
const EXPECTED = 'ResizeObserver loop completed with undelivered notifications.';
const errors: string[] = [];
let checking = 0;
window.addEventListener('error', (event) => { errors.push(`${checking}: ${event.message}`); });

/** A name of any length wraps in its card, and a panel made very low says nothing in the console. */
async function threadsSqueezed(): Promise<Check> {
  const name = 'averylongnamewithoutanyspace'.repeat(10);
  const items = [false, true].map((resolved, at) => threadAt(`n${at}`, FIRST, 'new', 2 + at, 2 + at, [said(name, RICH), said(name, `Reply. ${RICH}`)], { resolved }));
  items.push(...items.map((each) => lost({ ...each, id: `${each.id}-top` }, ['gone();'])), { ...items[1]!, id: 'n2' });
  const found: unknown[] = [];
  const seen: number[] = [];
  for (const width of [300, NARROW, WIDE]) {
    const stage = await show(REVIEWED, [with_(FIRST, items), with_(SECOND, OPEN_THREADS)], false, width);
    for (const id of ['n0', 'n2']) threadCard(stage, id)?.querySelector<HTMLElement>('button[aria-expanded]')?.click();
    await settleLayout();
    const box = scroller(stage).getBoundingClientRect();
    seen.push(all(stage, '[data-thread^="n"]').length);
    for (const card of all(stage, '[data-thread^="n"]')) {
      if (card.getBoundingClientRect().right > box.right) found.push([width, card.dataset.thread, 'out of the panel']);
      const { right } = card.getBoundingClientRect();
      if (card.scrollWidth > card.clientWidth) found.push([width, card.dataset.thread, card.scrollWidth, card.clientWidth]);
      for (const part of all(card, 'p, span, strong, time')) {
        if (part.getBoundingClientRect().right > right + 0.6 && part.closest('pre, table, .combine-view__diff-quote') === null) found.push([width, card.dataset.thread, part.className || part.tagName]);
      }
    }
    for (const height of ['112px', '520px', '112px', '30px', '520px']) {
      stage.style.height = height;
      await settleLayout();
      const list = scroller(stage);
      await scrollTo(list, list.scrollTop + 150);
    }
  }
  return { name: 'a long name stays in its card, and neither a very low panel nor any check before was an error', pass: found.length === 0 && errors.every((each) => each.endsWith(EXPECTED)) && seen.join() === '5,5,5', measured: { found, errors, seen } };
}

/** The far step still leaves lines on screen that were there: past a whole view nothing is held. */
/** Going to a thread shows its card under the header, past the cards over it whose texts come later, or its line. */
async function threadsReached(width: number): Promise<Check> {
  offered = true;
  const over = Array.from({ length: 9 }, (_, at) => lost(threadAt(`over${at}`, SECOND, 'new', 1, 1, [said('alice', `${RICH}\n\nText ${width} ${at}.`)]), ['gone();']));
  const stage = await show(REVIEWED, [with_(FIRST, []), with_(SECOND, [...over, threadAt('under', SECOND, 'new', 40, 40, [said('bob', 'Here.')])]), with_(THIRD, [])], false, width);
  const about = (id: string): DiffAnchor => ({
    ...anchorAt(FIRST, 'new', 1), about: { url: `https://example.com/pull/12#${id}`, said: [{ author: 'alice', text: '', cut: false }], left: 0 },
  });
  const under = (id: string) => round(threadCard(stage, id)!.getBoundingClientRect().top - one(fileRow(stage, 1), 'h3').getBoundingClientRect().bottom);
  goTo(about('over7'), 'thread');
  await settleLayout();
  const listed = under('over7');
  goTo(about('under'), 'thread');
  await settleLayout();
  const placed = under('under');
  offered = QUERY.has('comments');
  return { name: `going to a thread shows it, at ${width}px`, pass: Math.abs(listed) < 1.5 && placed > 0 && placed < 120, measured: { listed, placed } };
}

const THREAD_CHECKS = [
  () => threadLayout(300, false), () => threadLayout(NARROW, false), () => threadLayout(NARROW, true), () => threadLayout(WIDE, false),
  () => threadsKeepLine(NARROW), () => threadsKeepLine(WIDE), () => threadsWhereFolded(NARROW), () => threadsWhereFolded(WIDE),
  () => threadsScrolled(NARROW), () => threadsScrolled(WIDE), () => threadsReached(NARROW), () => threadsReached(WIDE),
  () => threadsHoldPlace(NARROW), () => threadsHoldPlace(WIDE), threadsSqueezed,
];

/** 5,000 lines, scrolled through; with `?cards` 50 of them have a draft. */
async function scrolling(): Promise<Check[]> {
  const file = {
    path: 'src/example/five-thousand.ts',
    patch: ['@@ -1,5000 +1,5000 @@', ...Array.from({ length: 5_000 }, (_, at) => ` const value_${at} = ${at};`), ''].join('\n'),
  };
  offered = true;
  cards = QUERY.has('cards') ? Array.from({ length: 50 }, (_, at) => cardAt(at + 1, anchorAt(file, 'new', at * 100 + 40))) : [];
  const first = await draw([file]);
  await settleLayout();
  one(host, 'h3 > button').click();
  await settleLayout();
  for (let step = 0; step < 9; step += 1) {
    host.querySelector<HTMLElement>('.combine-view__diff-more')!.click();
    await settle();
  }
  const times: number[] = [];
  for (let pass = 0; pass < 2; pass += 1) {
    one(host, '.combine-view__list-scroll').scrollTop = 0;
    await settleLayout();
    await mounts(times, 900, 100);
  }
  times.sort((a, b) => a - b);
  const [median, worst] = [times[Math.floor(times.length / 2)] ?? Infinity, times.at(-1) ?? Infinity];
  return [
    { name: 'mounting a chunk of 5,000 lines, median', pass: median <= 16, measured: { ms: median, mounts: times.length, firstDraw: first.ms, untilDoneMs: round(performance.now()) } },
    { name: 'mounting a chunk of 5,000 lines, worst', pass: worst <= 50, measured: { ms: worst } },
  ];
}

/** The controls add nothing to what is selected or copied. */
async function pickedCopy(): Promise<Check> {
  const before = offered;
  offered = true;
  const result = await copy();
  const controls = all(host, '.combine-view__diff-num[role="button"]').length;
  offered = before;
  return { ...result, name: 'copied text is only code where numbers are controls', pass: result.pass && controls > 10 };
}

/** The pull request popup over its real store, with comments on its diff. */
async function popup(what: string): Promise<Check[]> {
  const subject = { id: 'pr/12', label: 'acme/widgets#12' };
  const hash = 'ab'.repeat(32);
  const views = ['pr-detail', 'checks', 'diff'].map((kind, at) => ({
    panel: `@detail/1/${at}`, title: 'Make the totals add up in every currency', error: null, state: 'validated' as const,
    plugin: {
      reference: `github@2/${kind}`, kind: { id: `combine/${kind}`, hash }, manifestHash: null, refresh: null,
      announcement: {
        resultId: String(10 + at) as DecimalU64, generation: '1' as DecimalU64, targetGeneration: '1' as DecimalU64,
        descriptorHash: 'd', recordType: 'plugin/items@1', bytes: 1, records: 3, errors: 0, recordsCapped: false,
        asOfMs: Date.now(), finishedMs: Date.now(), mark: 'current' as const, subject,
      },
    },
  }));
  const port = {
    fetchResult: (_host: HostId, space: string, panel: string, resultId: DecimalU64) => Promise.resolve({
      space, panel, resultId, descriptorHash: 'd', kindHash: hash, descriptor: { recordType: 'plugin/items@1' },
      result: { records: what === 'address' ? REVIEWS : PAIRS, errors: [] }, appended: '0', linesDropped: '0',
    }),
    fetchKind: () => Promise.resolve({ record: { type: 'object' }, view: what === 'address' ? REVIEWED : BARE }),
  } as unknown as DetailPanelPort;
  const store = new DetailCommentStore({ sendPrompt: () => Promise.reject(new TerminalActionError('internal', 'lost')) });
  const agents = [{ id: 't1' as TermId, name: 'claude in the reviews folder' }];
  const offer = {
    store, space: () => ({
      terminals: [], agents, session: { connectionNumber: '1' as DecimalU64, instance: 'a' }, instance: 'a', lastAgent: agents[0]!.id,
    }),
  };
  const key = { space: { hostId: 'h' as HostId, path: '/w' }, subject };
  const choice = { terminal: agents[0]!.id, seen: null, instance: 'a' };
  let closed = 0;
  flushSync(() => root.render(<DetailModal scope={{ hostId: key.space.hostId, space: '/w', nativeSession: '1' as DecimalU64 }}
    views={views} port={port} claim={() => true} onClose={() => { closed += 1; }} comments={offer} />));
  all(document, '[role="tab"]')[2]!.click();
  await settleLayout();
  for (const [n, text] of what === 'address' ? [] : [[7, 'Why not the shared helper here?'], [13, LONG_TEXT], [24, 'Rename this.']] as const) {
    store.pick(key, { ...anchorAt(PAIRS[0]!, 'new', n), subject }, 'pointer', false, choice);
    store.write(key, text);
    store.leave(key);
  }
  await settle();
  const button = (name: string) => all(document, 'button').find((each) => each.offsetParent !== null && each.textContent!.startsWith(name))!;
  if (what === 'address') {
    const press = (id: string) => [...threadCard(document, id)!.querySelectorAll('button')].find((each) => each.textContent === 'Address this')!.click();
    const list = one(document, '.combine-view__list-scroll');
    const reached = async (id: string) => {
      await scrollTo(list, list.scrollTop + threadCard(document, id)!.getBoundingClientRect().top - list.getBoundingClientRect().top - 90);
      await settleLayout();
    };
    await reached('t5');
    press('t5');
    await settle();
    store.add(key);
    // Past the time in which a click is taken for one on what was there before the card came.
    await new Promise((done) => { setTimeout(done, 600); });
    await reached('t4');
    press('t4');
  }
  if (what === 'list') one(document, '.detail-comments button[aria-expanded]').click();
  if (what === 'box' || what === 'ask') {
    store.pick(key, { ...anchorAt(PAIRS[0]!, 'new', 30), subject }, 'pointer', false, choice);
    await settle();
    store.write(key, 'Half a thought about this line, still being written');
  }
  if (what === 'unsure') button('Send').click();
  await settle();
  const dialog = one(document, '.detail-modal');
  const field = document.querySelector<HTMLTextAreaElement>('.detail-comments textarea');
  const checks: Check[] = [];
  if (what === 'ask') {
    field!.setSelectionRange(4, 9);
    button('Close').click();
    await settle();
    const asked = document.activeElement?.textContent;
    button('Keep open').click();
    await settle();
    checks.push({
      name: 'Keep open goes back to the text, with its selection', pass: asked === 'Keep open' && closed === 0
        && document.activeElement === field && field!.selectionStart === 4 && field!.selectionEnd === 9,
      measured: { asked, closed, at: [field!.selectionStart, field!.selectionEnd], active: document.activeElement?.tagName },
    });
    button('Close').click();
    await settle();
  }
  const strip = all(document, '.detail-comments').find((each) => each.offsetParent !== null)!;
  const [outer, inner, body] = [dialog, strip, one(document, '[data-testid="detail-body"]')].map((each) => each.getBoundingClientRect());
  const over = [strip, ...all(strip, '*')].filter((each) => each.closest('.combine-view__diff-quote') === null
    && each.scrollWidth > each.clientWidth + 1 && getComputedStyle(each).overflowX !== 'visible');
  return [...checks, {
    name: 'the strip takes at most 40% of the popup, inside it, and leaves the tab room',
    pass: inner!.height <= outer!.height * 0.4 + 1 && inner!.bottom <= outer!.bottom && body!.height > 60 && over.length === 0
      && dialog.scrollHeight <= dialog.clientHeight + 1,
    measured: { popup: round(outer!.height), strip: round(inner!.height), body: round(body!.height), over: over.map((each) => each.className) },
  }, {
    name: 'the diff has a card for each comment in sight', pass: all(dialog, '[data-comment]').length >= 1,
    measured: all(dialog, '[data-comment]').length,
  }, {
    name: 'the box is in sight', pass: field === null || what === 'ask' || field.getBoundingClientRect().bottom <= inner!.bottom,
    measured: field?.getBoundingClientRect().bottom ?? null,
  }];
}

async function run() {
  await document.fonts.load('12px "JetBrains Mono"');
  if (QUERY.has('timing')) {
    report(await timing().catch((error: unknown) => [{ name: 'the timing threw', pass: false, measured: String(error) }]));
    return;
  }
  if (QUERY.has('scroll')) {
    report(await scrolling().catch((error: unknown) => [{ name: 'the timing threw', pass: false, measured: String(error) }]));
    return;
  }
  if (QUERY.has('cards')) {
    offered = true;
    cards = STATES;
    const stage = await show(BARE, PAIRS, false, Number(QUERY.get('cards')));
    (stage.firstElementChild as HTMLElement).style.height = stage.style.height = '1300px';
    if (QUERY.has('wrap')) await toggleWrap(stage);
    return;
  }
  if (QUERY.has('light')) {
    applyLookToRoot(document.documentElement, resolveLook({
      settings: { ...SETTINGS_DEFAULTS, version: 1, theme: 'paper' }, herdr: null, systemDark: false, isFontAvailable: () => true,
    }));
  }
  if (QUERY.has('reviews')) {
    offered = true;
    cards = [STATES[1]!];
    const stage = await show(REVIEWED, REVIEWS, false, Number(QUERY.get('reviews')));
    (stage.firstElementChild as HTMLElement).style.height = stage.style.height = '1500px';
    await settleLayout();
    if (QUERY.has('open')) for (const id of ['t4', 't6']) threadCard(stage, id)!.querySelector<HTMLElement>('button[aria-expanded]')!.click();
    // The file that is there only for its thread.
    for (let pass = 0; QUERY.has('end') && pass < 4; pass += 1) await scrollTo(scroller(stage), 1e6);
    return;
  }
  if (location.search.startsWith('?tree')) {
    const theme = location.search === '?tree=light' ? 'paper' : 'graphite';
    applyLookToRoot(document.documentElement, resolveLook({
      settings: { ...SETTINGS_DEFAULTS, version: 1, theme }, herdr: null, systemDark: theme !== 'paper', isFontAvailable: () => true,
    }));
    const stage = await show(NAMED, NESTED, false, '100%');
    stage.style.height = '100vh';
    await settleLayout();
    for (const at of [0, 3]) all(stage, '[role="treeitem"] button')[at]?.click();
    await settleLayout();
    all(stage, '[role="treeitem"]').find((row) => row.getAttribute('aria-label')!.startsWith('totals.ts'))?.click();
    return;
  }
  if (QUERY.has('popup')) {
    report(await popup(QUERY.get('popup')!).catch((error: unknown) => [{ name: 'the popup threw', pass: false, measured: String(error) }]));
    return;
  }
  if (QUERY.has('pick')) {
    await show(BARE, PAIRS, false, Number(QUERY.get('pick')));
    return;
  }
  const checks: Check[] = [];
  for (const check of QUERY.has('repeats') ? [repeatedPath] : QUERY.has('place') ? THREAD_CHECKS.slice(-3) : QUERY.has('threads') ? THREAD_CHECKS : [
    () => sticky('the header is at the top of the scroller mid-file', BARE),
    () => sticky('the header is at the top of the scroller mid-file, with a section', SECTIONS),
    ancestors, columns, heights, copy, sideways, fold, repeatedPath, modal,
    () => foldAllFromHeader('fold one file from under its header, then all: the file stays at the top', true),
    () => foldAllFromHeader('fold all with a header exactly at the top: the file stays at the top', false),
    () => level(false), () => chips(false), () => level(true), () => chips(true), chipHeight, () => kept(false), () => kept(true),
    () => together(WIDE), () => together(NARROW), stripFocus, windowWidth,
    () => openAbove(4, 0, 'press'), () => openAbove(2, 36, 'press'),
    () => openAbove(4, 0, 'Right'), () => openAbove(2, 36, 'Right'), moreAtTheButton, pixels,
    () => upWrapped(NARROW), () => upWrapped(WIDE),
    () => colourHeights(NARROW, false), () => colourHeights(NARROW, true),
    () => colourHeights(WIDE, false), () => colourHeights(WIDE, true),
    lateColour, markStyle, () => lineFocus(NARROW), () => lineFocus(WIDE), () => shiftClick(NARROW), () => shiftClick(WIDE),
    () => treeAt(1_200, true, 'two'), () => treeAt(800, false, 'one'), () => treeAt(600, null, 'one'),
    follows, chosen, treeKeepsLine, ticksClear, namesFirst, narrowHeader, copyFar, tabStays,
    () => shiftDrag(NARROW), () => shiftDrag(WIDE), () => edges(NARROW), () => edges(WIDE), () => treeInModal(NESTED, 'with many files'),
    () => treeInModal([record(1, 3), record(2, 3)], 'with two short ones'),
    () => picking(NARROW), () => picking(WIDE), pickedCopy,
    () => cardLayout(240, false), () => cardLayout(420, true), () => cardLayout(NARROW, false), () => cardLayout(WIDE, false),
    () => cardLayout(WIDE, true), () => cardsKeepLine(NARROW), () => cardsKeepLine(WIDE), ...THREAD_CHECKS,
  ]) {
    checking += 1;
    try {
      checks.push(await check());
    } catch (error) {
      checks.push({ name: 'a check threw', pass: false, measured: String(error) });
    }
  }
  report(checks);
}

function report(checks: Check[]) {
  const result = { pass: checks.every((check) => check.pass), userAgent: navigator.userAgent, checks };
  document.getElementById('result')!.textContent = JSON.stringify(result, null, 2);
}

void run();
