// Keeps the clipboard from a page while an agent uses it. It runs in every frame from the start of
// each document, in a world of Combine's own that no script of the page can reach. It starts on, and
// only the app turns it off, by answering what the frame asks: a public call reaches the main
// document alone, but an answer goes to the frame that asked, whatever its site.
(() => {
  const app = window.webkit?.messageHandlers.combineShield;
  if (app === undefined) return;
  // A page that writes its document anew keeps its window, and the engine runs this again. Two in one
  // window would be two documents to the app, each of which ends the other's question.
  const key = Symbol.for("combine.shield");
  if (window[key] !== undefined) return window[key]();
  const id = crypto.getRandomValues(new Uint32Array(4)).join("-");
  const main = window.top === window;
  // Whether the page's own document can look into this one, and our scripts with it.
  let around = window;
  while (around.frameElement !== null) around = around.parent;
  const near = !main && around === window.top;
  const say = (more) => app.postMessage(JSON.stringify({ id, main, near, ...more }));
  const changes = /^(insertFromPaste|deleteByCut|insertFromDrop)/;
  // An event of our own, by a name that the page doesn't know.
  const probe = `combine-${id}`;
  let on = true;
  let turn = 0;

  const stop = (event) => {
    if (event.type !== probe) {
      if (!on || !event.isTrusted) return;
      if (event.type === "beforeinput" && !changes.test(event.inputType)) return;
    }
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  // Whether it works here. In a frame without scripts no listener is called, and a page that writes
  // its document anew takes them away.
  const listens = () => {
    for (const kind of ["copy", "cut", "paste", "beforeinput", probe]) addEventListener(kind, stop, true);
    addEventListener("pagehide", leave, true);
    addEventListener("pageshow", come, true);
    return !dispatchEvent(new Event(probe, { cancelable: true }));
  };
  // Says how it is and waits, maybe for long, to hear how it is to be.
  const ask = async () => {
    turn += 1;
    const mine = turn;
    while (listens()) {
      let answer;
      try {
        answer = await say({ on });
      } catch {
        return;
      }
      if (mine !== turn) return;
      on = answer !== "off";
    }
  };
  const leave = (event) => {
    if (!event.isTrusted) return;
    on = true;
    turn += 1;
    say({ gone: true }).catch(() => {});
  };
  // Back from the pages gone before, where it was all the time.
  const come = (event) => {
    if (event.isTrusted && event.persisted) ask();
  };
  window[key] = () => {
    on = true;
    ask();
  };
  ask();
})();
