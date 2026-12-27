/** Draws `combine/object@1` records: each one thing, as labelled values in the order given. */
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { type JsonObject, displayCell } from '../../model/records';
import { registerInPlace } from '../inPlace';
import { FieldList } from '../RecordFields';
import { el } from './dom';

interface Drawing {
  records: readonly JsonObject[];
  nowMs: number;
}

const entriesOf = (record: JsonObject): (readonly [string, unknown])[] =>
  (Array.isArray(record.fields) ? record.fields as JsonObject[] : []).map(({ label, value }) => [String(label), value]);

function Objects({ records, nowMs }: Drawing) {
  const seen = new Map<string, number>();
  if (records.length === 0) return <p className="records-empty">No data</p>;
  return records.map((record) => {
    const title = typeof record.title === 'string' ? displayCell(record.title).trim() : '';
    // What is open in a section stays open by its title, whatever comes before it.
    const nth = (seen.get(title) ?? 0) + 1;
    seen.set(title, nth);
    return (
      <section key={`${nth}/${title}`} className="records-object">
        {title !== '' && <h3>{title}</h3>}
        <FieldList entries={entriesOf(record)} recordType="combine/object@1" nowMs={nowMs} />
      </section>
    );
  });
}

export function drawObjects(records: readonly JsonObject[], nowMs: number): HTMLElement {
  const host = el('div', 'records-objects');
  host.dataset.scrollId = 'objects';
  // It scrolls, with the keyboard too.
  host.dataset.focusId = 'objects';
  host.tabIndex = 0;
  host.setAttribute('role', 'group');
  host.setAttribute('aria-label', 'All fields');
  const root = createRoot(host);
  const drawing = { records, nowMs };
  const update = (next: Drawing) => root.render(<Objects {...next} />);
  // Not at once: a panel that goes away ends it while React is still taking the panel down.
  registerInPlace(host, 'objects', drawing, update, () => queueMicrotask(() => root.unmount()));
  flushSync(() => update(drawing));
  return host;
}
