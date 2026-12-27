import { beforeEach, describe, expect, it } from 'vitest';
import { DiagramDrawing } from '../../src/panels/diagramParts';
import { renderMermaid } from '../../src/renderers/mermaid/render';
import { stubCanvas } from '../support/canvas';

beforeEach(stubCanvas);

async function draw(source: string): Promise<DiagramDrawing> {
  const outcome = await renderMermaid(source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  return new DiagramDrawing(outcome.fragment.firstElementChild!, '1');
}
const parts = async (source: string) =>
  (await draw(source)).drawn.parts.map(({ kind, id, text }) => `${kind} ${id}: ${text}`).sort();
const element = ({ root }: DiagramDrawing, selector: string) => root.querySelector(selector)!;

describe('33: the parts of a diagram', () => {
  it('are its nodes and groups, by their ID in the source and their whole label', async () => {
    expect(await parts('flowchart TD\n  A["one<br/>two words"] -->|yes| B["`**bold** and *it* here`"]\n  subgraph S[Store]\n  B\n  end\n  C --> D[ ]')).toEqual([
      'group S: Store', 'node A: one two words', 'node B: bold and it here', 'node C: C', 'node D: ',
    ]);
    // Drawn on several lines.
    const long = 'a very long label that goes on and on, far past the width at which it is wrapped';
    expect(await parts(`flowchart TD\n  A["${long}"]`)).toEqual([`node A: ${long}`]);
  });

  it('are a class by its name, an entity, a state and a period without what is in them', async () => {
    expect(await parts('classDiagram\n  namespace N {\n  class Foo {\n  <<interface>>\n  +bar() int\n  }\n  }\n  note for Foo "hi"')).toEqual(['group N: N', 'node Foo: Foo']);
    expect(await parts('erDiagram\n  USER["The user"] {\n  string name PK\n  }')).toEqual(['node USER: The user']);
    expect(await parts('stateDiagram-v2\n  [*] --> Idle\n  state Busy {\n  [*] --> A1\n  A1 --> [*]\n  }\n  Idle --> Busy\n  note right of Idle : hey'))
      .toEqual(['group Busy: Busy', 'node A1: A1', 'node Idle: Idle']);
    expect(await parts('timeline\n  section X\n  2025 : one : two')).toEqual(['group X: X', 'node 2025: 2025']);
  });

  it('go by their title where a group has no ID, as its number changes with the groups before it', async () => {
    const source = 'flowchart TD\n  subgraph "My title"\n  X\n  end';
    expect(await parts(source)).toEqual(['group My title: ', 'node X: X']);
    const more = await draw('flowchart TD\n  subgraph "Another one"\n  Y\n  end\n  subgraph "My title"\n  X\n  end');
    const spot = more.find({ type: 'part', kind: 'group', id: 'My title', text: '', cut: false, lost: false });
    expect([spot!.name, spot!.now]).toEqual(['group My title', null]);
  });

  it('are a group by its title too, which is drawn outside it where an edge runs through it', async () => {
    const drawing = await draw('flowchart TD\n  B --> C\n  B --> D\n  subgraph S["The server"]\n    D --> E\n  end\n  C --> D');
    expect(drawing.partAt(element(drawing, '.pele-cluster-title[data-id="S"] text'))).toEqual({ kind: 'group', id: 'S', nth: 0 });
    expect(drawing.drawn.parts.filter(({ kind }) => kind === 'group')).toEqual([{ kind: 'group', id: 'S', text: 'The server' }]);
  });

  it('are a group without an ID whose title an edge runs through, and a comment on it stays when the edge is added', async () => {
    const source = (edge: string) => `flowchart TD\n  A[In]${edge}\n  subgraph The server\n    B[Check] --> C[Store]\n  end`;
    const [plain, crossed] = [await draw(source('')), await draw(source(' --> B'))];
    expect([plain, crossed].map(({ root }) => root.querySelectorAll('.pele-cluster-title').length)).toEqual([0, 1]);
    const server = { kind: 'group', id: 'The server', nth: 0 };
    expect(crossed.partAt(element(crossed, '.pele-cluster rect'))).toEqual(server);
    expect(crossed.partAt(element(crossed, '.pele-cluster-title text'))).toEqual(server);
    const spot = crossed.find(plain.anchorOf({ kind: 'group', id: 'The server' })!);
    expect([spot!.name, spot!.now]).toEqual(['group The server', null]);
  });

  it('are a participant once, though it is drawn twice', async () => {
    const drawing = await draw('sequenceDiagram\n  actor U as User\n  U->>B: Hello\n  Note over B: thinks');
    expect(drawing.drawn.parts.map(({ id, text }) => [id, text])).toEqual([['U', 'User'], ['B', 'B']]);
    expect(drawing.find(drawing.anchorOf({ kind: 'node', id: 'U' })!)!.boxes()).toHaveLength(2);
    const picked = [...drawing.root.querySelectorAll('.pele-node[data-id="U"] .pele-label')].map((label) => drawing.partAt(label));
    expect(picked).toEqual([{ kind: 'node', id: 'U', nth: 0 }, { kind: 'node', id: 'U', nth: 1 }]);
  });

  it('are not two with one ID, which nothing tells apart', async () => {
    const drawing = await draw('mindmap\n  root((Plan))\n    First\n      Sub\n    First');
    expect(drawing.drawn.parts.map(({ id }) => id).sort()).toEqual(['Sub', 'root']);
    expect(drawing.partAt(element(drawing, '[data-id="First"] text'))).toBeNull();
    expect(drawing.find({ type: 'part', kind: 'node', id: 'First', text: 'First', cut: false, lost: false })).toBeNull();
  });

  it('are not edges, their labels, notes, starts, events and links', async () => {
    const flow = await draw('flowchart TD\n  A -->|yes| B\n  click A "https://example.com"');
    expect(flow.partAt(element(flow, '.pele-edge-label text'))).toBeNull();
    expect(flow.partAt(element(flow, '[data-id="A"] text'))).toBeNull();
    expect(flow.partAt(element(flow, '[data-id="B"] text'))).toEqual({ kind: 'node', id: 'B', nth: 0 });
    expect(flow.partAt(element(flow, 'svg'))).toBeNull();
    const state = await draw('stateDiagram-v2\n  [*] --> Idle\n  note right of Idle : hey');
    expect(state.partAt(element(state, '.pele-state-start').firstElementChild)).toBeNull();
    expect(state.partAt(element(state, '.pele-note text'))).toBeNull();
    const time = await draw('timeline\n  2025 : one');
    expect(time.partAt(element(time, '.pele-event text'))).toBeNull();
  });
});

it('32: a part is found by its ID, with what its label says now, and two with one label are told apart', async () => {
  const before = await draw('flowchart TD\n  A[Load] --> B[Load]');
  const [a, b] = ['A', 'B'].map((id) => before.anchorOf({ kind: 'node', id })!);
  expect(a).toEqual({ type: 'part', kind: 'node', id: 'A', text: 'Load', cut: false, lost: false });
  const after = await draw('flowchart TD\n  C[Load] --> B["Load again"]');
  expect([after.find(b!)!.name, after.find(b!)!.now]).toEqual(['node B, "Load"', 'Load again']);
  expect(after.find(a!)).toBeNull();
  expect(after.find({ ...b!, kind: 'group' })).toBeNull();
});

it('a long label is cut to what the daemon takes, and is still the same label', async () => {
  const source = `flowchart TD\n  A["${'word '.repeat(600)}"]`;
  const drawing = await draw(source);
  const anchor = drawing.anchorOf({ kind: 'node', id: 'A' })!;
  expect([anchor.cut, new TextEncoder().encode(anchor.text).length <= 2_000]).toEqual([true, true]);
  expect((await draw(source)).find(anchor)!.now).toBeNull();
});
