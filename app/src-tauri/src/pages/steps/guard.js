// While an agent uses a page, its clicks count for the page as the user's. This keeps a page that
// goes by them from the user's clipboard and from the system's pickers. It runs among the page's
// own scripts, so it helps against what a page does as a matter of course, not against one that
// works around it: that page could do the same at the user's own click.
const key = Symbol.for('combine.guard');
const guard = (window) => {
  if (window[key] !== undefined) return;
  const undo = [];
  const change = (owner, name, make) => {
    const was = owner === undefined ? undefined : Object.getOwnPropertyDescriptor(owner, name);
    if (was === undefined || typeof was.value !== 'function') return;
    Object.defineProperty(owner, name, { ...was, value: make(was.value) });
    undo.push(() => Object.defineProperty(owner, name, was));
  };
  const no = () => new window.DOMException('Not while an agent uses the page', 'NotAllowedError');
  const pickers = ['color', 'date', 'time', 'datetime-local', 'month', 'week', 'file'];
  change(window.Document.prototype, 'execCommand', (was) => function (name, ...rest) {
    return /^\s*(copy|cut|paste)/i.test(name) ? false : was.call(this, name, ...rest);
  });
  for (const name of ['read', 'readText', 'write', 'writeText']) change(window.Clipboard?.prototype, name, () => async () => { throw no(); });
  for (const owner of [window.HTMLInputElement, window.HTMLSelectElement]) change(owner?.prototype, 'showPicker', () => () => { throw no(); });
  change(window.HTMLElement.prototype, 'click', (was) => function () { if (!pickers.includes(this.type)) was.call(this); });
  Object.defineProperty(window, key, { configurable: true, value: () => { for (const back of undo) back(); delete window[key]; } });
};
const windows = [window];
for (const at of windows) for (const frame of at.document.querySelectorAll('iframe')) {
  try { if (frame.contentDocument !== null) windows.push(frame.contentWindow); } catch { /* another site's */ }
}
for (const at of windows) { if (JSON.parse(call).on) guard(at); else at[key]?.(); }
return '{}';
