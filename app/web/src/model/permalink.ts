/**
 * A GitHub permalink to lines of a file at a full commit ID (SPEC.md, Snippets). The host decides
 * what it shows; this tells which links to ask about and what to call them.
 */
export interface Permalink {
  owner: string;
  repo: string;
  /** In the repository, without its percent-encoding. */
  path: string;
  first: number;
  last: number;
}

const PERMALINK = new RegExp('^https://github\\.com/([A-Za-z0-9][A-Za-z0-9-]{0,38})/([A-Za-z0-9._-]{1,100})/blob/'
  + '[0-9A-Fa-f]{40}/([^\\s#?<>"`]+)(?:\\?plain=1)?#L(\\d{1,7})(?:C\\d{1,7})?(?:-L(\\d{1,7})(?:C\\d{1,7})?)?$');

export function parsePermalink(url: string): Permalink | null {
  const found = PERMALINK.exec(url);
  if (found === null) return null;
  const [, owner, repo, encoded, from, to] = found;
  let path: string;
  try {
    path = decodeURIComponent(encoded!);
  } catch {
    return null;
  }
  const [first, last] = [Number(from), Number(to ?? from)];
  const named = repo !== '.' && repo !== '..'
    && path.split('/').every((part) => part !== '' && part !== '.' && part !== '..' && part.toLowerCase() !== '.git');
  return named && first > 0 && first <= last ? { owner: owner!, repo: repo!, path, first, last } : null;
}
