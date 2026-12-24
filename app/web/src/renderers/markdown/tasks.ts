import type MarkdownIt from 'markdown-it';

const TASK = 'combine-task';
const DONE = 'combine-task--done';

/** `[ ]` or `[x]` and a space, at the start of an item's text. */
const MARKER = /^\[[ xX]\][ \t]+/;

/**
 * Draws a list item that starts with `[ ]` or `[x]` as a task: a glyph, never a control, so the
 * sanitizer needs no `input`. It reads the tokens before escapes are joined into the text, so an
 * escaped `\[ ]` and a marker in code or in a link stay as written. `labelTasks` finishes the job
 * once the markup is sanitized.
 */
export function taskLists(md: InstanceType<typeof MarkdownIt>): void {
  md.core.ruler.after('inline', 'combine_tasks', (state) => {
    state.tokens.forEach((token, i) => {
      const item = state.tokens[i - 2];
      const text = token.children?.[0];
      if (token.type !== 'inline' || state.tokens[i - 1]?.type !== 'paragraph_open') return;
      if (item?.type !== 'list_item_open' || text?.type !== 'text') return;
      if (!MARKER.test(text.content)) return;
      const done = text.content[1] !== ' ';
      const box = new state.Token('html_inline', '', 0);
      // U+FE0E keeps the ticked box a text glyph, not an emoji.
      box.content = `<span class="${TASK}${done ? ` ${DONE}` : ''}">${done ? '\u2611' : '\u2610'}\uFE0E</span> `;
      text.content = text.content.replace(MARKER, '');
      token.children?.unshift(box);
      item.attrJoin('class', 'combine-task-item');
    });
  });
}

/** Names each task's box for a screen reader. The sanitizer keeps no `role` or `aria-*`. */
export function labelTasks(fragment: DocumentFragment): DocumentFragment {
  for (const box of fragment.querySelectorAll(`.${TASK}`)) {
    box.setAttribute('role', 'img');
    box.setAttribute('aria-label', box.classList.contains(DONE) ? 'Done' : 'Not done');
  }
  return fragment;
}
