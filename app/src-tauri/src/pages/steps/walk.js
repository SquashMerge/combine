// Every element that a step can reach: also what is in open shadow roots and in the frames of the
// page's own site. The start of `page.js`, `guard.js` and `write.js`, so that nothing a step reaches is
// left unguarded, and a text goes where the step looked.
const inside = (frame) => { try { return frame.contentDocument; } catch { return null; } };
const under = (el) => el.shadowRoot ?? (el.localName === 'iframe' ? inside(el) : null);
function* all(root) {
  for (const el of root.querySelectorAll('*')) {
    yield el;
    const more = under(el);
    if (more !== null && more !== undefined) yield* all(more);
  }
}
/** What has the cursor, however deep. The frame, where that is of another site. */
function focused() {
  let el = document.activeElement;
  for (;;) {
    const more = el === null || el === undefined ? null : under(el);
    if (!more?.activeElement) return el;
    el = more.activeElement;
  }
}
const isSecret = (el) => el.localName === 'input' && el.type === 'password';
/** Does `writes`, and says whether `el` is still there and was for no password before it, meanwhile or after it. */
function staysOpen(el, writes) {
  let was = isSecret(el);
  const watch = new MutationObserver(() => { was = true; });
  watch.observe(el, { attributes: true, attributeFilter: ['type'] });
  try {
    writes();
    return !was && watch.takeRecords().length === 0 && !isSecret(el) && el.isConnected;
  } finally {
    watch.disconnect();
  }
}
