import { PeleError, render } from 'pele';
import type { DiagramOutcome, Renderer } from '../../model/render';
import {
  MAX_BLOCK_BYTES,
  MAX_BLOCK_EDGES,
  MAX_BLOCK_SVG_CHARACTERS,
  MAX_SOURCE_BYTES,
  failure,
  failureFrom,
  refuseOversizedSource,
  wrapFragment,
} from '../outcome';
import { sanitize } from '../sanitize/sanitize';
import './mermaid.css';

interface Limits {
  limit: number;
  maxEdges: number;
  outputLimit: number;
}

let count = 0;

async function draw(source: string, limits: Limits): Promise<DiagramOutcome> {
  try {
    const refused = refuseOversizedSource(source, limits.limit);
    if (refused) return { ...refused, limit: true };
    const result = await render(source, {
      ...limits,
      linkSchemes: ['https', 'http'],
      imageSchemes: ['data'],
      idPrefix: `combine-mermaid-${++count}-`,
    });
    const content = sanitize(result.svg, 'svg');
    if (content.querySelector('svg') === null) {
      return failure('The diagram has no SVG after sanitizing.');
    }
    return { ok: true, fragment: wrapFragment('combine-mermaid', content), size: result.svg.length };
  } catch (e) {
    if (e instanceof PeleError) {
      const failed = failure(e.message, e.line, e.column);
      return e.code === 'limit' ? { ...failed, limit: true } : failed;
    }
    return failureFrom(e);
  }
}

export const renderMermaid: Renderer = async (source) => {
  const outcome = await draw(source, { limit: MAX_SOURCE_BYTES, maxEdges: 51_200, outputLimit: 4_000_000 });
  return outcome.ok ? { ok: true, fragment: outcome.fragment } : { ok: false, error: outcome.error };
};

/** Draws one Mermaid block of a Markdown document, which has smaller limits than a panel of its own. */
export async function renderBlock(source: string): Promise<DiagramOutcome> {
  const outcome = await draw(source, { limit: MAX_BLOCK_BYTES, maxEdges: MAX_BLOCK_EDGES, outputLimit: MAX_BLOCK_SVG_CHARACTERS });
  if (outcome.ok || outcome.limit !== true) return outcome;
  const { message } = outcome.error;
  const reason = message.startsWith('Edge limit') ? `it has more than ${MAX_BLOCK_EDGES} edges`
    : message.startsWith('Diagram output') ? `its drawing has more than ${MAX_BLOCK_SVG_CHARACTERS.toLocaleString('en-US')} characters`
      : message;
  return { ok: false, error: { message: reason }, limit: true };
}
