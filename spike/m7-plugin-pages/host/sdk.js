// The page's side of the design's calls, as a user script before the page's own. `spike*` names are the trial's.
(() => {
  const ask = window.webkit.messageHandlers.combine, mark = window.webkit.messageHandlers.mark;
  const ask1 = ask.postMessage.bind(ask), mark1 = mark.postMessage.bind(mark), { parse, stringify } = JSON;
  class Selection extends EventTarget {
    #values = {};
    get(key) { return this.#values[key]; }
    async set(key, value) {
      const said = await ask1(stringify({ op: "select", key, value }));
      if (said !== "ok") throw Object.assign(new Error(said), { name: "CombineError", code: said });
    }
    [Symbol.for("give")](key, value, id) { this.#values[key] = value; this.dispatchEvent(Object.assign(new Event("change"), { key, value, id })); }
  }
  class Combine extends EventTarget {
    data = null;
    selection = new Selection();
  }
  const combine = new Combine();
  Object.defineProperty(window, "combine", { value: combine });
  const say = (name, more = {}) => mark1(stringify({ name, ...more }));
  // After the frame that shows what was just done: the first callback comes before its paint, the second after.
  const painted = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  const give = (id, value, parseMs) => {
    combine.data = { value, at: Date.now(), stale: false, error: null };
    say("got", { id, parseMs });
    combine.dispatchEvent(Object.assign(new Event("data"), { id, parseMs }));
  };
  const text = (id, json) => { const t = performance.now(), value = parse(json); give(id, value, performance.now() - t); };
  window.spike = { say, painted, text, object: (id, value) => give(id, value, 0),
    fetched: async (id, path) => { const json = await (await fetch(path)).text(); text(id, json); },
    waits: async (id) => text(id, await ask1(stringify({ op: "next" }))),
    selected: (key, value, id) => combine.selection[Symbol.for("give")](key, value, id) };
  addEventListener("securitypolicyviolation", (e) => say("refused", { what: e.effectiveDirective, uri: e.blockedURI }));
  addEventListener("error", (e) => say("error", { text: String(e.message) }));
  addEventListener("unhandledrejection", (e) => say("error", { text: String(e.reason) }));
})();
