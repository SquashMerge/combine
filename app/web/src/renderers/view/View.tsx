import { Fragment, useContext, useLayoutEffect, useMemo, useState } from 'react';
import type { ReactElement, ReactNode } from 'react';
import { loadRecordsTable } from '../lazy';
import type { RecordsTableFactory } from '../lazy';
import { bindView, errorText } from './binder';
import type { BoundNode, ViewError, Zone } from './binder';
import { Markdown, useMarkdown } from './markdown';
import type { MarkdownInput } from './markdown';
import { LoadMore, PageSentinel, recordCollection } from './LoadMore';
import type { RecordCollection, ViewPaging } from './LoadMore';
import { isPiece, Piece } from './pieces';
import type { RowAnchorAccess } from './rowAnchors';
import { validateView } from './validate';
import { useViewTooltip, useViewTooltipLayer, useViewTooltipOn } from './tooltip';
import {
  useViewActions, useViewBoundary, viewElementIsLive, ViewBindingContext, ViewInteractionContext, ViewVisibilityContext,
} from './viewEvents';
import type { ViewInteraction } from './viewInteraction';
import { createViewVisibility } from './viewVisibility';
import { ViewDiff } from './ViewDiff';
import { ViewList } from './ViewList';
import { ViewTable, ViewTablesContext } from './ViewTable';
import type { ViewTables } from './ViewTable';
import './view.css';

export interface ViewProps {
  view: unknown;
  records: readonly unknown[];
  nowMs: number;
  zone: Zone;
  fallback?: ReactNode;
  preparing?: boolean;
  onReadiness?: (readiness: ViewReadiness) => void;
  onRelativeBoundary?: (relativeUntilMs: number | null) => void;
  interaction?: ViewInteraction;
  /** Draws Load more after the view when it has a root list or table of the panel's records. */
  paging?: ViewPaging;
  /** What the panel keeps for the View's tables across its draws. */
  tables?: ViewTables;
  /** Where the root list or table of the panel's records keeps its reading position. */
  rowAnchor?: RowAnchorAccess;
}

function inputsOf(tree: BoundNode | null) {
  const markdown: MarkdownInput[] = [];
  let table: string | null = null;
  function visit(node: BoundNode, path: string): void {
    switch (node.node) {
      case 'stack':
      case 'row':
      case 'section':
        node.children.forEach((child, i) => visit(child, `${path}/children/${i}`));
        break;
      case 'list':
        node.items.forEach(({ item }, i) => visit(item, `${path}/items/${i}/item`));
        break;
      case 'markdown':
        markdown.push([`${path}/text`, node.text]);
        break;
      case 'table':
        table ??= path;
        break;
    }
  }
  if (tree !== null) visit(tree, '');
  return { markdown, table };
}

function useTableFactory(needed: boolean) {
  const request = useMemo(() => needed ? {} : null, [needed]);
  type Result = { ok: true; factory: RecordsTableFactory } | { ok: false };
  const [settled, setSettled] = useState<{ request: object; result: Result } | null>(null);
  useLayoutEffect(() => {
    if (request === null) return;
    let current = true;
    void loadRecordsTable().then(
      (factory) => { if (current) setSettled({ request, result: { ok: true, factory } }); },
      () => { if (current) setSettled({ request, result: { ok: false } }); },
    );
    return () => { current = false; };
  }, [request]);
  return settled?.request === request ? settled.result : null;
}

interface Drawing {
  records: readonly unknown[];
  factory: RecordsTableFactory | null;
  fragments?: ReadonlyMap<string, DocumentFragment>;
  markdownFailed: boolean;
  pageEnd: { collection: RecordCollection; marker: ReactElement } | null;
  anchored: { collection: RecordCollection; access: RowAnchorAccess } | null;
}

const visible = () => true;

function Empty({ text, tooltip }: { text: string; tooltip?: string | undefined }) {
  const ref = useViewBoundary<HTMLSpanElement>();
  useViewTooltipOn(ref, () => tooltip ?? '');
  return <span className="combine-view__empty" ref={ref}>{text}</span>;
}

function ActionBoundary({ children }: { children: ReactNode }) {
  const ref = useViewBoundary<HTMLDivElement>();
  return <div className="combine-view__action-boundary" ref={ref}>{children}</div>;
}

function DrawNode({ node, path, drawing }: {
  node: BoundNode;
  path: string;
  drawing: Drawing;
}): ReactElement {
  const interaction = useContext(ViewInteractionContext);
  const site = useViewActions<HTMLElement>('on' in node ? node.on : undefined, interaction);
  const ref = useViewTooltip<HTMLElement>(() => node.tooltip ?? '', site.ref);
  const pageEnd = drawing.pageEnd?.collection.path === path && drawing.pageEnd.collection.node === node.node
    ? drawing.pageEnd.marker : null;
  const rowAnchor = drawing.anchored?.collection.path === path && drawing.anchored.collection.node === node.node
    ? drawing.anchored.access : undefined;
  function children(nodes: readonly BoundNode[]) {
    return nodes.map((child, i) => (
      <DrawNode key={i} node={child} path={`${path}/children/${i}`} drawing={drawing} />
    ));
  }
  switch (node.node) {
    case 'stack':
      return <div className="combine-view__stack" data-testid="view-stack" ref={ref} tabIndex={site.tabIndex}>{children(node.children)}</div>;
    case 'row':
      return <div className="combine-view__row" data-testid="view-row" ref={ref} tabIndex={site.tabIndex}>{children(node.children)}</div>;
    case 'section':
      return node.collapsible ? (
        <details className="combine-view__section" data-testid="view-section" open ref={ref} tabIndex={site.tabIndex}>
          <summary className="combine-view__title">{node.title}</summary>
          <div className="combine-view__stack">{children(node.children)}</div>
        </details>
      ) : (
        <section className="combine-view__section" data-testid="view-section" ref={ref} tabIndex={site.tabIndex}>
          <h2 className="combine-view__title">{node.title}</h2>
          <div className="combine-view__stack">{children(node.children)}</div>
        </section>
      );
    case 'empty':
      return <Empty text={node.text} tooltip={node.tooltip} />;
    case 'list':
      return (
        <ViewList items={node.items} tooltip={node.tooltip} records={drawing.records} pageEnd={pageEnd} rowAnchor={rowAnchor} drawItem={(item, index) => (
          <DrawNode node={item} path={`${path}/items/${index}/item`} drawing={drawing} />
        )} />
      );
    case 'fields':
      return (
        <dl className="combine-view__fields" data-testid="view-fields" ref={ref} tabIndex={site.tabIndex}>
          {node.fields.map(({ label, value }, i) => (
            <Fragment key={i}>
              <dt>{label}</dt>
              <dd>
                {isPiece(value) ? <Piece piece={value} />
                  : value.node === 'empty' && <Empty text={value.text} tooltip={value.tooltip} />}
              </dd>
            </Fragment>
          ))}
        </dl>
      );
    case 'table': {
      const table = <ViewTable node={node} path={path} records={drawing.records} factory={drawing.factory} pageEnd={pageEnd} rowAnchor={rowAnchor} />;
      return interaction === undefined ? table : <ActionBoundary>{table}</ActionBoundary>;
    }
    case 'markdown':
      return <Markdown fragment={drawing.fragments?.get(`${path}/text`)} pending={!drawing.markdownFailed} on={node.on} tooltip={node.tooltip} />;
    case 'diff':
      return (
        <div className="combine-view__diff-node" ref={ref} tabIndex={site.tabIndex}>
          <ViewDiff patch={node.patch} truncated={node.truncated} />
        </div>
      );
    case 'text':
    case 'badge':
    case 'chips':
    case 'time':
    case 'link':
      return <Piece piece={node} />;
  }
}

interface Diagnostic {
  pointer: string;
  message: string;
}

type ViewFailure = { status: 'failed'; step: 2 | 3; errors: readonly Diagnostic[] };
export type ViewReadiness =
  | { status: 'pending' }
  | { status: 'ready'; empty: boolean; hasTable: boolean }
  | ViewFailure;

function Alert({ step, errors }: ViewFailure) {
  const ref = useViewBoundary<HTMLDivElement>();
  return (
    <div className="combine-view__error" data-testid="view-error" role="alert" ref={ref}>
      <strong>Step {step}</strong>
      {errors.map(({ pointer, message }, i) => (
        <div key={i}>
          <code>{pointer === '' ? '"" (root)' : pointer}</code>{': '}{message}
        </div>
      ))}
    </div>
  );
}

function diagnostic(error: ViewError): Diagnostic {
  return { pointer: error.pointer, message: errorText(error) };
}

export function View({
  view, records, nowMs, zone, fallback, preparing, onReadiness, onRelativeBoundary, interaction, paging, tables, rowAnchor,
}: ViewProps) {
  useViewTooltipLayer();
  const errors = useMemo(() => validateView(view), [view]);
  const bound = useMemo(
    () => errors.length === 0 ? bindView(view, records, { now_ms: nowMs, zone }, true) : null,
    [errors, view, records, nowMs, zone],
  );
  const tree = bound?.ok ? bound.tree : null;
  const inputs = useMemo(() => inputsOf(tree), [tree]);
  const table = useTableFactory(inputs.table !== null);
  const markdown = useMarkdown(inputs.markdown);
  const readiness = useMemo((): ViewReadiness => {
    if (errors.length > 0) return { status: 'failed', step: 2, errors: errors.map(diagnostic) };
    if (bound?.ok === false) return { status: 'failed', step: 2, errors: bound.errors.map(diagnostic) };
    if (table?.ok === false && inputs.table !== null) {
      return { status: 'failed', step: 3, errors: [{
        pointer: inputs.table,
        message: 'The records table renderer is not available.',
      }] };
    }
    if (markdown?.ok === false) {
      const { message, line, column } = markdown.error;
      const location: string[] = [];
      if (line !== undefined) location.push(`line ${line}`);
      if (column !== undefined) location.push(`column ${column}`);
      return { status: 'failed', step: 3, errors: [{
        pointer: markdown.pointer,
        message: `Markdown: ${message}${location.length > 0 ? ` (${location.join(', ')})` : ''}`,
      }] };
    }
    if ((inputs.table !== null && table === null) || (inputs.markdown.length > 0 && markdown === null)) {
      return { status: 'pending' };
    }
    return { status: 'ready', empty: tree === null, hasTable: inputs.table !== null };
  }, [bound, errors, inputs, markdown, table, tree]);
  useLayoutEffect(() => {
    onReadiness?.(readiness);
  }, [onReadiness, readiness]);

  const relativeUntilMs = bound?.ok ? bound.relativeUntilMs : null;
  useLayoutEffect(() => {
    if (!preparing) onRelativeBoundary?.(relativeUntilMs);
  }, [onRelativeBoundary, preparing, relativeUntilMs]);

  // A live clock batch can fail independently of siblings that have already drawn.
  const liveMarkdownFailure = onRelativeBoundary !== undefined && markdown?.ok === false && table?.ok !== false;
  const drawsTree = !preparing && tree !== null && (readiness.status !== 'failed' || liveMarkdownFailure);
  const pageControl = paging !== undefined;
  const collection = useMemo(() => pageControl && errors.length === 0 ? recordCollection(view) : null,
    [pageControl, errors, view]);
  const sentinel = drawsTree && collection?.paging === 'infinite' && paging?.state === 'more'
    && typeof IntersectionObserver !== 'undefined' ? paging.sentinel : undefined;
  const visibilityActions = drawsTree ? interaction?.visibility : undefined;
  const sentinelOnly = visibilityActions === undefined && sentinel !== undefined;
  const visibility = useMemo(
    () => visibilityActions === undefined && !sentinelOnly ? undefined
      : createViewVisibility(document, visibilityActions?.enabled ?? visible, viewElementIsLive),
    [view, visibilityActions, sentinelOnly],
  );
  useLayoutEffect(() => visibility?.mount(), [visibility]);
  const tableContext = useMemo(() => {
    if (tables === undefined) return undefined;
    const root = errors.length === 0 ? recordCollection(view) : null;
    return { tables, records: root?.node === 'table' ? root.path : null };
  }, [tables, errors, view]);
  useLayoutEffect(() => { visibility?.recheck(); });
  const anchored = useMemo(() => {
    if (rowAnchor === undefined || errors.length > 0) return null;
    const root = recordCollection(view);
    return root === null ? null : { collection: root, access: rowAnchor };
  }, [rowAnchor, errors, view]);

  if (preparing) return null;
  if (readiness.status === 'failed' && !liveMarkdownFailure) return <Alert {...readiness} />;
  const loadMore = paging !== undefined && collection !== null ? <LoadMore paging={paging} /> : null;
  if (tree === null) {
    const empty = interaction === undefined || fallback == null ? fallback ?? null
      : <ActionBoundary>{fallback}</ActionBoundary>;
    return loadMore === null ? empty : <>{empty}{loadMore}</>;
  }
  const drawing: Drawing = {
    records,
    factory: table?.ok ? table.factory : null,
    fragments: markdown?.ok ? markdown.fragments : undefined,
    markdownFailed: liveMarkdownFailure,
    pageEnd: sentinel !== undefined && collection !== null
      ? { collection, marker: <PageSentinel binding={sentinel} /> } : null,
    anchored,
  };
  return (
    <ViewInteractionContext.Provider value={interaction}>
      <ViewVisibilityContext.Provider value={visibility}>
        <ViewBindingContext.Provider value={records[0]}>
          <ViewTablesContext.Provider value={tableContext}>
            <DrawNode node={tree} path="" drawing={drawing} />
          </ViewTablesContext.Provider>
        </ViewBindingContext.Provider>
        {loadMore}
        {readiness.status === 'failed' && <Alert {...readiness} />}
      </ViewVisibilityContext.Provider>
    </ViewInteractionContext.Provider>
  );
}
