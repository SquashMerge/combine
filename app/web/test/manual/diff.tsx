/**
 * Draws the real View in a real layout engine and prints what jsdom can't show: that a file's header
 * sticks, that columns line up, that copied text is only code and that the modal has one scroller.
 * The patches are made up.
 */
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import '../../src/shell/fonts';
import '../../src/shell/tokens.css';
import '../../src/shell/shell.css';
import '../../src/panels/dataPanel.css';
import { View } from '../../src/renderers/view/View';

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

/** A panel of a fixed height, as a tile or the detail modal lays it out. */
async function show(view: unknown, records: readonly unknown[], modal = false): Promise<HTMLElement> {
  const panel = (
    <section className="data-panel" data-fill="true">
      {modal && <p className="data-panel-error">A made-up alert above the files.</p>}
      <div className="data-panel-content" data-fill="true">
        <View view={view} records={records} nowMs={0} zone={0} />
      </div>
    </section>
  );
  drawn += 1;
  flushSync(() => root.render(
    <div key={drawn} style={{ width: 760, height: 520, display: 'flex', flexDirection: 'column' }}>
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
  selection.setBaseAndExtent(texts[0]!.firstChild!, 0, texts[3]!.firstChild!, texts[3]!.textContent!.length);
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
  one(stage, '.combine-view__diff-tool').click();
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

async function run() {
  await document.fonts.load('12px "JetBrains Mono"');
  const checks: Check[] = [];
  for (const check of [
    () => sticky('the header is at the top of the scroller mid-file', BARE),
    () => sticky('the header is at the top of the scroller mid-file, with a section', SECTIONS),
    ancestors, columns, heights, copy, sideways, fold, modal,
    () => foldAllFromHeader('fold one file from under its header, then all: the file stays at the top', true),
    () => foldAllFromHeader('fold all with a header exactly at the top: the file stays at the top', false),
  ]) {
    try {
      checks.push(await check());
    } catch (error) {
      checks.push({ name: 'a check threw', pass: false, measured: String(error) });
    }
  }
  const result = { pass: checks.every((check) => check.pass), userAgent: navigator.userAgent, checks };
  document.getElementById('result')!.textContent = JSON.stringify(result, null, 2);
}

void run();
