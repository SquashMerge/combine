import hljs from 'highlight.js/lib/core';
import type { LanguageFn, Mode } from 'highlight.js';
import bash from 'highlight.js/lib/languages/bash';
import c from 'highlight.js/lib/languages/c';
import cpp from 'highlight.js/lib/languages/cpp';
import css from 'highlight.js/lib/languages/css';
import diff from 'highlight.js/lib/languages/diff';
import dockerfile from 'highlight.js/lib/languages/dockerfile';
import go from 'highlight.js/lib/languages/go';
import ini from 'highlight.js/lib/languages/ini';
import java from 'highlight.js/lib/languages/java';
import javascript from 'highlight.js/lib/languages/javascript';
import json from 'highlight.js/lib/languages/json';
import markdown from 'highlight.js/lib/languages/markdown';
import python from 'highlight.js/lib/languages/python';
import rust from 'highlight.js/lib/languages/rust';
import sql from 'highlight.js/lib/languages/sql';
import swift from 'highlight.js/lib/languages/swift';
import typescript from 'highlight.js/lib/languages/typescript';
import xml from 'highlight.js/lib/languages/xml';
import yaml from 'highlight.js/lib/languages/yaml';

/**
 * The `ini` grammar with a key kept on its line. Its own key pattern runs on across line ends, after a
 * dot and inside quotes, so its cost grows with the square of the block however short the lines are.
 * TOML allows neither.
 */
const KEY_PART = String.raw`(?:[A-Za-z0-9_-]+|"(?:\\.|[^"\\\n])*"|'[^'\n]*')`;
const toml: LanguageFn = (api) => {
  const grammar = ini(api);
  const key = grammar.contains.find((mode): mode is Mode => mode.className === 'attr');
  if (key === undefined) throw new Error('the ini grammar has no key');
  key.begin = new RegExp(String.raw`${KEY_PART}(?:[ \t]*\.[ \t]*${KEY_PART})*(?=[ \t]*=[ \t]*[^#\s])`);
  return grammar;
};

// Each grammar brings its own aliases: ts, js, py, rs, sh, yml, golang, html, md, docker and so on.
hljs.registerLanguage('bash', bash);
hljs.registerLanguage('c', c);
hljs.registerLanguage('cpp', cpp);
hljs.registerLanguage('css', css);
hljs.registerLanguage('diff', diff);
hljs.registerLanguage('dockerfile', dockerfile);
hljs.registerLanguage('go', go);
hljs.registerLanguage('toml', toml);
hljs.registerLanguage('java', java);
hljs.registerLanguage('javascript', javascript);
hljs.registerLanguage('json', json);
hljs.registerLanguage('markdown', markdown);
hljs.registerLanguage('python', python);
hljs.registerLanguage('rust', rust);
hljs.registerLanguage('sql', sql);
hljs.registerLanguage('swift', swift);
hljs.registerLanguage('typescript', typescript);
hljs.registerLanguage('xml', xml);
hljs.registerLanguage('yaml', yaml);
hljs.registerAliases(['shell', 'console'], { languageName: 'bash' });

/** The longest line a highlighted block may have, in UTF-16 units. */
export const MAX_LINE = 2_000;
/**
 * The most a document's highlighted words may cost. Some grammars look for a declaration from every
 * letter of a word to the end of the blank space after it, so a word costs its length times that
 * stretch's. The longest document fits while its words average under 50 characters.
 */
export const WORD_BUDGET = 10_000_000;
const WORD = /([\w$.\-\u0080-\uffff]+)\s*/g;

/** What is left of one document's `WORD_BUDGET`. */
export interface HighlightBudget {
  left: number;
}

export function highlightBudget(): HighlightBudget {
  return { left: WORD_BUDGET };
}

/** Whether highlighting `code` takes a bounded time, which is then taken off `budget`. */
function affordable(code: string, budget: HighlightBudget): boolean {
  for (let start = 0; start < code.length;) {
    const end = code.indexOf('\n', start);
    const stop = end === -1 ? code.length : end;
    if (stop - start > MAX_LINE) return false;
    start = stop + 1;
  }
  let cost = 0;
  for (const [stretch, word] of code.matchAll(WORD)) cost += word!.length * stretch.length;
  if (cost > budget.left) return false;
  budget.left -= cost;
  return true;
}

/** Highlighted HTML, or '' so markdown-it escapes the block itself. */
export function highlightCode(code: string, lang: string, budget = highlightBudget()): string {
  try {
    if (lang !== '' && hljs.getLanguage(lang) && affordable(code, budget)) {
      return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
    }
  } catch {
    // An unhighlightable block falls back to escaped text.
  }
  return '';
}
