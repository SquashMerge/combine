// In a world of its own, where the page can't see or change it: which clicks and keys the browser calls real.
for (const kind of ["click", "keydown"]) addEventListener(kind, (e) => window.webkit.messageHandlers.watched.postMessage(`${kind} ${e.isTrusted}`), { capture: true, passive: true });
