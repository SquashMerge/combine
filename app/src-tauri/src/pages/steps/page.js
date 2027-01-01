// Finds things in a page for an agent. Runs as the body of a function in a world of its own, which
// the page's scripts can't see into: `call` says what to do. Answers JSON. `walk.js` comes before it.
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
const known = globalThis.combineKnown ??= { numbers: new WeakMap(), elements: new Map(), leads: new WeakMap() };
// The first of the numbers that this call may give: no other call has them, in any document.
let next = numbers;

// A cut may go through an emoji, and half of one is no text that can be told.
const first = (text, max) => text.slice(0, max).toWellFormed();
const cut = (text, max) => { const s = String(text ?? '').replace(/\s+/g, ' ').trim(); return s.length > max ? first(s, max) + '…' : s.toWellFormed(); };
/** Where a frame draws its document, and how large it draws a point of it. */
function drawnBy(frame) {
  const { left, top, width, height } = frame.getBoundingClientRect(), { paddingLeft, paddingTop } = styleOf(frame);
  const across = width / frame.offsetWidth || 1, down = height / frame.offsetHeight || 1;
  return { left: left + (frame.clientLeft + parseFloat(paddingLeft)) * across, top: top + (frame.clientTop + parseFloat(paddingTop)) * down, across, down };
}
/** Where an element is in the main frame's terms. */
function box(el) {
  let { left, top, width, height } = el.getBoundingClientRect();
  for (let frame = el.ownerDocument.defaultView?.frameElement; frame; frame = frame.ownerDocument.defaultView?.frameElement) {
    const by = drawnBy(frame);
    left = by.left + left * by.across; width *= by.across;
    top = by.top + top * by.down; height *= by.down;
  }
  return { left, top, width, height };
}
/** Whether nothing hides the frames a document is in. What is in it doesn't know of them. */
const shownDocuments = new Map();
function isShownDocument(doc) {
  let is = shownDocuments.get(doc);
  if (is === undefined) {
    const frame = doc.defaultView?.frameElement;
    shownDocuments.set(doc, is = !frame || visible(frame));
  }
  return is;
}
const visible = (el) => {
  const { width, height } = el.getBoundingClientRect();
  return width > 0 && height > 0 && el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && isShownDocument(el.ownerDocument);
};

// What is in sight. A room is the part of the window that the boxes around something leave it, in
// the terms of its own document. It is worked out once for each box, and a script changes nothing
// meanwhile.
const rooms = new Map();
const styleOf = (el) => el.ownerDocument.defaultView.getComputedStyle(el);
/** What a node is drawn in: its parent, or the slot or the element of a shadow root it is in. */
const outside = (node) => { const to = node.assignedSlot ?? node.parentNode; return to?.nodeType === Node.DOCUMENT_FRAGMENT_NODE ? to.host : to; };
const placed = ({ position }) => position === 'fixed' || position === 'absolute' ? position : 'static';
const shared = (a, b) => ({ left: Math.max(a.left, b.left), top: Math.max(a.top, b.top), right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom) });
/** Whether more than `least` points of a rectangle are in a room, each way. */
const meets = (rect, room, least) => { const { left, top, right, bottom } = shared(rect, room); return right - left > least && bottom - top > least; };
/** Whether what is `fixed` in an element goes by it and not by the window. */
const holdsFixed = (style) => ['transform', 'translate', 'rotate', 'scale', 'perspective', 'filter', 'backdropFilter'].some((name) => (style[name] ?? 'none') !== 'none')
  || /transform|translate|rotate|scale|perspective|filter/.test(style.willChange) || /paint|layout|strict|content/.test(style.contain);
/** The box within the border, which what overflows is cut to. */
function innerBox(el) {
  const { left, top, right, bottom } = el.getBoundingClientRect();
  if (!(el.offsetWidth > 0 && el.offsetHeight > 0)) return { left, top, right, bottom };
  const across = (right - left) / el.offsetWidth, down = (bottom - top) / el.offsetHeight;
  const [x, y] = [left + el.clientLeft * across, top + el.clientTop * down];
  return { left: x, top: y, right: x + el.clientWidth * across, bottom: y + el.clientHeight * down };
}
const EVERYWHERE = { left: -Infinity, top: -Infinity, right: Infinity, bottom: Infinity };
/** What `clip-path` or `clip` leaves of a box and of all that is in it. A shape counts as the box around it, and one that isn't of plain lengths as the whole. */
function cutOf(el, { clipPath, clip, position, display }) {
  // Without a box of its own it cuts nothing.
  if (display === 'contents') return EVERYWHERE;
  const [, name, list] = /^(inset|circle|ellipse|polygon)\(([^()]*)\)/.exec(clipPath) ?? [];
  const old = position === 'absolute' || position === 'fixed' ? /^rect\(([^()]*)\)/.exec(clip)?.[1] : undefined;
  if (name === undefined && old === undefined) return EVERYWHERE;
  const box = el.getBoundingClientRect();
  const across = box.width / (el.offsetWidth || box.width), down = box.height / (el.offsetHeight || box.height);
  const size = (text, whole, scale) => {
    if (text === 'center') return whole / 2;
    const [, number, unit] = /^(-?[\d.]+(?:e[+-]?\d+)?)(px|%)?$/.exec(text) ?? [];
    return unit === '%' ? number / 100 * whole : number * scale;
  };
  const x = (text) => size(text, box.width, across), y = (text) => size(text, box.height, down);
  const within = (left, top, right, bottom) => [left, top, right, bottom].some(Number.isNaN) ? EVERYWHERE
    : { left: box.left + left, top: box.top + top, right: box.left + right, bottom: box.top + bottom };
  let room = EVERYWHERE;
  if (old !== undefined) {
    const [top, right, bottom, left] = old.split(/[\s,]+/);
    const or = (text, usual, find) => text === 'auto' ? usual : find(text);
    room = within(or(left, 0, x), or(top, 0, y), or(right, box.width, x), or(bottom, box.height, y));
  }
  if (name === 'inset') {
    const [top, right = top, bottom = top, left = right] = list.split(' round ')[0].trim().split(/\s+/);
    room = shared(room, within(x(left), y(top), box.width - x(right), box.height - y(bottom)));
  } else if (name === 'polygon') {
    const points = list.replace(/^\s*(nonzero|evenodd)\s*,/, '').split(',').map((point) => point.trim().split(/\s+/));
    const wide = points.map(([at]) => x(at)), high = points.map(([, at]) => y(at));
    room = shared(room, within(Math.min(...wide), Math.min(...high), Math.max(...wide), Math.max(...high)));
  } else if (name !== undefined) {
    const [sizes, at = '50% 50%'] = ` ${list}`.split(' at ');
    const [first = '', second = first] = sizes.trim().split(/\s+/), [left, top = '50%'] = at.trim().split(/\s+/);
    const mean = Math.hypot(box.width, box.height) / Math.SQRT2;
    const [wide, high] = name === 'circle' ? [size(first, mean, across), size(first, mean, down)] : [x(first), y(second)];
    room = shared(room, within(x(left) - wide, y(top) - high, x(left) + wide, y(top) + high));
  }
  return room;
}
/** The room of a document: the window, or what is in sight of its frame. */
function roomOfDocument({ defaultView: { innerWidth, innerHeight, frameElement: frame } }) {
  const whole = { left: 0, top: 0, right: innerWidth, bottom: innerHeight };
  if (!frame) return whole;
  if (!visible(frame)) return { left: 0, top: 0, right: 0, bottom: 0 };
  const box = frame.getBoundingClientRect(), room = shared(box, roomOf(frame));
  const by = drawnBy(frame), x = (at) => (at - by.left) / by.across, y = (at) => (at - by.top) / by.down;
  return shared(whole, { left: x(room.left), top: y(room.top), right: x(room.right), bottom: y(room.bottom) });
}
/** The room of what is in `node` with a position. A box cuts off only what is placed by it. */
function roomIn(node, position) {
  let known = rooms.get(node);
  if (known === undefined) rooms.set(node, known = {});
  return known[position] ??= node.nodeType === Node.DOCUMENT_NODE ? roomOfDocument(node) : roomInElement(node, position);
}
function roomInElement(el, position) {
  const style = styleOf(el), doc = el.ownerDocument;
  const isInline = style.display === 'inline' && el.localName !== 'svg';
  const holds = style.display !== 'contents'
    && (position === 'static' || (position === 'absolute' && style.position !== 'static') || (!isInline && holdsFixed(style)));
  if (!holds) return shared(cutOf(el, style), isOnTop(el) ? roomIn(doc, 'static') : roomIn(outside(el), position));
  const room = roomOf(el);
  // What overflows these is cut by the window.
  const isWindows = el === doc.documentElement || (el === doc.body && styleOf(doc.documentElement).overflowX === 'visible');
  const paints = /paint|strict|content/.test(style.contain) || style.contentVisibility === 'auto';
  const across = paints || (style.overflowX !== 'visible' && !isWindows), down = paints || (style.overflowY !== 'visible' && !isWindows);
  if (isInline || !(across || down)) return room;
  const { left, top, right, bottom } = innerBox(el), far = Infinity;
  return shared(room, { left: across ? left : -far, right: across ? right : far, top: down ? top : -far, bottom: down ? bottom : far });
}
/** Whether an element is an open dialog or popover, which lies over the page, whatever it is in. */
const isOnTop = (el) => el.matches(':modal,:popover-open');
/** The room of an element's own box. */
function roomOf(el) {
  const style = styleOf(el);
  return shared(cutOf(el, style), isOnTop(el) ? roomIn(el.ownerDocument, 'static') : roomIn(outside(el), placed(style)));
}
/** Whether a clip of an element, or of what it is in, leaves nothing of it, so that no scrolling shows it. A page hides the field behind a control of its own in a box of one point, which is a few with the field's border and padding: that doesn't count. */
function isCutAway(el) {
  for (let at = el; at; at = at.nodeType === Node.DOCUMENT_NODE ? at.defaultView?.frameElement : outside(at)) {
    if (at.nodeType === Node.DOCUMENT_NODE) continue;
    const { left, top, right, bottom } = cutOf(at, styleOf(at)), { width, height } = at.getBoundingClientRect();
    if ((right - left < 0.5 || bottom - top < 0.5) && Math.min(width, height) >= 10) return true;
    // What lies over the page is cut by nothing around it.
    if (isOnTop(at)) at = at.ownerDocument;
  }
  return false;
}
/** Whether some of an element is within the window and not cut away. Something may lie over it. */
function isInSight(el) {
  const rect = el.getBoundingClientRect();
  // Most of a long page is settled by the window alone.
  return meets(rect, roomIn(el.ownerDocument, 'static'), 0.5) && meets(rect, roomOf(el), 0.5);
}

const isSecret = (el) => el.localName === 'input' && el.type === 'password';
/** Says later whether a field was for a password at any time since, or is gone: the page can change it as it gets its text. */
function secretSince(el) {
  let was = isSecret(el);
  const watch = new MutationObserver(() => { was = true; });
  watch.observe(el, { attributes: true, attributeFilter: ['type'] });
  return () => {
    was ||= watch.takeRecords().length > 0 || isSecret(el) || !el.isConnected;
    watch.disconnect();
    return was;
  };
}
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
// The labels of each control, by the document or shadow root they are in: an element's own `labels`
// goes through all of the page each time.
const labels = new Map();
function labelsOf(el) {
  const root = el.getRootNode();
  let known = labels.get(root);
  if (known === undefined) {
    labels.set(root, known = new Map());
    for (const label of root.querySelectorAll('label')) {
      const its = known.get(label.control);
      if (its === undefined) known.set(label.control, [label]); else its.push(label);
    }
  }
  return known.get(el) ?? [];
}
function nameOf(el) {
  const own = el.localName === 'select' || el.localName === 'textarea' ? '' : el.innerText;
  const by = el.getAttribute('aria-labelledby')?.split(/\s+/).map((id) => {
    const node = el.getRootNode().getElementById?.(id);
    // One that is hidden as a whole is there to give the name; of any other what is in sight counts.
    return node == null ? '' : node === el ? own : isHidden(node) ? node.textContent : without(node, el);
  }).join(' ');
  const labelled = labelsOf(el).map((label) => without(label, el)).join(' ');
  return [by, el.getAttribute('aria-label'), labelled, own, el.placeholder, el.title, el.querySelector?.('img[alt]')?.alt,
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
/** Whether a control is disabled, also by a fieldset or for screen readers. */
const isOff = (el) => el.matches(':disabled') || el.closest('[aria-disabled=true]') !== null;
function control(el) {
  const at = box(el), round = Math.round;
  const kind = el.getAttribute('role') ?? (el.localName === 'input' ? el.type : el.localName);
  const says = { control: number(el), kind: cut(kind, 40), name: nameOf(el), x: round(at.left), y: round(at.top), width: round(at.width), height: round(at.height) };
  if (isSecret(el)) says.value = el.value === '' ? '' : '(hidden)';
  else if (el.type === 'checkbox' || el.type === 'radio') says.value = el.checked ? 'on' : 'off';
  else if (el.localName === 'select') says.value = cut([...el.selectedOptions].map((option) => option.label).join(', '), 200);
  else if ('value' in el && el.localName !== 'button' && el.localName !== 'li') says.value = cut(el.value, 200);
  if (isOff(el)) says.disabled = true;
  return says;
}
/** Whether an element is in the page. In a frame that is gone it is still in its old document. */
const isThere = (el) => el.isConnected && el.ownerDocument.defaultView !== null;
/** The controls that nothing hides, in the page's order. */
const controlsNow = () => [...all(document)].filter((el) => el.matches(CONTROLS) && visible(el));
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
/** The text of a node that is in sight: of a long one about the lines that are. */
function linesInSight(node, range, room, from, to) {
  range.setStart(node, from);
  range.setEnd(node, to);
  const lines = [...range.getClientRects()].filter(({ width, height }) => width > 0 && height > 0);
  // Text for screen readers alone is often in a box of one point.
  const seen = lines.filter((line) => meets(line, room, 1.5)).length;
  if (seen === 0) return '';
  if (seen === lines.length || to - from < 2) return node.data.slice(from, to);
  const middle = (from + to) >> 1, space = node.data.slice(middle, to - 1).search(/\s/);
  const half = space < 0 ? middle : middle + space + 1;
  return linesInSight(node, range, room, from, half) + linesInSight(node, range, room, half, to);
}
/** The text in sight, in the page's order, with a line for each block. */
function textInSight() {
  const blocks = new Map(), shown = new Map(), parts = [];
  // The block of the text before, if that is in sight.
  let last;
  const isApart = () => parts.length === 0 || /\s$/.test(parts.at(-1).slice(-1));
  const once = (map, el, find) => { let is = map.get(el); if (is === undefined) map.set(el, is = find(el)); return is; };
  const blockOf = (el) => once(blocks, el, () => {
    const isPart = el.nodeType === Node.ELEMENT_NODE && /^(inline|contents)/.test(styleOf(el).display);
    return isPart ? blockOf(outside(el)) : el;
  });
  const isShown = (el) => once(shown, el, () => {
    if (styleOf(el).visibility !== 'visible') return false;
    let box = el;
    while (styleOf(box).display === 'contents') box = outside(box);
    return box.checkVisibility({ opacityProperty: true });
  });
  const isCell = (el) => el.nodeType === Node.ELEMENT_NODE && styleOf(el).display === 'table-cell';
  function say(node) {
    const range = node.ownerDocument.createRange();
    range.selectNodeContents(node);
    const rect = range.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    const el = outside(node), whole = roomIn(node.ownerDocument, 'static');
    if (!/\S/.test(node.data)) { if (last !== undefined && !isApart()) parts.push(' '); return; }
    const room = meets(rect, whole, 1.5) ? roomIn(el, 'static') : undefined;
    const isSeen = room !== undefined && meets(rect, room, 1.5) && isShown(el);
    let words = isSeen ? linesInSight(node, range, room, 0, node.data.length) : '';
    if (words === '') { last = undefined; return; }
    const block = blockOf(el);
    const isBeside = last !== undefined && isCell(block) && isCell(last) && block.parentNode === last.parentNode;
    if (block !== last) parts.push(isBeside ? '\t' : '\n');
    if (!/pre|break-spaces/.test(styleOf(el).whiteSpace)) {
      words = words.replace(/\s+/g, ' ');
      if (isApart()) words = words.trimStart();
    }
    if (words !== '') parts.push(words);
    last = block;
  }
  function walk(nodes) {
    for (const node of nodes) {
      if (node.nodeType === Node.TEXT_NODE) say(node);
      else if (node.nodeType !== Node.ELEMENT_NODE) continue;
      else if (node.localName === 'br') parts.push('\n');
      else if (node.localName === 'iframe') { if (visible(node)) walk(inside(node)?.childNodes ?? []); }
      else {
        const given = node.localName === 'slot' ? node.assignedNodes() : [];
        walk(given.length > 0 ? given : (node.shadowRoot ?? node).childNodes);
      }
    }
  }
  walk(document.childNodes);
  return parts.join('');
}
/** The innermost element at a point, and the point in its own document's terms. `closed` is one that can't be looked into. */
function deepest(x, y) {
  let el = document.elementFromPoint(x, y);
  while (el !== null) {
    if (el.localName === 'iframe') {
      const doc = inside(el);
      if (doc === null) return { el, closed: true };
      const { left, top, across, down } = drawnBy(el);
      x = (x - left) / across; y = (y - top) / down;
      const next = doc.elementFromPoint(x, y);
      if (next === null) return { el };
      el = next;
    } else {
      const next = el.shadowRoot?.elementFromPoint(x, y) ?? null;
      if (next === null || next === el) return { el, x, y };
      el = next;
    }
  }
  return { el, x, y };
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
  const said = (el) => nameOf(el).toLowerCase();
  const controls = controlsNow();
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
/** Where to press or point for what a step names, and which element that is, if it names one. */
function place({ control: id, text, x, y }) {
  if (x !== null && x !== undefined) {
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) throw new Error(`the page shows 0 to ${innerWidth} by 0 to ${innerHeight}`);
    return { point: { x, y } };
  }
  if ((id ?? null) === null && (text ?? null) === null) return { point: { x: innerWidth / 2, y: innerHeight / 2 } };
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
  return { point, el };
}
/**
 * The click that comes next, on `named`, or on what is at the point. It has landed once its button
 * went down on that and up again. Whatever else comes, such as the end of an earlier click, isn't it.
 * The page can keep the mouse's own events from coming, but not these.
 */
function expect(number, { el: hit }, named) {
  const page = (hit?.ownerDocument ?? document).defaultView, el = named ?? hit;
  // What was pressed with all that it is in, and whether what the step means is among that.
  let path = [], isOn = false;
  let isDown = false, before, given, led;
  // Whether only what the page does as it draws counts, and whether it is drawing.
  let isLate = false, draws = false;
  // When the page was done with the click.
  let done = Infinity;
  const controls = () => path.map((one) => one.localName === 'label' ? one.control : null).filter(Boolean);
  // What lets the pointer through to what is around it is still under the point.
  const isUnder = ({ clientX: x, clientY: y }) => {
    const { left, top, right, bottom } = el.getBoundingClientRect();
    return isThere(el) && holds(path[0], el) && x >= left - 1 && x <= right + 1 && y >= top - 1 && y <= bottom + 1;
  };
  const click = {
    number, landed: false, isOver: false,
    isGone: () => page.closed || (hit !== null && hit.ownerDocument.defaultView === null),
    /** Whether the cursor is in the very field that the step means. */
    hasCursor() {
      const at = focused();
      return [el, el?.closest('label')?.control].some((one) => one && isThere(one) && holds(at, one));
    },
    /**
     * Whether the click led to what has the cursor: that was pressed, is in what the step names, or
     * got the cursor by the click. What an earlier click on the same thing led to may have it still.
     */
    leads() {
      const at = focused();
      return path.includes(at) || controls().includes(at) || (named !== undefined && holds(named, at))
        || at === led || (isOn && known.leads.get(el) === at);
    },
    end() {
      for (const type of ['pointerdown', 'pointerup']) page.removeEventListener(type, hears, true);
      if (!click.landed) page.removeEventListener('focusin', hears, true);
    },
  };
  /** Whether a field has the cursor by this click already. */
  const isLed = () => {
    const at = focused();
    return takesText(at) && (at !== before || at === given || click.leads());
  };
  // The page has had the click by now. What gets the cursor later may have nothing to do with it.
  const ends = () => {
    if (click.isOver) return;
    click.isOver = true;
    page.removeEventListener('focusin', hears, true);
    const at = focused();
    // The page may have given it to the one that had it before. When the click gives the view itself
    // the focus, that one gets no `focusin`.
    if (at !== given && (isLate || at === before)) return;
    led = at;
    if (isOn) known.leads.set(el, at);
  };
  const goesOn = () => {
    if (isLed()) return ends();
    isLate = true;
    given = undefined;
  };
  // Has `over` run as soon as the page has drawn next: before any timer, also one that is due.
  const drawn = (begins, over) => page.requestAnimationFrame(() => {
    if (page.performance.now() > done + 400) {
      // The timer may be late too: only what was seen to get the cursor in time counts by now.
      isLate = true;
      return ends();
    }
    begins();
    if (click.isOver) return;
    draws = true;
    const sees = new page.ResizeObserver(() => {
      sees.disconnect();
      draws = false;
      over();
    });
    sees.observe(page.document.documentElement);
  });
  const hears = (event) => {
    if (!event.isTrusted) return;
    if (event.type === 'pointerdown') {
      path = event.composedPath();
      isOn = Boolean(el) && (path.includes(el) || controls().includes(el));
      isDown = isOn || (Boolean(el) && isUnder(event));
      before = focused();
      given = undefined;
    } else if (event.type === 'focusin') {
      // By its own time: on a busy machine the timers below come late.
      const over = event.timeStamp - done;
      isLate ||= over > (draws ? 400 : 50);
      if (isLate && (!draws || over > 400)) return ends();
      [given] = event.composedPath();
    } else if (isDown) {
      click.landed = true;
      click.end();
      // The rest of the click comes with this. Some pages give the cursor as they draw next, or once
      // more after that. A busy machine draws late, and a hidden page may not draw. So after 50 ms,
      // from when the page is done with the click, only what it does in these two counts.
      drawn(() => drawn(goesOn, ends), () => { if (isLate && given) ends(); });
      // Whichever comes first: on a busy machine either may be late.
      const after = () => {
        if (done < Infinity) return;
        done = page.performance.now();
        setTimeout(document.visibilityState === 'hidden' ? ends : goesOn, 50);
        setTimeout(ends, 400);
      };
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = after;
      port2.postMessage(null);
      setTimeout(after);
    }
  };
  for (const type of ['pointerdown', 'pointerup', 'focusin']) page.addEventListener(type, hears, true);
  return click;
}
function focusedHere() {
  const el = focused();
  if (el?.localName === 'iframe' && inside(el) === null) throw new Error(OTHER);
  return el;
}
/** Whether a control is one that `choose` gives a value. */
const isGiven = (el) => el.localName === 'select'
  || (el.localName === 'input' && !['file', 'checkbox', 'radio', 'button', 'submit', 'reset', 'image'].includes(el.type));
const GIVEN = 'only lists, dates, times, colours, sliders and fields of one line are given a value this way';
/** What `choose` means by a name: the exact one goes first, and of several with it one in sight. */
function givenByName(text) {
  const wanted = cut(text, 1000).toLowerCase(), controls = controlsNow();
  const named = (list) => {
    const names = list.map((el) => ({ el, name: nameOf(el).toLowerCase() }));
    const ofThem = (isIt) => names.filter(({ el, name }) => isIt(name) && !isCutAway(el)).map(({ el }) => el);
    const same = ofThem((name) => name === wanted);
    return same.length > 0 ? same : ofThem((name) => name.includes(wanted));
  };
  const found = named(controls.filter(isGiven));
  if (found.length > 0) return found.find(isInSight) ?? found[0];
  // What the page says of itself is left out: this is Combine's own word.
  if (named(controls.filter((el) => !isGiven(el))).length > 0) throw new Error(`the control with that name takes no value: ${GIVEN}`);
  throw new Error('no list, date, time, colour, slider or field has that name: call page_read for their names and numbers');
}
const TYPED = ['text', 'search', 'url', 'tel', 'email', 'password', 'number'];
const takesText = (el) => el?.isContentEditable || el?.localName === 'textarea' || (el?.localName === 'input' && TYPED.includes(el.type));
function writable() {
  const el = focusedHere();
  if (!takesText(el)) throw new Error('no field has the cursor: name the field, or click it first');
  if (el.matches('input[list]')) throw new Error(PICKER);
  if (el.disabled || el.readOnly) throw new Error("the field can't be written in");
  return el;
}
const tell = (el) => { for (const name of ['input', 'change']) el.dispatchEvent(new Event(name, { bubbles: true, composed: true })); };

const DOES = {
  read({ visible: onlyInSight, text: withText }) {
    // What left the page has no number to go by, until it is back and read again.
    for (const [id, el] of known.elements) if (!isThere(el)) known.elements.delete(id);
    const words = !withText ? '' : onlyInSight ? textInSight() : textOf(document);
    const text = words.replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
    // Those in sight go first: every cut, here and on the way to the agent, is at the end.
    const inSight = [], far = [];
    for (const el of controlsNow()) (isInSight(el) ? inSight : far).push(el);
    const list = onlyInSight ? inSight : [...inSight, ...far];
    const controls = list.slice(0, CONTROLS_MAX).map(control);
    const root = document.scrollingElement ?? document.documentElement;
    return { text: first(text, TEXT_MAX), text_more: Math.max(0, text.length - TEXT_MAX), controls, controls_more: list.length - controls.length,
      controls_out_of_sight: onlyInSight ? far.length : 0,
      width: innerWidth, height: innerHeight, scroll_y: Math.round(root.scrollTop), scroll_height: root.scrollHeight };
  },
  locate: (to) => place(to).point,
  press({ press, ...to }) {
    const { point, el } = place(to), hit = deepest(point.x, point.y);
    pressed(hit);
    // The pointer may go through it to what is around it.
    if (el?.closest(OFF)) throw new Error('the control is disabled');
    known.click?.end();
    known.click = expect(press, hit, el);
    return { ...point, name: el ? nameOf(el) : '' };
  },
  /** Whether a click has landed, or there is nothing left to wait for. */
  landed({ press, last }) {
    const click = known.click;
    const isOver = click?.number !== press || click.landed || click.isGone() || last;
    if (isOver && click?.number === press) click.end();
    return { yes: isOver };
  },
  writable({ clear, press, last }) {
    // The step names its field, so it goes by its own click, in this document.
    if (press !== null) {
      const click = known.click;
      if (click?.number !== press) return { replaced: true };
      if (!last && !click.isGone() && !click.isOver) return { waits: true };
      click.end();
      if (!click.landed && !click.hasCursor()) throw new Error("the click on it didn't come through, so nothing was written");
      if (click.isGone()) throw new Error('its frame is gone or has another document, so nothing was written');
      if (click.landed && !(takesText(focusedHere()) && click.leads())) {
        throw new Error('the click on it led to no field, so nothing was written: look at the page, and type without a place if the right field has the cursor');
      }
    }
    const el = writable();
    if (clear) {
      if (el.isContentEditable) el.ownerDocument.getSelection().selectAllChildren(el);
      else el.select();
    }
    // For `write.js`: the text is for this field alone, as long as it is in this document.
    known.field = { el, from: el.ownerDocument, wasSecret: secretSince(el) };
    return { empty: el.isContentEditable ? el.textContent === '' : el.value === '' };
  },
  key({ opens }) {
    const el = focusedHere();
    if (opens && el?.matches?.(PICKERS)) throw new Error(PICKER);
    return {};
  },
  choose({ control: id, text, value, until }) {
    // Once the app has given up on it, the agent was told that it wasn't done.
    const inTime = () => { if (Date.now() > until) throw new Error('the page took too long, so nothing was chosen'); };
    const el = (id ?? null) !== null ? find(id) : givenByName(text);
    if (!visible(el) || isCutAway(el)) throw new Error("it can't be seen now");
    if (isOff(el)) throw new Error('the control is disabled');
    const wasSecret = secretSince(el);
    // `readonly` means nothing for a slider or a colour, which the user can change all the same.
    if ((el.readOnly && !['range', 'color'].includes(el.type)) || el.getAttribute('aria-readonly') === 'true') throw new Error('the control is read-only');
    if (el.localName === 'select') {
      const option = [...el.options].find((one) => one.value === value) ?? [...el.options].find((one) => cut(one.label, 1000) === cut(value, 1000));
      if (option === undefined) throw new Error('it has no such choice');
      inTime();
      if (el.multiple) option.selected = !option.selected; else el.value = option.value;
    } else if (isGiven(el)) {
      inTime();
      el.value = value;
      if (el.value !== value && isSecret(el)) throw new Error('the field took something else for it');
      if (el.value !== value) throw new Error(`the field took ${JSON.stringify(cut(el.value, 100))} for it`);
    } else throw new Error(GIVEN);
    tell(el);
    known.field = { wasSecret };
    return {};
  },
  /** Whether what was just written or chosen may be a secret. Once for each. */
  covers() {
    const wasSecret = known.field?.wasSecret;
    delete known.field;
    return { yes: wasSecret?.() ?? true };
  },
  says: ({ text }) => ({ yes: cut(textOf(document), 1e7).toLowerCase().includes(cut(text, 1000).toLowerCase()) }),
};
try {
  return JSON.stringify({ ok: DOES[what](args) });
} catch (error) {
  return JSON.stringify({ error: cut(error.message, 300) });
}
