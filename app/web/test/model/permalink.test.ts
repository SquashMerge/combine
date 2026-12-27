import { describe, expect, it } from 'vitest';
import { parsePermalink } from '../../src/model/permalink';

const at = `https://github.com/o/r/blob/${'9c'.repeat(20)}`;

describe('parsePermalink', () => {
  it.each([
    ['a.rs#L3', 'a.rs', 3, 3],
    ['a/b.rs#L3-L9', 'a/b.rs', 3, 9],
    ['a.rs#L3C2-L9C14', 'a.rs', 3, 9],
    ['a.md?plain=1#L3', 'a.md', 3, 3],
    ['a%20b/%C3%A9(1).rs#L1', 'a b/é(1).rs', 1, 1],
  ])('reads %s', (tail, path, first, last) => {
    expect(parsePermalink(`${at}/${tail}`)).toEqual({ owner: 'o', repo: 'r', path, first, last });
  });

  it.each([
    `${at}/a.rs`, `${at}/a.rs#L0`, `${at}/a.rs#L9-L3`, `${at}/a.rs#L3x`, `${at}/a.rs#readme`, `${at}/a/%2E%2E/b#L1`,
    `${at}/.git/config#L1`, `${at}/a%zz#L1`, `${at}/a.rs?raw=1#L1`, 'https://github.com/o/r/blob/main/a.rs#L1',
    'https://github.com/o/r/blob/9c9c9c9/a.rs#L1', `http://github.com/o/r/blob/${'9c'.repeat(20)}/a#L1`,
    `https://example.com/o/r/blob/${'9c'.repeat(20)}/a#L1`,
  ])('leaves %s a link', (url) => {
    expect(parsePermalink(url)).toBeNull();
  });
});
