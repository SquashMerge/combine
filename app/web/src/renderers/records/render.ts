import { localZone, type ZoneAt } from '../../model/localZone';
import type { SiteAccess } from '../../model/panelView';
import type { LogPause } from '../../model/logPause';
import type { TableSession, TableToolbarSlot } from '../../model/tableSession';
import { rowIdentities } from '../../model/tableView';
import type { RenderOutcome } from '../../model/render';
import {
  displayCell,
  tableColumns,
  tableRow,
  viewKind,
  type Column,
  type RecordsDescriptor,
  type RecordsResult,
  type TableRow,
} from '../../model/records';
import { failure, failureFrom } from '../outcome';
import { drawChart } from './chart';
import { drawLog, eventRow, lineRow } from './log';
import { drawTable } from './table';
import type { LiveTable, ViewTableOptions } from './table';
import { drawObjects } from './objects';
import './records.css';

interface RecordsOptions {
  /** Called with a URL that passed `openableUrl`, on a click or Enter only. */
  onOpen: (url: string) => void;
  nowMs: number;
  /** The zone a log's and a chart's times are shown in, in minutes east of UTC at an instant; the reader's when left out. */
  zone?: ZoneAt;
  /** Where a log's pause lives, so it outlasts this drawing. */
  logPause?: LogPause<DocumentFragment>;
  /** Where a table's view state and live table live, so they outlast this drawing. */
  table?: TableSession<DocumentFragment>;
  /** Where a table keeps its sort, free-text box and position, so they outlast this drawing. */
  memory?: SiteAccess;
  /** The panel's slot on a table's toolbar line, right after the row count, for its status. */
  status?: TableToolbarSlot;
  /** Whether a log is the Events panel's, whose lines say what they are about. */
  events?: boolean;
}

function wrapRecords(content: HTMLElement): HTMLElement {
  const root = document.createElement('div');
  root.className = 'combine-records';
  root.append(content);
  return root;
}

/** Draws a table with local controls inside the ordinary records sizing wrapper. */
export function drawViewTable(
  columns: readonly Column[],
  rows: readonly TableRow[],
  options: ViewTableOptions,
): { root: HTMLElement; live: LiveTable } {
  const live = drawTable(columns, rows, options);
  return { root: wrapRecords(live.root), live };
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
          source: { recordType: descriptor.recordType, records: result.records },
          session: options.table,
          ...(options.memory === undefined ? {} : { memory: options.memory }),
          ...(options.status === undefined ? {} : { status: options.status }),
        }).root;
        break;
      }
      case 'log':
        content = drawLog(result.records, {
          nowMs: options.nowMs,
          zone: options.zone ?? localZone,
          pause: options.logPause,
          envelope: result.envelopeBytes,
          recordType: descriptor.recordType,
          rowOf: options.events === true ? eventRow : lineRow,
        });
        break;
      case 'chart':
        content = drawChart({
          xAxis: descriptor.xAxis, records: result.records, range: descriptor.yAxis,
          nowMs: options.nowMs, zone: options.zone ?? localZone,
        });
        break;
      case 'object':
        content = drawObjects(result.records, options.nowMs);
        break;
      case null:
        return failure(`Records of type ${displayCell(descriptor.recordType)} can't be drawn.`);
    }
    const wrapped = document.createDocumentFragment();
    wrapped.append(wrapRecords(content));
    options.logPause?.bind(wrapped);
    options.table?.bind(wrapped);
    return { ok: true, fragment: wrapped };
  } catch (e) {
    return failureFrom(e);
  }
}
