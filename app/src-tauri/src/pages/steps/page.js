// Finds things in a page for an agent. Runs as the body of a function in a world of its own, which
// the page's scripts can't see into: `call` says what to do. Answers JSON.
const { what, numbers, ...args } = JSON.parse(call);
const TEXT_MAX = 32000;
// As many as a call has numbers for.
const CONTROLS_MAX = 200;
const CONTROLS = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable=""],[contenteditable=true],[onclick],'
  + '[tabindex]:not([tabindex^="-"]),' + ['button', 'link', 'checkbox', 'radio', 'tab', 'menuitem', 'option', 'switch', 'textbox', 'slider', 'combobox']
    .map((role) => `[role=${role}]`).join();
// What opens a menu or a panel of the system, over whatever the user looks at.
const PICKERS = 'select:not([multiple]):not([size]),input[list],' + ['color', 'date', 'time', 'datetime-local', 'month', 'week', 'file']
  .map((type) => `input[type=${type}]`).join();
const OFF = 'button:disabled,input:disabled,select:disabled,textarea:disabled,[aria-disabled=true]';
const PICKER = 'this opens a menu or a picker of the system, which agents don\'t use: give its value with a choose step';
const OTHER = 'this is a part of another site in the page, which can\'t be used';
const known = globalThis.combineKnown ??= { numbers: new WeakMap(), elements: new Map() };
// The first of the numbers that this call may give: no other call has them, in any document.
let next = numbers;

// A cut may go through an emoji, and half of one is no text that can be told.
const first = (text, max) => text.slice(0, max).toWellFormed();
const cut = (text, max) => { const s = String(text ?? '').replace(/\s+/g, ' ').trim(); return s.length > max ? first(s, max) + '…' : s.toWellFormed(); };
const inside = (frame) => { try { return frame.contentDocument; } catch { return null; } };
const under = (el) => el.shadowRoot ?? (el.localName === 'iframe' ? inside(el) : null);
function* all(root) {
  for (const el of root.querySelectorAll('*')) {
    yield el;
    const more = under(el);
    if (more !== null && more !== undefined) yield* all(more);
  }
}
/** Where an element is in the main frame's terms. */
function box(el) {
  const { left, top, width, height } = el.getBoundingClientRect();
  const at = { left, top, width, height };
  for (let frame = el.ownerDocument.defaultView?.frameElement; frame; frame = frame.ownerDocument.defaultView?.frameElement) {
    const outer = frame.getBoundingClientRect();
    at.left += outer.left + frame.clientLeft;
    at.top += outer.top + frame.clientTop;
  }
  return at;
}
const visible = (el) => {
  const { width, height } = el.getBoundingClientRect();
  return width > 0 && height > 0 && el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
};
const isSecret = (el) => el.localName === 'input' && el.type === 'password';
/** Whether nobody sees an element of a label. One that has no box of its own may have words in sight. */
const isHidden = (el) => !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })
  && el.ownerDocument.defaultView?.getComputedStyle(el).display !== 'contents';
/** The text of a label that is in sight, and not that of the control in it: a list's is all it offers. */
function without(node, el) {
  if (node === el || node.nodeType === Node.COMMENT_NODE) return '';
  if (node.contains(el)) return [...node.childNodes].map((one) => without(one, el)).join(' ');
  if (node.nodeType !== Node.ELEMENT_NODE) return node.textContent;
  return isHidden(node) ? '' : node.innerText ?? node.textContent;
}
function nameOf(el) {
  const by = el.getAttribute('aria-labelledby')?.split(/\s+/).map((id) => el.getRootNode().getElementById?.(id)?.textContent ?? '').join(' ');
  const labels = [...el.labels ?? []].map((label) => without(label, el)).join(' ');
  const own = el.localName === 'select' || el.localName === 'textarea' ? '' : el.innerText;
  return [by, el.getAttribute('aria-label'), labels, own, el.placeholder, el.title, el.querySelector?.('img[alt]')?.alt,
    ['button', 'submit', 'reset'].includes(el.type) ? el.value : '', el.name].map((text) => cut(text, 120)).find((text) => text !== '') ?? '';
}
function number(el) {
  let id = known.numbers.get(el);
  if (id === undefined) {
    id = next++;
    known.numbers.set(el, id);
  }
  known.elements.set(id, el);
  return id;
}
function control(el) {
  const at = box(el), round = Math.round;
  const kind = el.getAttribute('role') ?? (el.localName === 'input' ? el.type : el.localName);
  const says = { control: number(el), kind: cut(kind, 40), name: nameOf(el), x: round(at.left), y: round(at.top), width: round(at.width), height: round(at.height) };
  if (isSecret(el)) says.value = el.value === '' ? '' : '(hidden)';
  else if (el.type === 'checkbox' || el.type === 'radio') says.value = el.checked ? 'on' : 'off';
  else if (el.localName === 'select') says.value = cut([...el.selectedOptions].map((option) => option.label).join(', '), 200);
  else if ('value' in el && el.localName !== 'button' && el.localName !== 'li') says.value = cut(el.value, 200);
  if (el.disabled === true || el.getAttribute('aria-disabled') === 'true') says.disabled = true;
  return says;
}
/** Whether an element is in the page. In a frame that is gone it is still in its old document. */
const isThere = (el) => el.isConnected && el.ownerDocument.defaultView !== null;
function find(id) {
  const el = known.elements.get(id);
  if (el === undefined || !isThere(el)) throw new Error(`control ${id} isn't in the page now: call page_read again`);
  return el;
}
function textOf(root) {
  let text = (root.body ?? root).innerText ?? [...root.children].map((el) => el.innerText ?? '').join('\n');
  for (const el of root.querySelectorAll('*')) {
    const more = under(el);
    if (more && visible(el)) text += '\n' + textOf(more);
  }
  return text;
}
/** The innermost element at a point; null for one that can't be looked into. */
function deepest(x, y) {
  let el = document.elementFromPoint(x, y);
  while (el !== null) {
    if (el.localName === 'iframe') {
      const doc = inside(el);
      if (doc === null) return { el, closed: true };
      const { left, top } = el.getBoundingClientRect();
      x -= left + el.clientLeft; y -= top + el.clientTop;
      const next = doc.elementFromPoint(x, y);
      if (next === null) return { el };
      el = next;
    } else {
      const next = el.shadowRoot?.elementFromPoint(x, y) ?? null;
      if (next === null || next === el) return { el };
      el = next;
    }
  }
  return { el };
}
const holds = (outer, el) => { for (let at = el; at; at = at.parentNode ?? at.host) if (at === outer) return true; return false; };
function pressed({ el, closed }) {
  if (closed) throw new Error(OTHER);
  const label = el?.closest('label')?.control;
  if (el?.closest(OFF) || label?.matches(OFF)) throw new Error('the control is disabled');
  if (el?.closest(PICKERS) || label?.matches(PICKERS)) throw new Error(PICKER);
}
function byText(text) {
  const wanted = cut(text, 1000).toLowerCase();
  const said = (el) => cut(nameOf(el), 1000).toLowerCase();
  const controls = [...all(document)].filter((el) => el.matches(CONTROLS) && visible(el));
  const named = controls.find((el) => said(el) === wanted) ?? controls.find((el) => said(el).includes(wanted));
  if (named !== undefined) return named;
  let best;
  for (const el of all(document)) {
    if (el.localName !== 'body' && el.innerText !== undefined && cut(el.innerText, 1e6).toLowerCase().includes(wanted) && visible(el)) {
      if (best === undefined || !holds(el, best)) { if (best === undefined || holds(best, el)) best = el; }
    }
  }
  if (best === undefined) throw new Error('nothing in sight says that');
  return best;
}
function locate({ control: id, text, x, y }) {
  if (x !== null && x !== undefined) {
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) throw new Error(`the page shows 0 to ${innerWidth} by 0 to ${innerHeight}`);
    return { x, y };
  }
  if ((id ?? null) === null && (text ?? null) === null) return { x: innerWidth / 2, y: innerHeight / 2 };
  const el = (id ?? null) !== null ? find(id) : byText(text);
  if (!visible(el)) throw new Error("it can't be seen now");
  el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
  const at = box(el);
  const [left, top] = [Math.max(0, at.left), Math.max(0, at.top)];
  const [right, bottom] = [Math.min(innerWidth, at.left + at.width), Math.min(innerHeight, at.top + at.height)];
  if (right <= left || bottom <= top) throw new Error("it can't be scrolled into sight");
  const point = { x: (left + right) / 2, y: (top + bottom) / 2 };
  const hit = deepest(point.x, point.y);
  const label = hit.el?.closest('label')?.control;
  if (!hit.closed && !holds(el, hit.el) && !holds(hit.el, el) && label !== el) throw new Error('something else of the page lies over it');
  return point;
}
function focused() {
  let el = document.activeElement;
  for (;;) {
    if (el?.localName === 'iframe' && inside(el) === null) throw new Error(OTHER);
    const more = el === null || el === undefined ? null : under(el);
    if (!more?.activeElement) return el;
    el = more.activeElement;
  }
}
const TYPED = ['text', 'search', 'url', 'tel', 'email', 'password', 'number'];
function writable() {
  const el = focused();
  const takes = el?.isContentEditable || el?.localName === 'textarea' || (el?.localName === 'input' && TYPED.includes(el.type));
  if (!takes) throw new Error('no field has the cursor: name the field, or click it first');
  if (el.matches('input[list]')) throw new Error(PICKER);
  if (el.disabled || el.readOnly) throw new Error("the field can't be written in");
  return el;
}
const tell = (el) => { for (const name of ['input', 'change']) el.dispatchEvent(new Event(name, { bubbles: true, composed: true })); };

const DOES = {
  read() {
    // What left the page has no number to go by, until it is back and read again.
    for (const [id, el] of known.elements) if (!isThere(el)) known.elements.delete(id);
    const text = textOf(document).replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
    const controls = [], list = [...all(document)].filter((el) => el.matches(CONTROLS) && visible(el));
    for (const el of list.slice(0, CONTROLS_MAX)) controls.push(control(el));
    const root = document.scrollingElement ?? document.documentElement;
    return { text: first(text, TEXT_MAX), text_more: Math.max(0, text.length - TEXT_MAX), controls, controls_more: list.length - controls.length,
      width: innerWidth, height: innerHeight, scroll_y: Math.round(root.scrollTop), scroll_height: root.scrollHeight };
  },
  locate: (to) => locate(to),
  press(to) { const point = locate(to); pressed(deepest(point.x, point.y)); return point; },
  writable({ clear }) {
    const el = writable();
    if (clear) {
      if (el.isContentEditable) el.ownerDocument.getSelection().selectAllChildren(el);
      else el.select();
    }
    return { empty: el.isContentEditable ? el.textContent === '' : el.value === '' };
  },
  key({ opens }) {
    const el = focused();
    if (opens && el?.matches?.(PICKERS)) throw new Error(PICKER);
    return {};
  },
  choose({ control: id, value }) {
    const el = find(id);
    if (el.disabled) throw new Error('the control is disabled');
    if (el.localName === 'select') {
      const option = [...el.options].find((one) => one.value === value) ?? [...el.options].find((one) => cut(one.label, 1000) === cut(value, 1000));
      if (option === undefined) throw new Error('it has no such choice');
      if (el.multiple) option.selected = !option.selected; else el.value = option.value;
    } else if (el.localName === 'input' && el.type !== 'file' && !['checkbox', 'radio', 'button', 'submit', 'reset', 'image'].includes(el.type)) {
      el.value = value;
      if (el.value !== value) throw new Error(`the field took ${JSON.stringify(cut(el.value, 100))} for it`);
    } else throw new Error('only lists, dates, times, colours, sliders and fields are given a value this way');
    tell(el);
    return {};
  },
  says: ({ text }) => ({ yes: cut(textOf(document), 1e7).toLowerCase().includes(cut(text, 1000).toLowerCase()) }),
};
try {
  return JSON.stringify({ ok: DOES[what](args) });
} catch (error) {
  return JSON.stringify({ error: cut(error.message, 300) });
}
