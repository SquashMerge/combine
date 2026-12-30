// Every element that a step can reach: also what is in open shadow roots and in the frames of the
// page's own site. The start of `page.js` and of `guard.js`, so that nothing a step reaches is left
// unguarded.
const inside = (frame) => { try { return frame.contentDocument; } catch { return null; } };
const under = (el) => el.shadowRoot ?? (el.localName === 'iframe' ? inside(el) : null);
function* all(root) {
  for (const el of root.querySelectorAll('*')) {
    yield el;
    const more = under(el);
    if (more !== null && more !== undefined) yield* all(more);
  }
}
