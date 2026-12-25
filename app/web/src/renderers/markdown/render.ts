import MarkdownIt from 'markdown-it';
import type { Renderer } from '../../model/render';
import { failureFrom, refuseOversizedSource, wrapFragment } from '../outcome';
import { sanitize } from '../sanitize/sanitize';
import { highlightBudget, highlightCode } from './highlight';
import { blockLines } from './lines';
import { labelTasks, taskLists } from './tasks';
import './markdown.css';

// One document's: `md.render` doesn't yield, so no other document spends it.
let budget = highlightBudget();

const md = new MarkdownIt('default', {
  html: false,
  xhtmlOut: false,
  breaks: false,
  linkify: true,
  typographer: false,
  langPrefix: 'language-',
  highlight: (code, lang) => highlightCode(code, lang, budget),
});
md.use(taskLists);

// Only a URL written with its scheme is a link: `SPEC.md` is a file, though `.md` is a domain too.
md.linkify.set({ fuzzyLink: false, fuzzyEmail: false, fuzzyIP: false });
for (const scheme of ['ftp:', 'mailto:', '//']) md.linkify.add(scheme, null);

// A URL that is its own text reads as written: decoded, a lookalike domain or a direction override
// would hide where it goes.
md.normalizeLinkText = (url) => url;

export const renderMarkdown: Renderer = async (source, maxBytes) => {
  try {
    const refused = refuseOversizedSource(source, maxBytes);
    if (refused) return refused;
    budget = highlightBudget();
    const env = {};
    const tokens = md.parse(source, env);
    const html = md.renderer.render(tokens, md.options, env);
    return {
      ok: true,
      fragment: wrapFragment('combine-markdown', labelTasks(sanitize(html, 'html'))),
      lines: blockLines(tokens),
    };
  } catch (e) {
    return failureFrom(e);
  }
};
