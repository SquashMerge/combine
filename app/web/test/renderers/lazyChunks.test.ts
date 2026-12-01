// @vitest-environment node
import { resolve, sep } from 'node:path';
import type { OutputChunk, RolldownOutput } from 'rolldown';
import { build, type ResolvedConfig } from 'vite';
import { beforeAll, describe, expect, it } from 'vitest';

/**
 * AC7 on the built graph: whatever makes an import eager (a static import, an eager
 * `import.meta.glob`, a plugin), no renderer module and no renderer library is in the entry
 * chunk or anything it imports statically, and each renderer is reached from the entry only
 * through a dynamic import. The source scan in lazyRenderers.test.ts checks how the code is
 * written; this checks what a production build actually bundles.
 */

const webRoot = resolve(import.meta.dirname, '../..');
const srcRoot = resolve(webRoot, 'src') + sep;

const LAZY_DIRS = ['renderers/mermaid/', 'renderers/markdown/', 'renderers/records/', 'renderers/sanitize/'];
const RENDERER_LIBRARIES = ['pele', 'markdown-it', 'highlight.js', 'dompurify'];
// The records renderer joins this list when the data panel imports `renderRecords` from
// renderers/lazy.ts: until something does, the build drops the unused import().
const RENDERERS = ['renderers/mermaid/render.ts', 'renderers/markdown/render.ts'];

/** The parts of a Rolldown chunk the checks read. */
interface Chunk {
  fileName: string;
  isEntry: boolean;
  facadeModuleId: string | null;
  imports: string[];
  dynamicImports: string[];
  moduleIds: string[];
}

type Graph = ReadonlyMap<string, Chunk>;

function srcPath(id: string): string | null {
  const clean = id.split('?')[0] ?? id;
  if (!clean.startsWith(srcRoot)) return null;
  return clean.slice(srcRoot.length).split(sep).join('/');
}

/** A source path relative to `src`, or a dependency's path from its `node_modules`. */
function shortId(id: string): string {
  const path = srcPath(id);
  if (path !== null) return path;
  const at = id.lastIndexOf(`node_modules${sep}`);
  return at === -1 ? id : id.slice(at);
}

function isLazy(id: string): boolean {
  const path = srcPath(id);
  if (path !== null) return LAZY_DIRS.some((dir) => path.startsWith(dir));
  return RENDERER_LIBRARIES.some((name) =>
    id.split('?')[0]?.includes(`${sep}node_modules${sep}${name}${sep}`),
  );
}

/** The chunks reached from `start`, through static imports only or through dynamic ones too. */
function reach(graph: Graph, start: string, dynamic: boolean): Set<string> {
  const seen = new Set<string>();
  const queue = [start];
  while (queue.length > 0) {
    const name = queue.shift() as string;
    if (seen.has(name)) continue;
    const chunk = graph.get(name);
    if (chunk === undefined) continue;
    seen.add(name);
    queue.push(...chunk.imports);
    if (dynamic) queue.push(...chunk.dynamicImports);
  }
  return seen;
}

/**
 * What breaks AC7 in `graph`, from its one entry `entry`: a lazy module in the entry's static
 * closure, or a renderer that isn't in a chunk the entry reaches only through a dynamic import.
 */
function violations(graph: Graph, entry: string, renderers: readonly string[]): string[] {
  const eager = reach(graph, entry, false);
  const reachable = reach(graph, entry, true);
  const found: string[] = [];
  for (const name of eager) {
    const chunk = graph.get(name) as Chunk;
    for (const id of chunk.moduleIds.filter(isLazy)) {
      found.push(`eager: ${name}: ${shortId(id)}`);
    }
  }
  for (const renderer of renderers) {
    const holders = [...graph.values()].filter((chunk) =>
      chunk.moduleIds.some((id) => srcPath(id) === renderer),
    );
    if (holders.length === 0) found.push(`missing: ${renderer}`);
    for (const holder of holders) {
      if (eager.has(holder.fileName)) found.push(`eager renderer: ${renderer}`);
      else if (!reachable.has(holder.fileName)) found.push(`unreachable: ${renderer}`);
    }
  }
  return found;
}

/** A production build, in memory, with the app's own config; and the config Vite resolved. */
async function bundle(): Promise<{ graph: Map<string, Chunk>; config: ResolvedConfig }> {
  // Vitest sets NODE_ENV=test, and Vite keeps whatever NODE_ENV it finds, so without this the
  // build would not be a production one: `npm run build` runs with NODE_ENV=production.
  const previous = process.env.NODE_ENV;
  process.env.NODE_ENV = 'production';
  let config: ResolvedConfig | undefined;
  try {
    const result = (await build({
      root: webRoot,
      configFile: resolve(webRoot, 'vite.config.ts'),
      mode: 'production',
      logLevel: 'silent',
      build: { write: false, emptyOutDir: false },
      plugins: [
        {
          name: 'combine-ac7-resolved-config',
          configResolved(resolved) {
            config = resolved;
          },
        },
      ],
    })) as RolldownOutput | RolldownOutput[];
    if (config === undefined) throw new Error('Vite never resolved a config');
    const graph = new Map<string, Chunk>();
    for (const output of Array.isArray(result) ? result : [result]) {
      for (const item of output.output) {
        if (item.type === 'chunk') graph.set(item.fileName, item as OutputChunk);
      }
    }
    return { graph, config };
  } finally {
    if (previous === undefined) delete process.env.NODE_ENV;
    else process.env.NODE_ENV = previous;
  }
}

function chunk(fileName: string, parts: Partial<Chunk> = {}): Chunk {
  return {
    fileName,
    isEntry: false,
    facadeModuleId: null,
    imports: [],
    dynamicImports: [],
    moduleIds: [],
    ...parts,
  };
}

const src = (path: string) => srcRoot + path.split('/').join(sep);

describe('the AC7 graph check, on made-up graphs', () => {
  const entry = chunk('entry.js', {
    isEntry: true,
    imports: ['shared.js'],
    dynamicImports: ['lazy.js'],
    moduleIds: [src('main.ts')],
  });
  const shared = chunk('shared.js', { moduleIds: [src('renderers/lazy.ts')] });

  it('accepts a renderer in a static dependency of a dynamically imported chunk', () => {
    const graph = new Map([
      ['entry.js', entry],
      ['shared.js', shared],
      ['lazy.js', chunk('lazy.js', { imports: ['renderer.js'] })],
      ['renderer.js', chunk('renderer.js', { moduleIds: [src('renderers/mermaid/render.ts')] })],
    ]);
    expect(violations(graph, 'entry.js', ['renderers/mermaid/render.ts'])).toEqual([]);
  });

  it('rejects a renderer only an unrelated chunk imports dynamically', () => {
    const graph = new Map([
      ['entry.js', { ...entry, dynamicImports: [] }],
      ['shared.js', shared],
      ['orphan.js', chunk('orphan.js', { dynamicImports: ['renderer.js'] })],
      ['renderer.js', chunk('renderer.js', { moduleIds: [src('renderers/mermaid/render.ts')] })],
    ]);
    expect(violations(graph, 'entry.js', ['renderers/mermaid/render.ts'])).toEqual([
      'unreachable: renderers/mermaid/render.ts',
    ]);
  });

  it('rejects a renderer or its library in the static closure, and a missing renderer', () => {
    const graph = new Map([
      ['entry.js', entry],
      [
        'shared.js',
        chunk('shared.js', {
          moduleIds: [src('renderers/mermaid/render.ts'), '/x/node_modules/pele/dist/pele.js'],
        }),
      ],
    ]);
    expect(
      violations(graph, 'entry.js', ['renderers/mermaid/render.ts', 'renderers/markdown/render.ts']),
    ).toEqual([
      'eager: shared.js: renderers/mermaid/render.ts',
      'eager: shared.js: node_modules/pele/dist/pele.js',
      'eager renderer: renderers/mermaid/render.ts',
      'missing: renderers/markdown/render.ts',
    ]);
  });
});

describe('AC7 in the production bundle', () => {
  let graph: Map<string, Chunk>;
  let config: ResolvedConfig;
  let entry: string;

  beforeAll(async () => {
    ({ graph, config } = await bundle());
    const entries = [...graph.values()].filter((item) => item.isEntry);
    entry = entries[0]?.fileName ?? '';
  }, 120_000);

  it('is a production build', () => {
    expect(config.isProduction).toBe(true);
    expect(config.env.PROD).toBe(true);
    expect(config.mode).toBe('production');
  });

  it('has one entry, from index.html, whose static closure holds main.ts', () => {
    const entries = [...graph.values()].filter((item) => item.isEntry);
    expect(entries.map((item) => item.facadeModuleId?.slice(webRoot.length + 1))).toEqual([
      'index.html',
    ]);
    const eager = [...reach(graph, entry, false)].flatMap((name) =>
      (graph.get(name) as Chunk).moduleIds.map(srcPath),
    );
    expect(eager).toContain('main.ts');
    expect(eager).toContain('renderers/lazy.ts');
  });

  it('keeps every renderer module and library out of the entry, and loads each renderer lazily', () => {
    expect(violations(graph, entry, RENDERERS)).toEqual([]);
  });
});
