import type { RenderOutcome } from '../model/render';

type RenderFailure = Extract<RenderOutcome, { ok: false }>;

export const MAX_SOURCE_BYTES = 204_800;
/** The largest project file a file panel draws: what the daemon reads of one. */
export const MAX_FILE_BYTES = 2_097_152;
/** Of one Mermaid block of a Markdown document. The daemon has the same limits: `test/fixtures/note-diagram-limits.json`. */
export const MAX_BLOCK_BYTES = 20_000;
export const MAX_BLOCK_EDGES = 500;
export const MAX_BLOCK_SVG_CHARACTERS = 500_000;
/** Of all the Mermaid blocks a Markdown document draws. */
export const MAX_NOTE_DIAGRAMS = 50;
export const MAX_NOTE_SOURCE_BYTES = 100_000;
export const MAX_NOTE_SVG_CHARACTERS = 4_000_000;

const UNKNOWN_FAILURE_MESSAGE = 'The source could not be rendered.';

/** A failure outcome for a source over `maxBytes`, or null when it fits. */
export function refuseOversizedSource(source: string, maxBytes = MAX_SOURCE_BYTES): RenderFailure | null {
  // A string never has more UTF-16 units than UTF-8 bytes, so the cheap check goes first.
  if (
    source.length <= maxBytes &&
    new TextEncoder().encode(source).byteLength <= maxBytes
  ) {
    return null;
  }
  return { ok: false, error: { message: `The source is larger than ${maxBytes.toLocaleString('en-US')} bytes.` } };
}

function isPosition(n: number | undefined): n is number {
  return n !== undefined && Number.isInteger(n) && n > 0;
}

export function failure(message: string, line?: number, column?: number): RenderFailure {
  return {
    ok: false,
    error: {
      message,
      ...(isPosition(line) ? { line } : {}),
      ...(isPosition(column) ? { column } : {}),
    },
  };
}

export function failureFrom(thrown: unknown): RenderFailure {
  return failure(
    thrown instanceof Error && thrown.message !== '' ? thrown.message : UNKNOWN_FAILURE_MESSAGE,
  );
}

export function wrapFragment(className: string, content: DocumentFragment): DocumentFragment {
  const wrapper = document.createElement('div');
  wrapper.className = className;
  wrapper.append(content);
  const fragment = document.createDocumentFragment();
  fragment.append(wrapper);
  return fragment;
}
