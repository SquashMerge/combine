import type { SiteAccess } from '../model/panelView';
import type { LogPause } from '../model/logPause';
import type { TableSession, TableToolbarSlot } from '../model/tableSession';
import { NO_WEB_PAGES } from '../model/render';
import type { DiagramOutcome, RenderOutcome, Renderer, RendererName } from '../model/render';
import type { RecordsDescriptor, RecordsResult } from '../model/records';
import { failure, failureFrom } from './outcome';
import type { drawViewTable, renderRecords as drawRecords } from './records/render';

export const RECORDS_THROUGH_DATA_PANEL = 'records panels draw through the data panel';

const NOT_AVAILABLE: Record<RendererName, string> = {
  mermaid: 'The mermaid renderer is not available.',
  markdown: 'The markdown renderer is not available.',
  records: 'The records renderer is not available.',
  web: NO_WEB_PAGES,
};

const loadMermaid = () => import('./mermaid/render');

/**
 * The one place the renderers are loaded, and what the view panel calls. Each renderer module
 * and its libraries stay out of the entry chunk. Never rejects.
 */
export async function renderSource(
  renderer: RendererName,
  source: string,
  maxBytes?: number,
): Promise<RenderOutcome> {
  if (renderer === 'records') return failure(RECORDS_THROUGH_DATA_PANEL);
  if (renderer === 'web') return failure(NO_WEB_PAGES);
  let render: Renderer;
  try {
    render =
      renderer === 'mermaid'
        ? (await loadMermaid()).renderMermaid
        : (await import('./markdown/render')).renderMarkdown;
  } catch {
    return failure(NOT_AVAILABLE[renderer]);
  }
  try {
    return await render(source, maxBytes);
  } catch (e) {
    return failureFrom(e);
  }
}

/** Draws one Mermaid block of a Markdown document. Never rejects. */
export async function drawDiagram(source: string): Promise<DiagramOutcome> {
  let draw: (source: string) => Promise<DiagramOutcome>;
  try {
    draw = (await loadMermaid()).renderBlock;
  } catch {
    return failure(NOT_AVAILABLE.mermaid);
  }
  try {
    return await draw(source);
  } catch (e) {
    return failureFrom(e);
  }
}

interface RecordsOptions {
  onOpen: (url: string) => void;
  nowMs: number;
  logPause?: LogPause<DocumentFragment>;
  table?: TableSession<DocumentFragment>;
  memory?: SiteAccess;
  status?: TableToolbarSlot;
  events?: boolean;
}

const loadRecords = () => import('./records/render');

/** The colouring of a diff's lines, with the highlighter, loaded when a diff first has lines. */
export const loadDiffColour = () => import('./markdown/diffColour');

export type RecordsTableFactory = typeof drawViewTable;

/** Loads the table factory and its stylesheet through the records entry. */
export async function loadRecordsTable(): Promise<RecordsTableFactory> {
  return (await loadRecords()).drawViewTable;
}

/** Draws a records result, loading the records renderer on first use. Never rejects. */
export async function renderRecords(
  descriptor: RecordsDescriptor,
  result: RecordsResult,
  options: RecordsOptions,
): Promise<RenderOutcome> {
  let draw: typeof drawRecords;
  try {
    draw = (await loadRecords()).renderRecords;
  } catch {
    return failure(NOT_AVAILABLE.records);
  }
  try {
    return await draw(descriptor, result, options);
  } catch (e) {
    return failureFrom(e);
  }
}
