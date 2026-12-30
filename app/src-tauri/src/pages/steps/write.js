// Writes a text at the cursor of the document that has the focus, as an input method does, and says
// whether that document takes one there. In an agent's copy it says so to the app just before.
const at = (here) => {
  let inner = null;
  try { inner = here.activeElement?.contentDocument ?? null; } catch { /* another site's */ }
  return inner === null ? here : at(inner);
};
const to = at(document);
if (!to.queryCommandEnabled('insertText')) return false;
window.webkit?.messageHandlers?.combineWrites?.postMessage('');
to.execCommand('insertText', false, text);
return true;
