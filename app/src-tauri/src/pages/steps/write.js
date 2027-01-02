// Writes a text at the cursor, as an input method does. In an agent's copy it tells the app just before.
// Without a text it takes away what is selected.
// Says `took`, `none` when nothing there takes the text or has room for any of it, or `itself` when
// the page dealt with it and nothing changed, so whether it took the text can't be told. `moved` is
// for a cursor that has left the field that `page.js` found, and `replaced` for a document that came
// after that one.
// `walk.js` comes before it.
const field = globalThis.combineKnown?.field;
if (!field) return 'replaced';
const { el, from: to } = field;
if (focused() !== el || el.ownerDocument !== to) return 'moved';
// By the engine's own, which an element of that name in the page would hide.
const ask = (what, ...more) => Document.prototype[what].call(to, ...more);
const does = text === '' ? 'delete' : 'insertText';
if (!ask('queryCommandEnabled', does)) return 'none';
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
let asked = null, isIn = false, came = false;
const hears = (event) => {
  if (event.type !== 'input') { asked = event; return; }
  isIn = true;
  came ||= Boolean(event.data);
};
const page = to.defaultView;
for (const type of ['beforeinput', 'input']) page.addEventListener(type, hears, true);
window.webkit?.messageHandlers?.combineWrites?.postMessage('');
const isOpen = staysOpen(el, () => ask('execCommand', does, false, text));
for (const type of ['beforeinput', 'input']) page.removeEventListener(type, hears, true);
const after = now();
/** What went in may be told when it's sure where: the page may have put it in another field, and only dots in this one. */
const took = () => {
  field.isOpen = isOpen && !field.wasSecret && !asked?.defaultPrevented && focused() === el;
  return 'took';
};
if (after[0] !== before[0]) return took();
// The same text again moves the cursor alone. So may a page that refuses a text.
const isMoved = after.some((one, n) => one !== before[n]);
if (isIn && !asked?.defaultPrevented && isMoved) return took();
// It was refused by the page, put back by it, or kept from us.
return asked === null || asked.defaultPrevented || came || isMoved ? 'itself' : 'none';
