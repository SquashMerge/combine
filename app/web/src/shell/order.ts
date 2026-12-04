import type { SpaceView } from '../model/hosts';

function before(a: string, b: string): number {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

export function sortSpaces(spaces: readonly SpaceView[]): SpaceView[] {
  return [...spaces].sort((a, b) => {
    const nameA = a.name;
    const nameB = b.name;
    return (
      before(nameA.toLowerCase(), nameB.toLowerCase()) ||
      before(nameA, nameB) ||
      before(a.key.path, b.key.path)
    );
  });
}
