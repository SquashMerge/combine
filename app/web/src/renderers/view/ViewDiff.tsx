import { useLayoutEffect, useRef } from 'react';
import { projectDiffPage } from './diffPatch';
import type { DiffPage, DiffRow } from './diffPatch';

const rowClasses: Record<DiffRow['kind'], string> = {
  hunk: 'combine-view__diff-hunk',
  context: 'combine-view__diff-context',
  addition: 'combine-view__diff-addition',
  deletion: 'combine-view__diff-deletion',
  literal: 'combine-view__diff-literal',
};

function textElement<K extends 'span' | 'p' | 'code' | 'summary' | 'button'>(
  tag: K, className: string, text: string,
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

function isolateControl(control: HTMLElement, signal: AbortSignal): void {
  for (const type of ['click', 'dblclick', 'contextmenu']) {
    control.addEventListener(type, (event) => event.stopPropagation(), { signal });
  }
  control.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') event.stopPropagation();
  }, { signal });
}

function drawRow(row: DiffRow): HTMLDivElement {
  const line = document.createElement('div');
  line.classList.add('combine-view__diff-row', rowClasses[row.kind]);
  line.append(
    textElement('span', 'combine-view__diff-gutter', row.oldLine === null ? '' : String(row.oldLine)),
    textElement('span', 'combine-view__diff-gutter', row.newLine === null ? '' : String(row.newLine)),
    textElement('code', 'combine-view__diff-code', row.text),
  );
  return line;
}

function drawPage(body: HTMLDivElement, page: DiffPage, signal: AbortSignal): void {
  const content = document.createDocumentFragment();
  for (const block of page.blocks) {
    if (block.kind !== 'unchanged') {
      content.append(drawRow(block));
    } else {
      const details = document.createElement('details');
      details.className = 'combine-view__diff-unchanged';
      const count = block.rows.length;
      const summary = textElement('summary', 'combine-view__diff-summary',
        count === 1 ? '1 unchanged line' : `${count} unchanged lines`);
      isolateControl(summary, signal);
      details.append(summary);
      for (const row of block.rows) details.append(drawRow(row));
      content.append(details);
    }
  }
  body.replaceChildren(content);
}

function drawDiff(host: HTMLDivElement, patch: string, truncated?: true): () => void {
  if (truncated === true) {
    host.append(textElement('p', 'combine-view__diff-truncated', 'Patch truncated'));
  }
  if (patch === '') {
    host.append(textElement('p', 'combine-view__empty', 'No patch text.'));
    return () => host.replaceChildren();
  }

  const headings = document.createElement('div');
  headings.className = 'combine-view__diff-headings';
  headings.append(
    textElement('span', 'combine-view__diff-gutter', 'Old'),
    textElement('span', 'combine-view__diff-gutter', 'New'),
    textElement('span', 'combine-view__diff-heading', 'Patch'),
  );
  const body = document.createElement('div');
  body.className = 'combine-view__diff-body';
  host.append(headings, body);

  let pageIndex = 0;
  let pageEvents = new AbortController();
  const first = projectDiffPage(patch, pageIndex);
  const { pageCount } = first;
  drawPage(body, first, pageEvents.signal);

  const pagingEvents = new AbortController();
  if (pageCount > 1) {
    const pager = document.createElement('div');
    pager.className = 'combine-view__diff-pager';
    const previous = textElement('button', 'combine-view__diff-button', 'Previous');
    const next = textElement('button', 'combine-view__diff-button', 'Next');
    const status = textElement('span', 'combine-view__diff-status', '');
    status.setAttribute('role', 'status');

    function updatePager(): void {
      previous.setAttribute('aria-disabled', String(pageIndex === 0));
      next.setAttribute('aria-disabled', String(pageIndex === pageCount - 1));
      status.textContent = `Page ${pageIndex + 1} of ${pageCount}`;
    }

    function move(delta: number): void {
      const target = pageIndex + delta;
      if (target < 0 || target >= pageCount) return;
      pageIndex = target;
      pageEvents.abort();
      pageEvents = new AbortController();
      drawPage(body, projectDiffPage(patch, pageIndex), pageEvents.signal);
      updatePager();
    }

    for (const [button, delta] of [[previous, -1], [next, 1]] as const) {
      button.type = 'button';
      isolateControl(button, pagingEvents.signal);
      button.addEventListener('click', () => move(delta), { signal: pagingEvents.signal });
    }
    updatePager();
    pager.append(previous, status, next);
    host.append(pager);
  }

  return () => {
    pageEvents.abort();
    pagingEvents.abort();
    host.replaceChildren();
  };
}

export function ViewDiff({ patch, truncated }: { patch: string; truncated?: true }) {
  const host = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (host.current !== null) return drawDiff(host.current, patch, truncated);
  }, [patch, truncated]);
  return <div className="combine-view__diff" ref={host} />;
}
