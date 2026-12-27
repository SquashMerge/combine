export type RendererName = 'mermaid' | 'markdown' | 'records' | 'web';

/** What a web panel shows in a window without the app's native views. */
export const NO_WEB_PAGES = "This window can't show web pages.";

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

/** `size` is the drawing's SVG in characters. `limit`: it is too large, and `message` says of what. */
export type DiagramOutcome = { ok: true; fragment: DocumentFragment; size: number } | { ok: false; error: RenderError; limit?: true };

/** `maxBytes` is the largest source it draws, where that isn't the usual limit. */
export type Renderer = (source: string, maxBytes?: number) => Promise<RenderOutcome>;
