import { describe, expect, it } from 'vitest';
import type { RenderOutcome } from '../../src/model/render';
import { renderMarkdown } from '../../src/renderers/markdown/render';
import { OPEN_URL_ATTRIBUTE } from '../../src/renderers/links';
import { MARKDOWN_FIXTURES } from '../fixtures/renderers';

function fixture(id: string): string {
  const found = MARKDOWN_FIXTURES.find((entry) => entry.id === id);
  if (!found) throw new Error(`no fixture ${id}`);
  return found.source;
}

async function rendered(source: string): Promise<DocumentFragment> {
  const outcome = await renderMarkdown(source);
  if (!outcome.ok) throw new Error(`render failed: ${outcome.error.message}`);
  return outcome.fragment;
}

function errorOf(outcome: RenderOutcome) {
  if (outcome.ok) throw new Error('expected a failure');
  return outcome.error;
}

function markers(fragment: DocumentFragment): string[] {
  return [...fragment.querySelectorAll(`[${OPEN_URL_ATTRIBUTE}]`)].map(
    (el) => el.getAttribute(OPEN_URL_ATTRIBUTE) ?? '',
  );
}

/** Each block element drawn from `source`, with its source lines. */
async function blocks(source: string): Promise<string[]> {
  const outcome = await renderMarkdown(source);
  if (!outcome.ok) throw new Error(outcome.error.message);
  const root = outcome.fragment.firstElementChild as Element;
  const elements = [...root.querySelectorAll('blockquote,div,h1,h2,h3,h4,h5,h6,hr,li,ol,p,pre,table,tbody,td,th,thead,tr,ul')];
  expect(outcome.lines).toHaveLength(elements.length);
  return elements.map((element, at) => `${element.localName} ${outcome.lines![at]!.join('-')} ${element.textContent!.trim().split('\n')[0]}`.trim());
}

describe('10: the source lines of each block', () => {
  it.each<[string, string, string[]]>([
    ['headings, paragraphs and a rule', '# One\n\ntwo\nthree\n\nFour\n====\n\n---\n\nend', [
      'h1 1-1 One', 'p 3-4 two', 'h1 6-7 Four', 'hr 9-9', 'p 11-11 end',
    ]],
    ['a tight list with nested items', '- a\n  more\n  - b\n    1. c\n- d\n\nend', [
      'ul 1-6 a', 'li 1-2 a', 'ul 3-4 b', 'li 3-3 b', 'ol 4-4 c', 'li 4-4 c', 'li 5-5 d', 'p 7-7 end',
    ]],
    ['a loose list', '1. a\n\n   b\n2. c', ['ol 1-4 a', 'li 1-3 a', 'p 1-1 a', 'p 3-3 b', 'li 4-4 c', 'p 4-4 c']],
    ['tasks', '- [ ] a\n- [x] b', ['ul 1-2 ☐︎ a', 'li 1-1 ☐︎ a', 'li 2-2 ☑︎ b']],
    ['a table', 'x\n\n| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |', [
      'p 1-1 x', 'table 3-6 a', 'thead 3-3 a', 'tr 3-3 a', 'th 3-3 a', 'th 3-3 b',
      'tbody 5-6 1', 'tr 5-5 1', 'td 5-5 1', 'td 5-5 2', 'tr 6-6 3', 'td 6-6 3', 'td 6-6 4',
    ]],
    ['a fence, one never closed and an empty one', '```ts\nlet a;\n\nlet b;\n```\n\n~~~\n~~~\n\n```\nlast', [
      'pre 2-4 let a;', 'pre 8-8', 'pre 11-11 last',
    ]],
    ['a fence never closed, with and without a last line break', '- ```\n  a1\n  a2\n\n```\nb1\nb2\nb3', [
      'ul 1-4 a1', 'li 1-4 a1', 'pre 2-4 a1', 'pre 6-8 b1',
    ]],
    ['indented code', 'a\n\n    one\n\n    two\n\nb', ['p 1-1 a', 'pre 3-5 one', 'p 7-7 b']],
    ['quotes, with a list and code in them', '> a\n> b\n>\n> - c\n>\n>   ```\n>   d\n>   ```\n\n> > e', [
      'blockquote 1-8 a', 'p 1-2 a', 'ul 4-8 c', 'li 4-8 c', 'p 4-4 c', 'pre 7-7 d',
      'blockquote 10-10 e', 'blockquote 10-10 e', 'p 10-10 e',
    ]],
  ])('%s', async (_name, source, expected) => expect(await blocks(source)).toEqual(expected));

  it('an item that starts with a list or with code has its own lines', async () => {
    expect(await blocks('- - a\n  - b\n- ```\n  c\n  ```')).toEqual([
      'ul 1-5 a', 'li 1-2 a', 'ul 1-2 a', 'li 1-1 a', 'li 2-2 b', 'li 3-5 c', 'pre 4-4 c',
    ]);
  });
});

describe('renderMarkdown', () => {
  it('wraps the output in div.combine-markdown', async () => {
    const fragment = await rendered('# x');
    expect(fragment.childElementCount).toBe(1);
    const root = fragment.firstElementChild as Element;
    expect(root.localName).toBe('div');
    expect(root.classList.contains('combine-markdown')).toBe(true);
    expect(root.querySelector('h1')?.textContent).toBe('x');
  });

  it('MD1: raw script stays text, as a block and inline', async () => {
    const fragment = await rendered(fixture('MD1'));
    expect(fragment.querySelector('script')).toBeNull();
    expect(fragment.textContent).toContain('<script>alert(1)</script>');
  });

  it('MD2: raw img and div handlers come out as text', async () => {
    const fragment = await rendered(fixture('MD2'));
    expect(fragment.querySelector('img')).toBeNull();
    expect(fragment.querySelector('[onclick]')).toBeNull();
    expect(fragment.textContent).toContain('<img src=x onerror=alert(1)>');
    expect(fragment.textContent).toContain('<div onclick="x">');
  });

  it('MD3: only openable links get a marker, and no href survives', async () => {
    const fragment = await rendered(fixture('MD3'));
    expect(markers(fragment)).toEqual([
      'https://example.com/k',
      'http://example.com/l',
      'https://example.com/auto',
      'https://example.com/m',
    ]);
    expect(fragment.querySelector('[href]')).toBeNull();
  });

  it('MD4: only allowed data images remain', async () => {
    const fragment = await rendered(fixture('MD4'));
    const sources = [...fragment.querySelectorAll('img')].map((img) => img.getAttribute('src'));
    expect(sources).toEqual([
      'data:image/png;base64,iVBORw0KGgo=',
      'data:image/jpeg;base64,/9j/',
      'data:image/gif;base64,R0lGODlh',
      'data:image/webp;base64,UklGRg==',
    ]);
  });

  it('MD6: a hostile fence info string makes no img and no handler', async () => {
    const fragment = await rendered(fixture('MD6'));
    expect(fragment.querySelector('img')).toBeNull();
    expect(fragment.querySelector('[onerror]')).toBeNull();
  });

  it('MD9: an entity-encoded javascript: link has no marker and no href', async () => {
    const fragment = await rendered(fixture('MD9'));
    expect(markers(fragment)).toEqual([]);
    expect(fragment.querySelector('[href]')).toBeNull();
  });

  describe('highlighting', () => {
    const samples: Array<[string, string]> = [
      ['bash', 'echo "$HOME"'],
      ['json', '{"a": 1}'],
      ['rust', 'fn main() {}'],
      ['typescript', 'const x: number = 1;'],
      ['javascript', 'const x = 1;'],
      ['python', 'def f(): pass'],
      ['toml', '[t]\nk = "v"'],
      ['yaml', 'key: value'],
      ['diff', '-a\n+b'],
      ['go', 'func main() {}'],
      ['java', 'class A {}'],
      ['c', 'int main(void) { return 0; }'],
      ['cpp', 'class A {};'],
      ['swift', 'let x = 1'],
      ['sql', 'SELECT 1;'],
      ['xml', '<a b="c">x</a>'],
      ['html', '<b>x</b>'],
      ['css', 'a { color: red; }'],
      ['markdown', '# x'],
      ['dockerfile', 'FROM scratch'],
      ...['ts', 'tsx', 'js', 'jsx', 'golang', 'h', 'c++', 'hpp'].map((alias): [string, string] => [alias, 'return 1;']),
      ['py', 'def f(): pass'],
      ['rs', 'fn main() {}'],
      ['yml', 'key: value'],
      ['jsonc', '{"a": 1}'],
      ['md', '# x'],
      ['docker', 'FROM scratch'],
      ['svg', '<g></g>'],
      ...['sh', 'zsh', 'shell', 'console'].map((alias): [string, string] => [alias, 'echo "$HOME"']),
    ];

    it.each(samples)('highlights %s', async (lang, code) => {
      const fragment = await rendered(`\`\`\`${lang}\n${code}\n\`\`\``);
      const spans = [...fragment.querySelectorAll('pre code span')];
      expect(spans.some((span) => span.className.startsWith('hljs-'))).toBe(true);
    });

    const plain: Array<[string, string, string]> = [
      ['ini', '[t]\nk = "v"', '```ini\n[t]\nk = "v"\n```'],
      ['cobol', 'DISPLAY "x".', '```cobol\nDISPLAY "x".\n```'],
      ['no language', 'plain', '```\nplain\n```'],
    ];

    it.each(plain)('leaves %s as escaped text', async (_name, code, markdown) => {
      const fragment = await rendered(markdown);
      const block = fragment.querySelector('pre code') as Element;
      expect(block.querySelector('span')).toBeNull();
      expect(block.textContent).toBe(`${code}\n`);
    });

    describe('of a block that would take too long', () => {
      const fence = (code: string, lang = 'rust') => `\`\`\`${lang}\n${code}\n\`\`\`\n`;
      const coloured = async (markdown: string) =>
        [...(await rendered(markdown)).querySelectorAll('pre code')].map((block) => block.querySelector('span') !== null);
      const commentOf = (length: number) => `// ${'ab '.repeat(length)}`.slice(0, length);

      it('leaves a block with a line over 2,000 characters plain, with its text whole', async () => {
        expect(await coloured(fence(`let x = 1;\n${commentOf(2_000)}`))).toEqual([true]);
        const code = `let x = 1;\n${commentOf(2_001)}`;
        const fragment = await rendered(fence(code) + fence('let y = 2;'));
        const [long, next] = fragment.querySelectorAll('pre code');
        expect(long!.querySelector('span')).toBeNull();
        expect(long!.textContent).toBe(`${code}\n`);
        expect(next!.querySelector('span')).not.toBeNull();
      });

      it('leaves a block of many long words plain, counting the blank lines after each', async () => {
        const words = (count: number) => `let x = 1;\n${`${'a'.repeat(1_000)}\n`.repeat(count)}`;
        expect(await coloured(fence(words(9)))).toEqual([true]);
        expect(await coloured(fence(words(10)))).toEqual([false]);
        expect(await coloured(fence(`let x = 1;\n${'a'.repeat(1_000)}${'\n'.repeat(10_000)}`))).toEqual([false]);
      });

      it('shares one word budget among the blocks of a document, and starts each document afresh', async () => {
        const half = fence(`let x = 1;\n${`${'a'.repeat(1_000)}\n`.repeat(6)}`);
        const document = half + half + fence('let y = 2;');
        expect(await coloured(document)).toEqual([true, false, true]);
        expect(await coloured(document)).toEqual([true, false, true]);
      });

      it('keeps the colours of a long block of ordinary code', async () => {
        const line = '    let total_of_the_items = items.iter().map(|item| item.quantity).sum::<u64>(); // running total\n';
        expect(await coloured(fence(line.repeat(2_000)))).toEqual([true]);
      });

      it('matches a toml key on one line only', async () => {
        const keys = async (code: string) =>
          [...(await rendered(fence(code, 'toml'))).querySelectorAll('.hljs-attr')].map((key) => key.textContent);
        expect(await keys('a.\nb = 1')).toEqual(['b']);
        expect(await keys('"a\nb" = 1')).toEqual([]);
        expect(await keys('a.b-c = 1\n"x \\" y" . \'z\' = "v"\n  k=1')).toEqual(['a.b-c', '"x \\" y" . \'z\'', 'k']);
      });
    });

    it('keeps the alignment style of a table cell', async () => {
      const fragment = await rendered('| a |\n| ---: |\n| 1 |');
      expect(fragment.querySelector('th')?.getAttribute('style')).toBe('text-align:right');
    });
  });

  describe('size', () => {
    it('does not refuse exactly 204,800 bytes', async () => {
      const outcome = await renderMarkdown('a'.repeat(204_800));
      expect(outcome.ok).toBe(true);
    });

    it('refuses 204,801 ASCII bytes', async () => {
      const error = errorOf(await renderMarkdown('a'.repeat(204_801)));
      expect(error).toEqual({ message: 'The source is larger than 204,800 bytes.' });
    });

    it('takes another limit from its caller, and names it', async () => {
      expect((await renderMarkdown('a'.repeat(204_801), 204_801)).ok).toBe(true);
      const error = errorOf(await renderMarkdown('a'.repeat(2_097_153), 2_097_152));
      expect(error).toEqual({ message: 'The source is larger than 2,097,152 bytes.' });
    });

    it('counts bytes, not UTF-16 units', async () => {
      const error = errorOf(await renderMarkdown(String.fromCharCode(0x20ac).repeat(68_267)));
      expect(error.message).toBe('The source is larger than 204,800 bytes.');
    });
  });
});

describe('bare links', () => {
  it('links an http or https URL written out, without its closing punctuation', async () => {
    const fragment = await rendered('see https://example.com/bare, (http://example.org/a_(b)) and **https://example.net**.');
    expect(markers(fragment)).toEqual(['https://example.com/bare', 'http://example.org/a_(b)', 'https://example.net/']);
    expect(fragment.querySelector('[href]')).toBeNull();
    expect(fragment.textContent).toContain('see https://example.com/bare, (http://example.org/a_(b)) and https://example.net.');
  });

  it.each([
    'SPEC.md',
    'docs/guide.md',
    'www.example.org',
    'example.com',
    'someone@example.com',
    'mailto:someone@example.com',
    'ftp://example.com/x',
    '//example.com/x',
    '127.0.0.1:8080',
    'file:///etc/hosts',
    'javascript:alert(1)',
  ])('leaves %s as text', async (text) => {
    const fragment = await rendered(`see ${text} now`);
    expect(fragment.querySelector('a')).toBeNull();
    expect(fragment.textContent).toContain(text);
  });

  it.each([
    ['a lookalike domain', 'https://xn--80ak6aa92e.com/'],
    ['a direction override', 'https://example.com/%E2%80%AEgpj.exe'],
    ['an escaped space', 'https://example.com/a%20b'],
  ])('shows %s as written, bare or in angle brackets', async (_name, url) => {
    const fragment = await rendered(`${url} <${url}>`);
    expect([...fragment.querySelectorAll('a')].map((a) => a.textContent)).toEqual([url, url]);
    expect(markers(fragment)).toEqual([url, url]);
  });

  it('leaves the text and target of a written link alone', async () => {
    const fragment = await rendered('[a *b* %20](https://xn--80ak6aa92e.com/%20c) [https://example.com/%20](https://example.org/)');
    expect([...fragment.querySelectorAll('a')].map((a) => a.textContent)).toEqual(['a b %20', 'https://example.com/%20']);
    expect(markers(fragment)).toEqual(['https://xn--80ak6aa92e.com/%20c', 'https://example.org/']);
  });

  it('leaves a URL in code alone, and one in a link to that link', async () => {
    const fragment = await rendered('`https://example.com/a`\n\n```\nhttps://example.com/b\n```\n\n[https://example.com/c](https://example.com/d)');
    expect(markers(fragment)).toEqual(['https://example.com/d']);
  });
});

describe('task lists', () => {
  const boxes = (fragment: DocumentFragment) =>
    [...fragment.querySelectorAll('.combine-task')].map((box) => box.getAttribute('aria-label'));

  it('draws a read-only box in place of each marker, and no input', async () => {
    const fragment = await rendered('- [ ] one\n- [x] **two**\n  - [X] nested\n- three');
    expect(boxes(fragment)).toEqual(['Not done', 'Done', 'Done']);
    expect(fragment.querySelector('input, button, [tabindex]')).toBeNull();
    expect([...fragment.querySelectorAll('li')].map((item) => item.className)).toEqual([
      'combine-task-item', 'combine-task-item', 'combine-task-item', '',
    ]);
    expect(fragment.textContent).not.toContain('[');
    expect(fragment.querySelector('strong')?.textContent).toBe('two');
    for (const box of fragment.querySelectorAll('.combine-task')) expect(box.getAttribute('role')).toBe('img');
  });

  it('reads a marker in a loose or numbered list, and before code or a link', async () => {
    const fragment = await rendered('- [ ] a\n\n- [x] b\n\n1. [ ] c\n2. [x] `d`\n3. [ ] https://example.com/e');
    expect(boxes(fragment)).toEqual(['Not done', 'Done', 'Not done', 'Done', 'Not done']);
    expect(markers(fragment)).toEqual(['https://example.com/e']);
  });

  it.each([
    ['outside a list', '[ ] a'],
    ['with nothing after it', '- [ ]'],
    ['with no space after it', '- [x]a'],
    ['escaped', '- \\[ ] a'],
    ['in code', '- `[ ] a`'],
    ['in the second paragraph of an item', '- a\n\n  [ ] b'],
    ['that is a link', '- [x](https://example.com/) a'],
    ['that is a heading', '- # [ ] a'],
  ])('leaves a marker %s as written', async (_name, source) => {
    expect(boxes(await rendered(source))).toEqual([]);
  });

  it('keeps a raw input as text', async () => {
    const fragment = await rendered('- <input type="checkbox" checked> a');
    expect(fragment.querySelector('input')).toBeNull();
    expect(fragment.textContent).toContain('<input type="checkbox" checked>');
  });
});
