import type { LogPause } from '../../model/logPause';
import type { TableSession } from '../../model/tableSession';
import { rowIdentities } from '../../model/tableView';
import type { RenderOutcome } from '../../model/render';
import {
  displayCell,
  tableColumns,
  tableRow,
  viewKind,
  type RecordsDescriptor,
  type RecordsResult,
} from '../../model/records';
import { failure, failureFrom, wrapFragment } from '../outcome';
import { drawChart } from './chart';
import { drawLog } from './log';
import { drawTable } from './table';
import './records.css';

interface RecordsOptions {
  /** Called with a URL that passed `openableUrl`, on a click or Enter only. */
  onOpen: (url: string) => void;
  nowMs: number;
  /** Where a log's pause lives, so it outlasts this drawing. */
  logPause?: LogPause<DocumentFragment>;
  /** Where a table's view state and live table live, so they outlast this drawing. */
  table?: TableSession<DocumentFragment>;
}

/** Draws a result by its record type: Table, Log or Chart. Every string is drawn as text. */
export async function renderRecords(
  descriptor: RecordsDescriptor,
  result: RecordsResult,
  options: RecordsOptions,
): Promise<RenderOutcome> {
  try {
    const kind = viewKind(descriptor.recordType);
    let content: HTMLElement;
    switch (kind) {
      case 'table': {
        const columns = tableColumns(descriptor, result.records);
        const rows = result.records.map((record) => tableRow(descriptor, columns, record));
        content = drawTable(columns, rows, {
          onOpen: options.onOpen,
          nowMs: options.nowMs,
          keys: rowIdentities(result.records, rows),
          session: options.table,
        }).root;
        break;
      }
      case 'log':
        content = drawLog(result.records, options.logPause, result.envelopeBytes);
        break;
      case 'chart':
        content = drawChart(descriptor.xAxis, result.records);
        break;
      case null:
        return failure(`Records of type ${displayCell(descriptor.recordType)} can't be drawn.`);
    }
    const fragment = document.createDocumentFragment();
    fragment.append(content);
    const wrapped = wrapFragment('combine-records', fragment);
    options.logPause?.bind(wrapped);
    options.table?.bind(wrapped);
    return { ok: true, fragment: wrapped };
  } catch (e) {
    return failureFrom(e);
  }
}
