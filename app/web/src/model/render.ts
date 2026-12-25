export type RendererName = 'mermaid' | 'markdown' | 'records';

/** `line` and `column` are 1-based and left out when unknown. */
export interface RenderError {
  message: string;
  line?: number;
  column?: number;
}

/** The first and last source line of a block, from 1. */
export type BlockLines = readonly [first: number, last: number];

/** `lines` has an entry for each block element of a Markdown drawing, in document order. */
export type RenderOutcome = { ok: true; fragment: DocumentFragment; lines?: readonly BlockLines[] } | { ok: false; error: RenderError };

/** `maxBytes` is the largest source it draws, where that isn't the usual limit. */
export type Renderer = (source: string, maxBytes?: number) => Promise<RenderOutcome>;
