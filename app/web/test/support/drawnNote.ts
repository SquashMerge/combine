import { digest, type DrawnNote, neighboursOf, type NoteBlock, type NoteDiagram } from '../../src/model/passage';

/** A Mermaid block of a made-up document: its source, and what is drawn of it, by ID, with each label. */
export interface Diagram {
  source: string;
  parts: Record<string, string> | null;
}

/** A flowchart of nodes with these labels, one a line. `null` in place of the labels: one that isn't drawn. */
export const diagram = (parts: Record<string, string>, drawn = true): Diagram => ({
  source: ['flowchart TD', ...Object.entries(parts).map(([id, label]) => `${id}[${label}]`)].join('\n'),
  parts: drawn ? parts : null,
});

/** A document of paragraphs and Mermaid blocks, as the panel would read it. */
export function drawnNote(blocks: readonly (string | Diagram)[], file: string | null = null): DrawnNote {
  const source = (block: string | Diagram) => (typeof block === 'string' ? block : block.source);
  const text = blocks.map(source).join('\n');
  const read: NoteBlock[] = [];
  const diagrams: NoteDiagram[] = [];
  let [at, line] = [0, 1];
  for (const block of blocks) {
    const code = typeof block !== 'string';
    const [start, end] = [at, at + source(block).length];
    const first = line + (code ? 1 : 0);
    const last = first + source(block).split('\n').length - 1;
    read.push({ start, end, first, last, code, cell: false });
    if (code) {
      diagrams.push({
        start: first, end: last, hash: digest(block.source), ...neighboursOf(text, start, end),
        parts: block.parts && Object.entries(block.parts).map(([id, label]) => ({ kind: 'node' as const, id, text: label })),
      });
    }
    at = end + 1;
    line = last + (code ? 3 : 2);
  }
  return { type: 'passage', file, text, blocks: read, diagrams };
}
