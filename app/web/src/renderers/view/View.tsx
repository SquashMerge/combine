import { Fragment, useContext, useLayoutEffect, useMemo, useState } from 'react';
import type { ReactElement, ReactNode } from 'react';
import { loadRecordsTable } from '../lazy';
import type { RecordsTableFactory } from '../lazy';
import { asksForMarks } from '../../model/changedValues';
import type { ChangedMarks } from '../changedMarks';
import { viewPlace } from '../valuePlace';
import { bindView, errorText } from './binder';
import type { BoundAbout, BoundNode, ViewError, Zone } from './binder';
import { Markdown, useMarkdown } from './markdown';
import type { MarkdownInput } from './markdown';
import { LoadMore, PageSentinel, recordCollection } from './LoadMore';
import type { RecordCollection, ViewPaging } from './LoadMore';
import { isPiece, Piece } from './pieces';
import { validateView } from './validate';
import { useViewTooltip, useViewTooltipLayer, useViewTooltipOn } from './tooltip';
import {
  useViewActions, useViewBoundary, viewElementIsLive, ViewBindingContext, ViewInteractionContext, ViewVisibilityContext,
} from './viewEvents';
import type { ViewInteraction } from './viewInteraction';
import { createViewVisibility } from './viewVisibility';
import { ViewDiff } from './ViewDiff';
import { ViewList } from './ViewList';
import { ViewSitesContext } from './viewSites';
import type { ViewSites } from './viewSites';
import { ViewTable } from './ViewTable';
import { type DrawnMarkdown, type ViewText, ViewTextsContext } from './viewTexts';
import './view.css';

export interface ViewProps {
  view: unknown;
  /** Adds to the bound tree what the View's own records don't say. */
  join?: ((tree: BoundNode | null) => BoundNode | null) | undefined;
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
  /** What the panel keeps for the View's tables and lists across its draws. */
  sites?: ViewSites;
  /** Told what is drawn, to mark the values that changed. */
  marks?: Pick<ChangedMarks, 'view' | 'nothing'> | undefined;
  /** The records are one at most, which the panel itself tells from others. */
  single?: boolean;
}

function inputsOf(tree: BoundNode | null) {
  const markdown: MarkdownInput[] = [];
  const texts: { path: string; text: string; about: BoundAbout }[] = [];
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
        if (node.about !== undefined) texts.push({ path: `${path}/text`, text: node.text, about: node.about });
        break;
      case 'table':
        table ??= path;
        break;
    }
  }
  if (tree !== null) visit(tree, '');
  return { markdown, texts, table };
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
  fragments?: ReadonlyMap<string, DrawnMarkdown>;
  /** The texts that can be commented on, by their paths. */
  texts?: ReadonlyMap<string, ViewText>;
  markdownFailed: boolean;
  pageEnd: { collection: RecordCollection; marker: ReactElement } | null;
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
        <ViewList path={path} items={node.items} tooltip={node.tooltip} records={drawing.records} pageEnd={pageEnd} drawItem={(item, index) => (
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
                {isPiece(value) ? <Piece piece={value} place={viewPlace(`${path}/fields/${i}/value`)} />
                  : value.node === 'empty' && <Empty text={value.text} tooltip={value.tooltip} />}
              </dd>
            </Fragment>
          ))}
        </dl>
      );
    case 'table': {
      const table = <ViewTable node={node} path={path} records={drawing.records} factory={drawing.factory} pageEnd={pageEnd} />;
      return interaction === undefined ? table : <ActionBoundary>{table}</ActionBoundary>;
    }
    case 'markdown':
      return <Markdown fragment={drawing.fragments?.get(`${path}/text`)?.fragment} text={drawing.texts?.get(`${path}/text`)} pending={!drawing.markdownFailed} on={node.on} tooltip={node.tooltip} />;
    case 'diff':
      return (
        <div className="combine-view__diff-node" ref={ref} tabIndex={site.tabIndex}>
          <ViewDiff node={node} path={path} />
        </div>
      );
    case 'text':
    case 'badge':
    case 'chips':
    case 'time':
    case 'link':
      return <Piece piece={node} place={viewPlace(path)} />;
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
  view, join, records, nowMs, zone, fallback, preparing, onReadiness, onRelativeBoundary, interaction, paging, sites, marks, single,
}: ViewProps) {
  useViewTooltipLayer();
  const errors = useMemo(() => validateView(view), [view]);
  const bound = useMemo(
    () => errors.length === 0 ? bindView(view, records, { now_ms: nowMs, zone }, true) : null,
    [errors, view, records, nowMs, zone],
  );
  const own = bound?.ok ? bound.tree : null;
  // What another result adds to this one. Readiness and what is loaded are of the View's own.
  const tree = useMemo(() => (join === undefined || !bound?.ok ? own : join(own)), [bound, join, own]);
  const inputs = useMemo(() => inputsOf(tree), [tree]);
  const table = useTableFactory(inputs.table !== null);
  const markdown = useMarkdown(inputs.markdown);
  const holder = useContext(ViewTextsContext);
  const shownTexts = useMemo(() => (
    holder === undefined || preparing || inputs.texts.length === 0 || !markdown?.ok ? null : holder.prepare(inputs.texts, markdown.fragments)
  ), [holder, inputs, markdown, preparing]);
  const texts = useMemo(() => new Map(shownTexts?.map((text) => [text.path, text])), [shownTexts]);
  useLayoutEffect(() => (shownTexts === null ? undefined : holder?.show(shownTexts)), [holder, shownTexts]);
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
  const siteContext = useMemo(() => {
    if (sites === undefined) return undefined;
    const root = errors.length === 0 ? recordCollection(view) : null;
    return { sites, root: root?.path ?? null };
  }, [sites, errors, view]);
  useLayoutEffect(() => { visibility?.recheck(); });
  const marking = useMemo(() => marks !== undefined && asksForMarks(view), [marks, view]);
  // After its tables and lists have drawn: their effects run first.
  useLayoutEffect(() => {
    if (!drawsTree) return;
    if (marking) marks?.view(tree, records, sites?.keyAt, single);
    else marks?.nothing();
  }, [marks, marking, drawsTree, tree, records, sites, single]);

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
    texts,
    markdownFailed: liveMarkdownFailure,
    pageEnd: sentinel !== undefined && collection !== null
      ? { collection, marker: <PageSentinel binding={sentinel} /> } : null,
  };
  return (
    <ViewInteractionContext.Provider value={interaction}>
      <ViewVisibilityContext.Provider value={visibility}>
        <ViewBindingContext.Provider value={records[0]}>
          <ViewSitesContext.Provider value={siteContext}>
            <DrawNode node={tree} path="" drawing={drawing} />
          </ViewSitesContext.Provider>
        </ViewBindingContext.Provider>
        {loadMore}
        {readiness.status === 'failed' && <Alert {...readiness} />}
      </ViewVisibilityContext.Provider>
    </ViewInteractionContext.Provider>
  );
}
