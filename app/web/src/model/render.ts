export type RendererName = 'mermaid' | 'markdown' | 'records';

/** `line` and `column` are 1-based and left out when unknown. */
export interface RenderError {
  message: string;
  line?: number;
  column?: number;
}

export type RenderOutcome = { ok: true; fragment: DocumentFragment } | { ok: false; error: RenderError };

/** `maxBytes` is the largest source it draws, where that isn't the usual limit. */
export type Renderer = (source: string, maxBytes?: number) => Promise<RenderOutcome>;
