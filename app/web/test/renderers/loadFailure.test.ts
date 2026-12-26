import { describe, expect, it, vi } from 'vitest';
import { drawDiagram, renderSource } from '../../src/renderers/lazy';

vi.mock('../../src/renderers/markdown/render', () => {
  throw new Error('chunk failed to load');
});

vi.mock('../../src/renderers/mermaid/render', () => {
  throw new Error('chunk failed to load');
});

it('501, 15: a Mermaid block of a document fails the same way', async () => {
  await expect(drawDiagram('a')).resolves.toEqual({ ok: false, error: { message: 'The mermaid renderer is not available.' } });
});

describe('renderSource when a renderer fails to load', () => {
  it('resolves to the not-available failure', async () => {
    await expect(renderSource('markdown', '# x')).resolves.toEqual({
      ok: false,
      error: { message: 'The markdown renderer is not available.' },
    });
  });
});
