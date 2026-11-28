// @vitest-environment node
import { resolve, sep } from 'node:path';
import type { OutputChunk, RolldownOutput } from 'rolldown';
import { build } from 'vite';
import { beforeAll, describe, expect, it } from 'vitest';

/**
 * AC7 on the built graph: whatever makes an import eager (a static import, an eager
 * `import.meta.glob`, a plugin), no renderer module and no renderer library is in the entry
 * chunk or anything it imports statically. The source scan in lazyRenderers.test.ts checks how
 * the code is written; this checks what Vite actually bundles.
 */

const webRoot = resolve(import.meta.dirname, '../..');
const srcRoot = resolve(webRoot, 'src') + sep;

const LAZY_DIRS = ['renderers/mermaid/', 'renderers/markdown/', 'renderers/sanitize/'];
const RENDERER_LIBRARIES = ['pele', 'markdown-it', 'highlight.js', 'dompurify'];
const RENDERERS = ['renderers/mermaid/render.ts', 'renderers/markdown/render.ts'];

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

/** The entry chunks and every chunk they reach through static imports. */
function staticClosure(chunks: Map<string, OutputChunk>): OutputChunk[] {
  const seen = new Set<string>();
  const queue = [...chunks.values()].filter((chunk) => chunk.isEntry).map((c) => c.fileName);
  const out: OutputChunk[] = [];
  while (queue.length > 0) {
    const name = queue.shift() as string;
    if (seen.has(name)) continue;
    seen.add(name);
    const chunk = chunks.get(name);
    if (chunk === undefined) continue;
    out.push(chunk);
    queue.push(...chunk.imports);
  }
  return out;
}

async function bundle(): Promise<Map<string, OutputChunk>> {
  const result = (await build({
    root: webRoot,
    configFile: resolve(webRoot, 'vite.config.ts'),
    logLevel: 'silent',
    build: { write: false, emptyOutDir: false },
  })) as RolldownOutput | RolldownOutput[];
  const outputs = Array.isArray(result) ? result : [result];
  const chunks = new Map<string, OutputChunk>();
  for (const output of outputs) {
    for (const item of output.output) {
      if (item.type === 'chunk') chunks.set(item.fileName, item);
    }
  }
  return chunks;
}

describe('AC7 in the built bundle', () => {
  let chunks: Map<string, OutputChunk>;

  beforeAll(async () => {
    chunks = await bundle();
  }, 120_000);

  it('builds one entry, from index.html, whose static closure holds main.ts', () => {
    const entries = [...chunks.values()].filter((chunk) => chunk.isEntry);
    expect(entries.map((chunk) => chunk.facadeModuleId?.slice(webRoot.length + 1))).toEqual([
      'index.html',
    ]);
    const eager = staticClosure(chunks).flatMap((chunk) => chunk.moduleIds.map(srcPath));
    expect(eager).toContain('main.ts');
    expect(eager).toContain('renderers/lazy.ts');
  });

  it('keeps every renderer module and library out of the entry and its static imports', () => {
    const eager = staticClosure(chunks).flatMap((chunk) =>
      chunk.moduleIds.filter(isLazy).map((id) => `${chunk.fileName}: ${shortId(id)}`),
    );
    expect(eager).toEqual([]);
  });

  it('reaches each renderer through a dynamic import', () => {
    const eagerNames = new Set(staticClosure(chunks).map((chunk) => chunk.fileName));
    const dynamicTargets = new Set(
      [...chunks.values()].flatMap((chunk) => chunk.dynamicImports),
    );
    for (const renderer of RENDERERS) {
      const holder = [...chunks.values()].find((chunk) =>
        chunk.moduleIds.some((id) => srcPath(id) === renderer),
      );
      expect(holder, `${renderer} is not in the bundle`).toBeDefined();
      if (holder === undefined) continue;
      expect(eagerNames.has(holder.fileName), `${renderer} is in an eager chunk`).toBe(false);
      expect(dynamicTargets.has(holder.fileName), `${renderer} is not dynamically imported`).toBe(
        true,
      );
    }
  });
});
