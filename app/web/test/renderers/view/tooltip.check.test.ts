// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { bindView } from '../../../src/renderers/view/binder';
import type { BindResult, BoundNode } from '../../../src/renderers/view/binder';
import { validateView } from '../../../src/renderers/view/validate';

const NOW = 1796558400000;
const RECORDS = [{ t: 'one', at: '2026-12-10T00:00:00Z', tags: ['a'], url: 'https://example.com' }];

const NODE_KINDS = [
  'stack',
  'row',
  'section',
  'empty',
  'list',
  'table',
  'fields',
  'markdown',
  'text',
  'badge',
  'chips',
  'time',
  'link',
] as const;

type Kind = (typeof NODE_KINDS)[number];

function err(pointer: string, message: string) {
  return { at: 'view', pointer, message };
}

function tooltipped(kind: Kind, tooltip: unknown): { [name: string]: unknown } {
  switch (kind) {
    case 'stack':
    case 'row':
      return { node: kind, tooltip, children: [] };
    case 'section':
      return { node: 'section', title: 'S', tooltip, children: [] };
    case 'empty':
      return {
        node: 'list',
        item: { node: 'text', value: '/t' },
        items: '/none',
        empty: { node: 'empty', text: 'x', tooltip },
      };
    case 'list':
      return { node: 'list', tooltip, item: { node: 'text', value: '/t' } };
    case 'table':
      return { node: 'table', tooltip, columns: [{ label: 'T', cell: { node: 'text', value: '/t' } }] };
    case 'fields':
      return { node: 'fields', tooltip, fields: [{ label: 'L', value: { node: 'text', value: '/t' } }] };
    case 'markdown':
      return { node: 'markdown', value: 'Body', tooltip };
    case 'text':
    case 'badge':
      return { node: kind, value: '/t', tooltip };
    case 'chips':
      return { node: 'chips', value: '/tags', tooltip };
    case 'time':
      return { node: 'time', value: '/at', tooltip };
    case 'link':
      return { node: 'link', label: '/t', url: '/url', tooltip };
  }
}

function bind(view: unknown, records: readonly unknown[] = RECORDS): BindResult {
  return bindView(view, records, { now_ms: NOW, zone: 0 });
}

function tree(view: unknown, records: readonly unknown[] = RECORDS): BoundNode {
  const result = bind(view, records);
  if (!result.ok || result.tree === null) throw new Error('expected a bound tree');
  return result.tree;
}

describe('check', () => {
  it.each(NODE_KINDS)('accepts tooltip on a %s node', (kind) => {
    expect(validateView(tooltipped(kind, 'K {/t}'))).toEqual([]);
  });

  it('refuses a non-string tooltip', () => {
    expect(validateView({ node: 'text', value: '/t', tooltip: 1 })).toEqual([
      err('/tooltip', 'must be a string'),
    ]);
  });

  it('refuses a bad template', () => {
    expect(validateView({ node: 'text', value: '/t', tooltip: '{/t' })).toEqual([
      err('/tooltip', "isn't a valid template: has a { with no }"),
    ]);
  });

  it('refuses a bad pointer', () => {
    const errors = validateView({ node: 'text', value: '/t', tooltip: '/a~2' });
    expect(errors).toHaveLength(1);
    expect(errors[0]?.pointer).toBe('/tooltip');
    expect(errors[0]?.message).toMatch(/^isn't a valid pointer: /);
  });

  it('column and field refuse tooltip', () => {
    const cell = { node: 'text', value: '/t' };
    expect(
      validateView({ node: 'table', columns: [{ label: 'T', cell, tooltip: 'x' }] }),
    ).toEqual([err('/columns/0/tooltip', "isn't a member of a column")]);
    expect(
      validateView({ node: 'fields', fields: [{ label: 'L', value: cell, tooltip: 'x' }] }),
    ).toEqual([err('/fields/0/tooltip', "isn't a member of a field")]);
  });

  it('checks tooltip in member order', () => {
    expect(validateView({ node: 'text', value: '{/x', tooltip: '{/y' }).map((e) => e.pointer)).toEqual([
      '/tooltip',
      '/value',
    ]);
  });
});

describe('bind', () => {
  it.each(NODE_KINDS)('binds the tooltip of a %s node', (kind) => {
    expect(tree(tooltipped(kind, 'K {/t}')).tooltip).toBe('K one');
  });

  it('leaves empty text out', () => {
    for (const tooltip of ['', '{/missing}']) {
      const bound = tree({ node: 'text', value: '/t', tooltip });
      expect(bound).toEqual({ node: 'text', text: 'one', tone: 'neutral' });
      expect('tooltip' in bound).toBe(false);
    }
  });

  it('binds a list or table tooltip in the outer context', () => {
    const records = [{ t: 'outer', rows: [{ t: 'inner' }] }];
    const list = tree(
      { node: 'list', items: '/rows', tooltip: 'L {/t}', item: { node: 'text', value: '/t' } },
      records,
    );
    expect(list.tooltip).toBe('L outer');
    const table = tree(
      {
        node: 'table',
        items: '/rows',
        tooltip: 'T {/t}',
        columns: [{ label: 'C', cell: { node: 'text', value: '/t' } }],
      },
      records,
    );
    expect(table.tooltip).toBe('T outer');
  });

  it('binds an item tooltip in the item context', () => {
    const records = [{ t: 'outer', rows: [{ t: 'inner' }] }];
    const list = tree(
      {
        node: 'list',
        items: '/rows',
        item: { node: 'text', value: '/t', tooltip: 'I {/t}' },
      },
      records,
    );
    if (list.node !== 'list') throw new Error('expected a list');
    expect(list.items[0]?.item.tooltip).toBe('I inner');
    expect('tooltip' in list).toBe(false);
  });

  it('binds value, then tooltip, then on', () => {
    const records = [{ a: 'x', b: 'y', c: 'z' }];
    const first = (view: unknown): string | undefined => {
      const result = bind(view, records);
      return result.ok ? undefined : result.errors[0]?.pointer;
    };
    const on = { click: [{ type: 'copy', value: '{/c:number}' }] };
    expect(first({ node: 'text', value: '{/a:number}', tooltip: '{/b:number}', on })).toBe('/0/a');
    expect(first({ node: 'text', value: '/a', tooltip: '{/b:number}', on })).toBe('/0/b');
    expect(first({ node: 'text', value: '/a', tooltip: '{/b}', on })).toBe('/0/c');
  });

  it('binds no tooltip for a node replaced by its empty', () => {
    const empty = tree(
      {
        node: 'stack',
        tooltip: 'Stack {/t}',
        children: [],
        empty: { node: 'empty', text: 'None' },
      },
      [],
    );
    expect(empty).toEqual({ node: 'empty', text: 'None' });
    const list = tree(
      {
        node: 'list',
        items: '/none',
        tooltip: 'List {/t}',
        item: { node: 'text', value: '/t' },
        empty: { node: 'empty', text: 'None' },
      },
      RECORDS,
    );
    expect(list).toEqual({ node: 'empty', text: 'None' });
  });

  it('a relative tooltip reports relativeUntilMs', () => {
    const records = [{ t: 'one', ms: NOW - 1000 }];
    const inputs = { now_ms: NOW, zone: 0 };
    const viaTooltip = bindView({ node: 'text', value: '/t', tooltip: '{/ms:relative}' }, records, inputs, true);
    const viaValue = bindView({ node: 'text', value: '{/ms:relative}' }, records, inputs, true);
    if (!viaTooltip.ok || !viaValue.ok) throw new Error('expected a bound tree');
    expect(viaTooltip.relativeUntilMs).not.toBeNull();
    expect(viaTooltip.relativeUntilMs).toBe(viaValue.relativeUntilMs);
  });
});
