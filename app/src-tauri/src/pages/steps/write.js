// Writes a text at the cursor, as an input method does. In an agent's copy it tells the app just before.
// Says `took`, `none` when nothing there takes the text or has room for any of it, or `itself` when
// the page dealt with it and nothing changed, so whether it took the text can't be told. `replaced`
// is for a document that came after the one where the field was looked for.
// `walk.js` comes before it.
if (!globalThis.combineKnown?.looked) return 'replaced';
const el = focused();
const to = el?.ownerDocument;
// By the engine's own, which an element of that name in the page would hide.
const ask = (what, ...more) => Document.prototype[what].call(to, ...more);
if (!to || !ask('queryCommandEnabled', 'insertText')) return 'none';
const now = () => {
  const plain = typeof el.value === 'string';
  const held = plain ? el.value : el.innerHTML;
  // Once the page took the field or its frame away, its cursor says nothing of the text.
  if (!el.isConnected || to.defaultView === null) return [held];
  // Some kinds of field have no such thing, and say null.
  if (plain) return [held, el.selectionStart, el.selectionEnd];
  const { anchorOffset, focusOffset, isCollapsed } = ask('getSelection');
  return [held, anchorOffset, focusOffset, isCollapsed];
};
const before = now();
let asked = null, came = false;
const hears = (event) => { if (event.type === 'input') came ||= Boolean(event.data); else asked = event; };
const page = to.defaultView;
for (const type of ['beforeinput', 'input']) page.addEventListener(type, hears, true);
window.webkit?.messageHandlers?.combineWrites?.postMessage('');
ask('execCommand', 'insertText', false, text);
for (const type of ['beforeinput', 'input']) page.removeEventListener(type, hears, true);
const after = now();
if (after.some((one, n) => one !== before[n])) return 'took';
// It was refused by the page, put back by it, or kept from us.
return asked === null || asked.defaultPrevented || came ? 'itself' : 'none';
