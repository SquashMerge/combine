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
        content = drawTable(columns, rows, options);
        break;
      }
      case 'log':
        content = drawLog(result.records);
        break;
      case 'chart':
        content = drawChart(descriptor.xAxis, result.records);
        break;
      case null:
        return failure(`Records of type ${displayCell(descriptor.recordType)} can't be drawn.`);
    }
    const fragment = document.createDocumentFragment();
    fragment.append(content);
    return { ok: true, fragment: wrapFragment('combine-records', fragment) };
  } catch (e) {
    return failureFrom(e);
  }
}
