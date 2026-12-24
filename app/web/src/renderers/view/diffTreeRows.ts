/** Lays out the files of a list of diffs as the rows of a tree. */

/** A file of the list, by its place there. */
export interface TreeFile {
  index: number;
  path: string;
}

interface Placed {
  /** Names the row for as long as its file or folder is there. */
  key: string;
  name: string;
  /** From 1. */
  level: number;
  /** From 1, among the rows of the same folder. */
  position: number;
  size: number;
  /** The row of the folder it is in, or -1. */
  parent: number;
}

export interface FolderRow extends Placed {
  type: 'folder';
  /** The folder's full path, which its collapse is kept under. */
  path: string;
  collapsed: boolean;
  /** The files under it, by their place in the list. */
  files: readonly number[];
}

export interface FileRow extends Placed {
  type: 'file';
  index: number;
}

export type TreeRow = FolderRow | FileRow;

interface Folder {
  name: string;
  path: string;
  folders: Map<string, Folder>;
  children: (Folder | (TreeFile & { name: string }))[];
}

const folder = (name: string, path: string): Folder => ({ name, path, folders: new Map(), children: [] });

/**
 * The rows in sight, in the list's order: a folder is where its first file is. A folder that holds
 * only one folder is one row with it.
 */
export function treeRows(files: readonly TreeFile[], collapsed: ReadonlySet<string>): TreeRow[] {
  const root = folder('', '');
  for (const file of files) {
    const names = file.path.split('/');
    let at = root;
    for (const name of names.slice(0, -1)) {
      let next = at.folders.get(name);
      if (next === undefined) {
        next = folder(name, at === root ? name : `${at.path}/${name}`);
        at.folders.set(name, next);
        at.children.push(next);
      }
      at = next;
    }
    at.children.push({ ...file, name: names.at(-1) || file.path });
  }

  const rows: TreeRow[] = [];
  /** How many files so far have a path, since a custom record can repeat one. */
  const repeats = new Map<string, number>();
  const add = (parent: Folder, level: number, parentRow: number): number[] => {
    const under: number[] = [];
    parent.children.forEach((child, at) => {
      const placed = { level, position: at + 1, size: parent.children.length, parent: parentRow };
      if (!('children' in child)) {
        const nth = (repeats.get(child.path) ?? 0) + 1;
        repeats.set(child.path, nth);
        rows.push({ type: 'file', key: `file:${nth}:${child.path}`, index: child.index, name: child.name, ...placed });
        under.push(child.index);
        return;
      }
      let last = child;
      let name = child.name;
      for (let only = last.children[0]!; last.children.length === 1 && 'children' in only; only = last.children[0]!) {
        last = only;
        name += `/${last.name}`;
      }
      const row: FolderRow = {
        type: 'folder', key: `folder:${last.path}`, path: last.path, name, collapsed: collapsed.has(last.path), files: [],
        ...placed,
      };
      const index = rows.push(row) - 1;
      row.files = add(last, level + 1, index);
      if (row.collapsed) rows.length = index + 1;
      under.push(...row.files);
    });
    return under;
  };
  add(root, 1, -1);
  return rows;
}
