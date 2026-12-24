import { readdirSync, readFileSync } from 'node:fs';
import { join, posix, relative, resolve, sep } from 'node:path';
import { parseSync } from 'rolldown/utils';
import { describe, expect, it } from 'vitest';

const srcRoot = resolve(import.meta.dirname, '../../src');

const LAZY_DIRS = [
  'renderers/mermaid/',
  'renderers/markdown/',
  'renderers/records/',
  'renderers/sanitize/',
];
const RENDERER_LIBRARIES = ['pele', 'markdown-it', 'highlight.js', 'dompurify'];
const LAZY_ENTRY = 'renderers/lazy.ts';
const ALLOWED_DYNAMIC = ['./mermaid/render', './markdown/render', './markdown/diffColour', './records/render'];
const ENTRY = 'main.ts';

type FileMap = ReadonlyMap<string, string>;

interface Violation {
  rule: 1 | 2 | 3 | 4;
  file: string;
  detail: string;
}

interface StaticImport {
  specifier: string;
  typeOnly: boolean;
}

interface DynamicImport {
  /** Null when the argument is not a string literal. */
  specifier: string | null;
}

interface Imports {
  statics: StaticImport[];
  dynamics: DynamicImport[];
}

/** An ESTree node as the parser returns it; only `type` is assumed. */
type AstNode = { type: string } & Record<string, unknown>;

function isNode(value: unknown): value is AstNode {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as { type?: unknown }).type === 'string'
  );
}

/** The string a literal or a template without substitutions spells, escapes decoded. */
function literalValue(node: unknown): string | null {
  if (!isNode(node)) return null;
  if (node.type === 'Literal' && typeof node.value === 'string') {
    return node.value;
  }
  if (
    node.type === 'TemplateLiteral' &&
    Array.isArray(node.expressions) &&
    node.expressions.length === 0
  ) {
    const quasis = node.quasis as { value: { cooked: string | null } }[];
    return quasis[0]?.value.cooked ?? null;
  }
  return null;
}

/**
 * The file's imports, read by the oxc parser that Vite's bundler uses, so comments, strings,
 * escapes, templates and JSX are read as the bundler reads them. A statement-level
 * `import type` or `export type` is type-only; `import { type X }` still loads the module.
 */
function importsOf(file: string, source: string): Imports {
  const parsed = parseSync(file, source, {
    lang: file.endsWith('.tsx') ? 'tsx' : 'ts',
    astType: 'ts',
  });
  if (parsed.errors.length > 0) {
    const messages = parsed.errors.map((error) => error.message).join('; ');
    throw new Error(`${file} doesn't parse: ${messages}`);
  }
  const statics: StaticImport[] = [];
  const dynamics: DynamicImport[] = [];
  const visit = (value: unknown): void => {
    if (Array.isArray(value)) {
      value.forEach(visit);
      return;
    }
    if (typeof value !== 'object' || value === null) return;
    if (isNode(value)) {
      switch (value.type) {
        case 'ImportDeclaration':
          statics.push({
            specifier: literalValue(value.source) ?? '',
            typeOnly: value.importKind === 'type',
          });
          break;
        case 'ExportNamedDeclaration':
        case 'ExportAllDeclaration':
          if (isNode(value.source)) {
            statics.push({
              specifier: literalValue(value.source) ?? '',
              typeOnly: value.exportKind === 'type',
            });
          }
          break;
        case 'ImportExpression':
          dynamics.push({ specifier: literalValue(value.source) });
          break;
      }
    }
    for (const [key, child] of Object.entries(value)) {
      if (key !== 'parent') visit(child);
    }
  };
  visit(parsed.program);
  return { statics, dynamics };
}

function packageName(specifier: string): string {
  const parts = specifier.split('/');
  return specifier.startsWith('@')
    ? parts.slice(0, 2).join('/')
    : (parts[0] ?? '');
}

function isLibrary(specifier: string): boolean {
  return (
    !specifier.startsWith('.') &&
    RENDERER_LIBRARIES.includes(packageName(specifier))
  );
}

function inLazyDir(path: string): boolean {
  return LAZY_DIRS.some((dir) => path.startsWith(dir));
}

/** The path a relative specifier points at, as a file in the map when there is one. */
function resolveSpecifier(
  from: string,
  specifier: string,
  files: FileMap,
): string | null {
  if (!specifier.startsWith('.')) return null;
  const base = posix.normalize(posix.join(posix.dirname(from), specifier));
  const found = [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    `${base}/index.ts`,
    `${base}/index.tsx`,
  ].find((candidate) => files.has(candidate));
  return found ?? base;
}

function lazyCheck(files: FileMap): Violation[] {
  const violations: Violation[] = [];
  const add = (rule: Violation['rule'], file: string, detail: string): void => {
    violations.push({ rule, file, detail });
  };

  for (const [file, source] of files) {
    const fromLazy = inLazyDir(file);
    const { statics, dynamics } = importsOf(file, source);

    for (const { specifier } of [...statics, ...dynamics]) {
      if (specifier !== null && isLibrary(specifier) && !fromLazy) {
        add(1, file, specifier);
      }
    }
    for (const { specifier, typeOnly } of statics) {
      const target = resolveSpecifier(file, specifier, files);
      if (!typeOnly && target !== null && inLazyDir(target) && !fromLazy) {
        add(2, file, specifier);
      }
    }
    for (const { specifier } of dynamics) {
      if (specifier === null) {
        add(3, file, 'import() with a non-literal argument');
        continue;
      }
      const target = resolveSpecifier(file, specifier, files);
      if (target === null || !inLazyDir(target)) continue;
      if (file !== LAZY_ENTRY || !ALLOWED_DYNAMIC.includes(specifier)) {
        add(3, file, specifier);
      }
    }
  }

  const entrySpecifiers = importsOf(
    LAZY_ENTRY,
    files.get(LAZY_ENTRY) ?? '',
  ).dynamics.map((d) => d.specifier);
  for (const allowed of ALLOWED_DYNAMIC) {
    if (entrySpecifiers.filter((s) => s === allowed).length !== 1) {
      add(3, LAZY_ENTRY, `expected exactly one import('${allowed}')`);
    }
  }

  const seen = new Set<string>();
  const queue = [ENTRY];
  for (let file = queue.pop(); file !== undefined; file = queue.pop()) {
    if (seen.has(file)) continue;
    seen.add(file);
    for (const { specifier, typeOnly } of importsOf(
      file,
      files.get(file) ?? '',
    ).statics) {
      if (typeOnly) continue;
      if (isLibrary(specifier)) {
        add(4, file, specifier);
        continue;
      }
      const target = resolveSpecifier(file, specifier, files);
      if (target === null) continue;
      if (inLazyDir(target)) add(4, file, target);
      else if (files.has(target)) queue.push(target);
    }
  }

  return violations;
}

function sourceFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sourceFiles(path);
    return /\.tsx?$/.test(entry.name) ? [path] : [];
  });
}

function realFiles(): Map<string, string> {
  return new Map(
    sourceFiles(srcRoot).map((path) => [
      relative(srcRoot, path).split(sep).join('/'),
      readFileSync(path, 'utf8'),
    ]),
  );
}

const CLEAN_MAP: [string, string][] = [
  [
    'main.ts',
    "import { App } from './shell/App';\nimport { renderSource } from './renderers/lazy';\n",
  ],
  [
    'shell/App.ts',
    "import type { Renderer } from '../renderers/markdown/render';\nexport const x = 1;\n",
  ],
  [
    'renderers/lazy.ts',
    "export async function f() {\n  await import('./mermaid/render');\n  await import('./markdown/render');\n  await import('./markdown/diffColour');\n  await import('./records/render');\n}\n",
  ],
  [
    'renderers/mermaid/render.ts',
    "import { render } from 'pele';\nimport { s } from '../sanitize/sanitize';\n",
  ],
  [
    'renderers/markdown/render.ts',
    "import MarkdownIt from 'markdown-it';\nimport hljs from 'highlight.js/lib/core';\n",
  ],
  ['renderers/records/render.ts', "import { x } from '../outcome';\n"],
  ['renderers/sanitize/sanitize.ts', "import DOMPurify from 'dompurify';\n"],
];

function mapWith(extra: [string, string][]): FileMap {
  return new Map([...CLEAN_MAP, ...extra]);
}

describe('lazy renderer chunking', () => {
  it('keeps the renderers out of the static closure of src/main.ts', () => {
    expect(lazyCheck(realFiles())).toEqual([]);
  });

  describe('self-test on a synthetic file map', () => {
    it('reports nothing for the clean map', () => {
      expect(lazyCheck(mapWith([]))).toEqual([]);
    });

    it('reports a renderer library outside a lazy directory (rule 1)', () => {
      const found = lazyCheck(
        mapWith([['shell/Bad.ts', "import { render } from 'pele';\n"]]),
      );
      expect(found).toContainEqual({
        rule: 1,
        file: 'shell/Bad.ts',
        detail: 'pele',
      });
    });

    it('reports a library subpath outside a lazy directory (rule 1)', () => {
      const found = lazyCheck(
        mapWith([
          ['shell/Bad.ts', "import hljs from 'highlight.js/lib/core';\n"],
        ]),
      );
      expect(found).toContainEqual({
        rule: 1,
        file: 'shell/Bad.ts',
        detail: 'highlight.js/lib/core',
      });
    });

    it('reports a static import into a lazy directory (rule 2)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/Bad.ts',
            "import { renderMarkdown } from '../renderers/markdown/render';\n",
          ],
        ]),
      );
      expect(found).toContainEqual({
        rule: 2,
        file: 'panels/Bad.ts',
        detail: '../renderers/markdown/render',
      });
    });

    it('reports an `export from` and a side-effect import into a lazy directory (rule 2)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/ReExport.ts',
            "export { renderMermaid } from '../renderers/mermaid/render';\n",
          ],
          ['panels/Effect.ts', "import '../renderers/sanitize/sanitize';\n"],
        ]),
      );
      expect(found).toContainEqual({
        rule: 2,
        file: 'panels/ReExport.ts',
        detail: '../renderers/mermaid/render',
      });
      expect(found).toContainEqual({
        rule: 2,
        file: 'panels/Effect.ts',
        detail: '../renderers/sanitize/sanitize',
      });
    });

    it('reports `import { type X }` into a lazy directory (rule 2)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/Bad.ts',
            "import { type Renderer } from '../renderers/markdown/render';\n",
          ],
        ]),
      );
      expect(found.map((v) => v.rule)).toContain(2);
    });

    it('exempts `import type` and `export type` statements (rule 2)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/Types.ts',
            "import type { Renderer } from '../renderers/markdown/render';\nexport type { Renderer } from '../renderers/markdown/render';\n",
          ],
        ]),
      );
      expect(found).toEqual([]);
    });

    it('reports an import() into a lazy directory outside lazy.ts (rule 3)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/Bad.ts',
            "const m = import('../renderers/markdown/render');\n",
          ],
        ]),
      );
      expect(found).toContainEqual({
        rule: 3,
        file: 'panels/Bad.ts',
        detail: '../renderers/markdown/render',
      });
    });

    it('reports an extra import() in lazy.ts and a non-literal import() (rule 3)', () => {
      const found = lazyCheck(
        new Map([
          ...CLEAN_MAP.filter(([path]) => path !== LAZY_ENTRY),
          [
            LAZY_ENTRY,
            "const a = import('./mermaid/render');\nconst b = import('./markdown/render');\nconst e = import('./markdown/diffColour');\nconst r = import('./records/render');\nconst c = import('./sanitize/sanitize');\nconst d = import(name);\n",
          ],
        ]),
      );
      expect(found).toContainEqual({
        rule: 3,
        file: LAZY_ENTRY,
        detail: './sanitize/sanitize',
      });
      expect(found).toContainEqual({
        rule: 3,
        file: LAZY_ENTRY,
        detail: 'import() with a non-literal argument',
      });
    });

    it('reports a missing import() in lazy.ts (rule 3)', () => {
      const found = lazyCheck(
        new Map([
          ...CLEAN_MAP.filter(([path]) => path !== LAZY_ENTRY),
          [LAZY_ENTRY, "const a = import('./mermaid/render');\nconst r = import('./records/render');\n"],
        ]),
      );
      expect(found).toContainEqual({
        rule: 3,
        file: LAZY_ENTRY,
        detail: "expected exactly one import('./markdown/render')",
      });
    });

    it('reports a lazy file in the static closure of main.ts (rule 4)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'main.ts',
            "import { x } from './shell/App';\nimport './shell/Chain';\n",
          ],
          [
            'shell/Chain.ts',
            "import { y } from '../renderers/markdown/render';\n",
          ],
        ]),
      );
      expect(found).toContainEqual({
        rule: 4,
        file: 'shell/Chain.ts',
        detail: 'renderers/markdown/render.ts',
      });
    });

    it('reports a renderer library in the static closure of main.ts (rule 4)', () => {
      const found = lazyCheck(
        mapWith([
          ['main.ts', "import './shell/Chain';\n"],
          ['shell/Chain.ts', "import MarkdownIt from 'markdown-it';\n"],
        ]),
      );
      expect(found).toContainEqual({
        rule: 4,
        file: 'shell/Chain.ts',
        detail: 'markdown-it',
      });
    });

    it('reports an import that follows other code on its line', () => {
      const found = lazyCheck(
        mapWith([
          ['shell/Bad.ts', "const a = 1; import { render } from 'pele';\n"],
        ]),
      );
      expect(found).toContainEqual({ rule: 1, file: 'shell/Bad.ts', detail: 'pele' });
    });

    it('reports an import between strings that look like a comment', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/Bad.ts',
            "const open = '/*';\nimport { r } from '../renderers/markdown/render';\nconst close = '*/';\n",
          ],
        ]),
      );
      expect(found).toContainEqual({
        rule: 2,
        file: 'panels/Bad.ts',
        detail: '../renderers/markdown/render',
      });
    });

    it('reports a specifier spelled with a unicode escape', () => {
      const found = lazyCheck(
        mapWith([
          ['panels/Bad.ts', "import { r } from '../renderers/\\u006darkdown/render';\n"],
        ]),
      );
      expect(found).toContainEqual({
        rule: 2,
        file: 'panels/Bad.ts',
        detail: '../renderers/markdown/render',
      });
    });

    it('reads JSX text and template literals as the bundler does', () => {
      const found = lazyCheck(
        mapWith([
          [
            'panels/View.tsx',
            "const t = `import x from 'pele'`;\nexport const V = () => <p>Don't import from 'pele'</p>;\n",
          ],
        ]),
      );
      expect(found).toEqual([]);
    });

    it('does not follow import() or type-only imports into the closure (rule 4)', () => {
      const found = lazyCheck(
        mapWith([
          [
            'main.ts',
            "import type { Renderer } from './renderers/markdown/render';\nimport './renderers/lazy';\n",
          ],
        ]),
      );
      expect(found.filter((v) => v.rule === 4)).toEqual([]);
    });
  });
});
