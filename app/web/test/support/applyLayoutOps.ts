import type { LayoutNode, LayoutOp } from '../../src/model/layout';

type Tile = Extract<LayoutNode, { type: 'tile' }>;

function tilesOf(node: LayoutNode): Tile[] {
  return node.type === 'tile' ? [node] : [...tilesOf(node.a), ...tilesOf(node.b)];
}

function found(tile: Tile | undefined, what: string): Tile {
  if (tile === undefined) throw new Error(`no tile ${what}`);
  return tile;
}

function removePanel(tile: Tile, panel: string): void {
  const at = tile.panels.indexOf(panel);
  tile.panels.splice(at, 1);
  if (tile.active === panel) tile.active = tile.panels[at] ?? tile.panels[at - 1] ?? null;
}

function replaceTile(node: LayoutNode, id: string, make: (tile: Tile) => LayoutNode): LayoutNode {
  if (node.type === 'tile') return node.id === id ? make(node) : node;
  return { ...node, a: replaceTile(node.a, id, make), b: replaceTile(node.b, id, make) };
}

function closeTile(node: LayoutNode, id: string): LayoutNode {
  if (node.type === 'tile') return node;
  if (node.a.type === 'tile' && node.a.id === id) return node.b;
  if (node.b.type === 'tile' && node.b.id === id) return node.a;
  return { ...node, a: closeTile(node.a, id), b: closeTile(node.b, id) };
}

/**
 * The layout after a move's ops, as `apply_op` in crates/combined/src/core/layout.rs applies them.
 * Throws where the daemon would refuse, and on an op no move sends.
 */
export function applyLayoutOps(before: LayoutNode, ops: readonly LayoutOp[]): LayoutNode {
  let root = structuredClone(before);
  for (const op of ops) {
    const tile = (id: string): Tile => found(tilesOf(root).find((t) => t.id === id), id);
    switch (op.op) {
      case 'move_panel': {
        const source = found(tilesOf(root).find((t) => t.panels.includes(op.panel)), `holding ${op.panel}`);
        const target = tile(op.toTile);
        removePanel(source, op.panel);
        target.panels.splice(Math.min(op.index, target.panels.length), 0, op.panel);
        target.active = op.panel;
        break;
      }
      case 'split_tile': {
        const kept = tile(op.tile);
        if (tilesOf(root).some((t) => t.id === op.newTile)) throw new Error(`tile ID in use ${op.newTile}`);
        const created: Tile = { type: 'tile', id: op.newTile, panels: [], active: null };
        if (op.panel !== null) {
          if (!kept.panels.includes(op.panel)) throw new Error(`${op.panel} is not in ${op.tile}`);
          removePanel(kept, op.panel);
          created.panels.push(op.panel);
          created.active = op.panel;
        }
        const [a, b] = op.newFirst === true ? [created, kept] : [kept, created];
        root = replaceTile(root, op.tile, () => ({ type: 'split', dir: op.dir, ratio: op.ratio, a, b }));
        break;
      }
      case 'close_tile':
        tile(op.tile);
        if (root.type === 'tile') throw new Error('cannot close the root tile');
        root = closeTile(root, op.tile);
        break;
      case 'set_active': {
        const target = tile(op.tile);
        if (!target.panels.includes(op.panel)) throw new Error(`${op.panel} is not in ${op.tile}`);
        target.active = op.panel;
        break;
      }
      default:
        throw new Error(`unexpected op ${op.op}`);
    }
  }
  return root;
}
