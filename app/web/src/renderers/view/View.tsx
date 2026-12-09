import { Fragment, useLayoutEffect, useMemo, useState } from 'react';
import type { ReactElement, ReactNode } from 'react';
import { loadRecordsTable } from '../lazy';
import type { RecordsTableFactory } from '../lazy';
import { bindView, errorText } from './binder';
import type { BoundNode, ViewError, Zone } from './binder';
import { Markdown, useMarkdown } from './markdown';
import type { MarkdownInput } from './markdown';
import { isPiece, Piece } from './pieces';
import { validateView } from './validate';
import { ViewTable } from './ViewTable';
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
}

function Empty({ text }: { text: string }) {
  return <span className="combine-view__empty">{text}</span>;
}

function DrawNode({ node, path, drawing }: {
  node: BoundNode;
  path: string;
  drawing: Drawing;
}): ReactElement {
  function children(nodes: readonly BoundNode[]) {
    return nodes.map((child, i) => (
      <DrawNode key={i} node={child} path={`${path}/children/${i}`} drawing={drawing} />
    ));
  }
  switch (node.node) {
    case 'stack':
      return <div className="combine-view__stack">{children(node.children)}</div>;
    case 'row':
      return <div className="combine-view__row">{children(node.children)}</div>;
    case 'section':
      return node.collapsible ? (
        <details className="combine-view__section" open>
          <summary className="combine-view__title">{node.title}</summary>
          <div className="combine-view__stack">{children(node.children)}</div>
        </details>
      ) : (
        <section className="combine-view__section">
          <h2 className="combine-view__title">{node.title}</h2>
          <div className="combine-view__stack">{children(node.children)}</div>
        </section>
      );
    case 'empty':
      return <Empty text={node.text} />;
    case 'list':
      return (
        <ul className="combine-view__list">
          {node.items.map(({ at, item }, i) => (
            <li key={at}>
              <DrawNode node={item} path={`${path}/items/${i}/item`} drawing={drawing} />
            </li>
          ))}
        </ul>
      );
    case 'fields':
      return (
        <dl className="combine-view__fields">
          {node.fields.map(({ label, value }, i) => (
            <Fragment key={i}>
              <dt>{label}</dt>
              <dd>
                {isPiece(value) ? <Piece piece={value} />
                  : value.node === 'empty' && <Empty text={value.text} />}
              </dd>
            </Fragment>
          ))}
        </dl>
      );
    case 'table':
      return <ViewTable node={node} records={drawing.records} factory={drawing.factory} />;
    case 'markdown':
      return <Markdown fragment={drawing.fragments?.get(`${path}/text`)} pending={!drawing.markdownFailed} />;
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
  return (
    <div className="combine-view__error" data-testid="view-error" role="alert">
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

export function View({ view, records, nowMs, zone, fallback, preparing, onReadiness, onRelativeBoundary }: ViewProps) {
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

  if (preparing) return null;
  // A live clock batch can fail independently of siblings that have already drawn.
  const liveMarkdownFailure = onRelativeBoundary !== undefined && markdown?.ok === false && table?.ok !== false;
  if (readiness.status === 'failed' && !liveMarkdownFailure) return <Alert {...readiness} />;
  if (tree === null) return fallback ?? null;
  const drawing: Drawing = {
    records,
    factory: table?.ok ? table.factory : null,
    fragments: markdown?.ok ? markdown.fragments : undefined,
    markdownFailed: liveMarkdownFailure,
  };
  return (
    <>
      <DrawNode node={tree} path="" drawing={drawing} />
      {readiness.status === 'failed' && <Alert {...readiness} />}
    </>
  );
}
