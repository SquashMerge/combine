// @vitest-environment node
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { parseSync } from 'rolldown/utils';
import { describe, expect, it } from 'vitest';

const viewDir = resolve(import.meta.dirname, '../../../src/renderers/view');

const SIBLINGS = ['./binder', './schema'];
const FORBIDDEN_IDENTIFIERS = [
  'document',
  'window',
  'navigator',
  'globalThis',
  'self',
  'localStorage',
  'sessionStorage',
  'fetch',
  'XMLHttpRequest',
  'HTMLElement',
  'Element',
  'Intl',
  'Date',
  'require',
  'process',
  'setTimeout',
  'setInterval',
  'queueMicrotask',
  'performance',
  'crypto',
  'console',
  'eval',
  'Function',
];
const FORBIDDEN_CALLS = [
  'localeCompare',
  'at',
  'replaceAll',
  'hasOwn',
  'findLast',
  'findLastIndex',
  'toSorted',
  'toReversed',
  'toSpliced',
  'with',
];

/** An ESTree node as the parser returns it; only `type` is assumed. */
type AstNode = { type: string } & Record<string, unknown>;

function isNode(value: unknown): value is AstNode {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as { type?: unknown }).type === 'string'
  );
}

function sourceOf(node: unknown): string | null {
  if (!isNode(node) || node.type !== 'Literal') return null;
  return typeof node.value === 'string' ? node.value : null;
}

const FUNCTIONS = [
  'FunctionDeclaration',
  'FunctionExpression',
  'ArrowFunctionExpression',
];

/**
 * What the file breaks in the isolate subset (SPEC.md, "Validation pipeline", One binder). The
 * binder has no imports at all; every other file imports only its siblings, statically.
 */
function violations(file: string, source: string): string[] {
  const found: string[] = [];
  const isBinder = file === 'binder.ts';
  const parsed = parseSync(file, source, {
    lang: file.endsWith('.tsx') ? 'tsx' : 'ts',
    astType: 'ts',
  });
  if (parsed.errors.length > 0) {
    return [`doesn't parse: ${parsed.errors.map((e) => e.message).join('; ')}`];
  }
  if (source.includes('@tauri-apps')) found.push('names @tauri-apps');
  if (/^\s*\/\/\/\s*<reference/m.test(source)) found.push('has a /// <reference');

  const visit = (value: unknown, functionDepth: number): void => {
    if (Array.isArray(value)) {
      for (const child of value) visit(child, functionDepth);
      return;
    }
    if (!isNode(value)) return;
    let depth = functionDepth;
    switch (value.type) {
      case 'ImportDeclaration': {
        const specifier = sourceOf(value.source) ?? '';
        if (isBinder) found.push(`binder imports ${specifier}`);
        else if (!SIBLINGS.includes(specifier)) found.push(`imports ${specifier}`);
        break;
      }
      case 'ExportAllDeclaration':
        found.push('re-exports with export *');
        break;
      case 'ExportNamedDeclaration':
        if (isNode(value.source)) found.push('re-exports from a module');
        break;
      case 'ExportDefaultDeclaration':
        if (isBinder) found.push('has export default');
        break;
      case 'ImportExpression':
        found.push('has an import() expression');
        break;
      case 'TSImportType':
        found.push('has an import() type');
        break;
      case 'TSImportEqualsDeclaration':
        found.push('has an import = declaration');
        break;
      case 'PrivateIdentifier':
        found.push('has a private identifier');
        break;
      case 'PropertyDefinition':
        found.push('has a class field');
        break;
      case 'AwaitExpression':
        if (functionDepth === 0) found.push('has a top-level await');
        break;
      case 'Identifier':
        if (FORBIDDEN_IDENTIFIERS.includes(value.name as string)) {
          found.push(`names ${String(value.name)}`);
        }
        break;
      case 'AssignmentExpression':
        if (['??=', '||=', '&&='].includes(value.operator as string)) {
          found.push(`uses ${String(value.operator)}`);
        }
        break;
      case 'CallExpression': {
        const callee = value.callee;
        if (isNode(callee) && callee.type === 'MemberExpression' && isNode(callee.property)) {
          const name = callee.property.name;
          if (
            typeof name === 'string' &&
            (name.startsWith('toLocale') || FORBIDDEN_CALLS.includes(name))
          ) {
            found.push(`calls .${name}()`);
          }
        }
        break;
      }
      case 'Literal': {
        if (typeof value.value === 'number' && String(value.raw).includes('_')) {
          found.push(`has a numeric separator in ${String(value.raw)}`);
        }
        const regex = value.regex as { pattern: string; flags: string } | undefined;
        if (regex !== undefined) {
          if (/[dv]/.test(regex.flags)) found.push(`has regex flags ${regex.flags}`);
          if (regex.pattern.includes('(?<=') || regex.pattern.includes('(?<!')) {
            found.push('has a regex lookbehind');
          }
        }
        break;
      }
    }
    if (FUNCTIONS.includes(value.type)) depth += 1;
    for (const [key, child] of Object.entries(value)) {
      if (key !== 'parent') visit(child, depth);
    }
  };
  visit(parsed.program, 0);
  return found;
}

function viewFiles(): string[] {
  return readdirSync(viewDir, { recursive: true, encoding: 'utf8' })
    .filter((name) => name.endsWith('.ts') || name.endsWith('.tsx'))
    .sort();
}

describe('view language sources', () => {
  it('has binder.ts', () => {
    expect(viewFiles()).toContain('binder.ts');
  });

  it('keeps every file in the isolate subset, binder.ts with no imports at all', () => {
    for (const file of viewFiles()) {
      const source = readFileSync(join(viewDir, file), 'utf8');
      expect({ file, violations: violations(file, source) }).toEqual({ file, violations: [] });
    }
  });

  describe('the scan', () => {
    const scan = (file: string, source: string): string[] => violations(file, source);

    it('refuses every import form in the binder', () => {
      expect(scan('binder.ts', "import { x } from './schema';")).toEqual(['binder imports ./schema']);
      expect(scan('binder.ts', "import type { X } from './schema';")).toEqual(['binder imports ./schema']);
      expect(scan('binder.ts', "export * from './schema';")).toEqual(['re-exports with export *']);
      expect(scan('binder.ts', "export { x } from './schema';")).toEqual(['re-exports from a module']);
      expect(scan('binder.ts', 'export default 1;')).toEqual(['has export default']);
      expect(scan('binder.ts', "const m = import('./x');")).toEqual(['has an import() expression']);
      expect(scan('binder.ts', "type T = import('./x').T;")).toEqual(['has an import() type']);
      expect(scan('binder.ts', '/// <reference path="x" />\nexport const a = 1;')).toEqual([
        'has a /// <reference',
      ]);
    });

    it('lets the other files import their siblings, statically', () => {
      expect(scan('schema.ts', "import type { Tone } from './binder';")).toEqual([]);
      expect(scan('validate.ts', "import { NODES } from './schema';")).toEqual([]);
      expect(scan('validate.ts', "import { x } from './other';")).toEqual(['imports ./other']);
      expect(scan('validate.ts', "import { x } from 'react';")).toEqual(['imports react']);
      expect(scan('validate.ts', "const m = import('./binder');")).toEqual([
        'has an import() expression',
      ]);
      expect(scan('validate.ts', "import { t } from '@tauri-apps/api';")).toContain('names @tauri-apps');
    });

    it('refuses environment names, even as member names or types', () => {
      expect(scan('binder.ts', 'const a = document.title;')).toEqual(['names document']);
      expect(scan('binder.ts', 'const a = x.Date;')).toEqual(['names Date']);
      expect(scan('binder.ts', 'let a: Element;')).toEqual(['names Element']);
      expect(scan('binder.ts', 'const a = Intl.NumberFormat;')).toEqual(['names Intl']);
      expect(scan('binder.ts', 'const a = { console: 1 };')).toEqual(['names console']);
    });

    it('refuses locale and newer-than-ES2020 calls', () => {
      for (const call of [
        'x.toLocaleString()',
        'x.toLocaleDateString()',
        'a.localeCompare(b)',
        'a.at(0)',
        'a.replaceAll("a", "b")',
        'Object.hasOwn(a, "b")',
        'a.findLast(f)',
        'a.findLastIndex(f)',
        'a.toSorted()',
        'a.toReversed()',
        'a.toSpliced(0)',
        'a.with(0, 1)',
      ]) {
        expect(scan('binder.ts', `${call};`)).toHaveLength(1);
      }
      expect(scan('binder.ts', 'a.indexOf(b); a.slice(0);')).toEqual([]);
    });

    it('refuses syntax newer than ES2020', () => {
      expect(scan('binder.ts', 'const a = 1_000;')).toEqual(['has a numeric separator in 1_000']);
      expect(scan('binder.ts', 'class A { #x = 1; }')).toContain('has a private identifier');
      expect(scan('binder.ts', 'class A { x = 1; }')).toEqual(['has a class field']);
      expect(scan('binder.ts', 'let a; a ??= 1; a ||= 2; a &&= 3;')).toEqual([
        'uses ??=',
        'uses ||=',
        'uses &&=',
      ]);
      expect(scan('binder.ts', 'const r = /a/d;')).toEqual(['has regex flags d']);
      expect(scan('binder.ts', 'const r = /a/v;')).toEqual(['has regex flags v']);
      expect(scan('binder.ts', 'const r = /(?<=a)b/;')).toEqual(['has a regex lookbehind']);
      expect(scan('binder.ts', 'const r = /(?<!a)b/;')).toEqual(['has a regex lookbehind']);
      expect(scan('binder.ts', 'await x;')).toEqual(['has a top-level await']);
    });

    it('allows what ES2020 has', () => {
      expect(
        scan(
          'binder.ts',
          'const m = new Map<string, number>(); const a = x?.y ?? 2 ** 3; const r = /a(?=b)/g;' +
            ' async function f() { await g(); } const s = new Set(Array.from(m.keys()));',
        ),
      ).toEqual([]);
    });
  });
});
