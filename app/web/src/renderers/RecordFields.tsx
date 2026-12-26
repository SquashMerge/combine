/** Draws a record as names and values. Everything in it is another program's words: only text, and whole web addresses as links. */
import { useState } from 'react';
import { flushSync } from 'react-dom';
import { type JsonObject, agoText, displayCell } from '../model/records';
import {
  type FieldValue, ENTRIES_FIRST, ENTRIES_MORE, OPEN_LEVELS, drawnByPanel, fieldValue, textSize,
} from '../model/recordFields';
import { OPEN_URL_ATTRIBUTE } from './links';
import './recordFields.css';

/** What the user opened, by the names that lead to it. It holds while the record's values change. */
interface Opened {
  has(path: string): boolean;
  toggle(path: string): void;
  /** How many entries of a long list are shown. */
  shown(path: string): number;
  more(path: string): void;
}

const inside = (path: string, name: string): string => `${path}/${name.replaceAll('~', '~0').replaceAll('/', '~1')}`;

function TextValue({ value, path, opened, nowMs }: {
  value: Extract<FieldValue, { is: 'text' }>; path: string; opened: Opened; nowMs: number;
}) {
  const { text, size, url, time } = value;
  return (
    <>
      {url === null ? <span className="record-text">{text}</span>
        : <a role="link" tabIndex={0} className="record-text" {...{ [OPEN_URL_ATTRIBUTE]: url }}>{text}</a>}
      {time !== null && <> <span className="record-word">{agoText(time, nowMs)}</span></>}
      {size !== null && (
        <button type="button" className="record-more" onClick={() => opened.toggle(path)}>
          {opened.has(path) ? 'Show less' : `Show all (${size})`}
        </button>
      )}
    </>
  );
}

function More({ total, path, opened }: { total: number; path: string; opened: Opened }) {
  const left = total - opened.shown(path);
  return left <= 0 ? null : (
    <button type="button" className="record-more" onClick={(event) => {
      const button = event.currentTarget;
      const [list, first, focused] = [button.previousElementSibling, opened.shown(path), document.activeElement === button];
      flushSync(() => opened.more(path));
      const next = list?.children[first];
      if (!focused || button.isConnected || !(next instanceof HTMLElement)) return;
      // The last of these buttons goes: the reader goes on at the first entry it has brought.
      next.tabIndex = -1;
      next.focus({ preventScroll: true });
    }}>
      Show {Math.min(left, ENTRIES_MORE).toLocaleString('en-US')} more{left > ENTRIES_MORE && ` of ${left.toLocaleString('en-US')}`}
    </button>
  );
}

function Value({ value, level, path, opened, nowMs }: { value: unknown; level: number; path: string; opened: Opened; nowMs: number }) {
  const drawn = fieldValue(value, level, opened.has(path));
  switch (drawn.is) {
    case 'word':
      return <span className="record-word">{drawn.text}</span>;
    case 'number':
      return <span className="record-text">{drawn.text}</span>;
    case 'text':
      return <TextValue value={drawn} path={path} opened={opened} nowMs={nowMs} />;
    case 'lines':
      return (
        <>
          <ul className="record-lines">
            {drawn.items.slice(0, opened.shown(path)).map((item, at) => (
              <li key={at}><Value value={item} level={level} path={inside(path, String(at))} opened={opened} nowMs={nowMs} /></li>
            ))}
          </ul>
          <More total={drawn.items.length} path={path} opened={opened} />
        </>
      );
    case 'group': {
      const folds = level > OPEN_LEVELS;
      const open = !folds || opened.has(path);
      return (
        <>
          {folds && (
            <button type="button" className="record-more" aria-expanded={open} onClick={() => opened.toggle(path)}>{drawn.size}</button>
          )}
          {open && <Entries entries={drawn.entries} level={level + 1} path={path} opened={opened} nowMs={nowMs} />}
        </>
      );
    }
  }
}

function Entries({ entries, level, path, opened, nowMs, recordType = '' }: {
  entries: readonly (readonly [string, unknown])[]; level: number; path: string; opened: Opened; nowMs: number; recordType?: string;
}) {
  const seen = new Map<string, number>();
  return (
    <>
      <dl className="record-fields">
        {entries.slice(0, opened.shown(path)).map(([name, value]) => {
          // Labels can repeat. An escaped name has no `~#`.
          const nth = (seen.get(name) ?? 0) + 1;
          seen.set(name, nth);
          const at = nth === 1 ? inside(path, name) : `${inside(path, name)}~#${nth}`;
          const closed = drawnByPanel(recordType, name, value);
          return (
            <div key={at}>
              <dt>{displayCell(name) || '""'}</dt>
              <dd>
                {closed && (
                  <button type="button" className="record-more" aria-expanded={opened.has(`open:${at}`)}
                    onClick={() => opened.toggle(`open:${at}`)}>{textSize(value)} of text</button>
                )}
                {(!closed || opened.has(`open:${at}`)) && <Value value={value} level={level} path={at} opened={opened} nowMs={nowMs} />}
              </dd>
            </div>
          );
        })}
      </dl>
      <More total={entries.length} path={path} opened={opened} />
    </>
  );
}

/** Give it another `key` for another record: what is open is this one's. */
export function RecordFields({ record, recordType, nowMs }: { record: JsonObject; recordType: string; nowMs: number }) {
  const entries = Object.entries(record);
  return entries.length === 0 ? <p className="record-word">This record has no fields.</p>
    : <FieldList entries={entries} recordType={recordType} nowMs={nowMs} />;
}

/** Names and values in the order given; a name can repeat. */
export function FieldList({ entries, recordType, nowMs }: {
  entries: readonly (readonly [string, unknown])[]; recordType: string; nowMs: number;
}) {
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set());
  const [shown, setShown] = useState<ReadonlyMap<string, number>>(() => new Map());
  const opened: Opened = {
    has: (path) => open.has(path),
    toggle: (path) => setOpen((before) => {
      const next = new Set(before);
      if (!next.delete(path)) next.add(path);
      return next;
    }),
    shown: (path) => shown.get(path) ?? ENTRIES_FIRST,
    more: (path) => setShown((before) => new Map(before).set(path, (before.get(path) ?? ENTRIES_FIRST) + ENTRIES_MORE)),
  };
  return <Entries entries={entries} level={1} path="" opened={opened} nowMs={nowMs} recordType={recordType} />;
}
