// What replaces Trellis's controller (web/architecture.js) for the trial: data in from combine.data, clicks out through
// combine.selection. The drawing itself is Trellis's own files, unchanged.
"use strict";
(() => {
  const get = (id) => document.getElementById(id);
  const make = (tag, text, cls) => { const n = document.createElement(tag); if (text !== undefined) n.textContent = text; if (cls) n.className = cls; return n; };
  const A = window.TrellisArchitecturePele, apps = window.TrellisArchitectureApps;
  const shown = { open: new Map(), drilled: new Set(), unassigned: false, hidden: false };
  let view = null, drawn = null, metric = "cognitive", scope = null, serial = 0;
  // The loader's short rows (loaders/rows.js) as the objects Trellis's code reads.
  function unpack(p) {
    if (!p.files) return p;
    const { tables: t, files, ...rest } = p, none = { complete: false };
    return { ...rest, modules: files.map(([path, set, language, layer, app, excluded, declarationCount, production, test, cyclomatic, cognitive, maxNesting, maintainabilityIndex, volume, fanOut]) => ({
      identity: { sourceSetId: t.set[set], language: t.language[language], path, sid: "" }, layer: t.layer[layer], app: t.app[app], excludedReason: t.excluded[excluded], declarationCount, roleCounts: { production, test },
      metrics: declarationCount > 0 ? { cyclomatic, cognitive, maxNesting, maintainabilityIndex, halstead: { volume }, fanOut } : null })) };
  }
  const scopeGroup = (payload = view) => scope === null || !(payload?.apps?.length >= 2) ? null : apps.group(payload, scope);
  const scopeName = (payload = view) => scopeGroup(payload)?.name ?? null;
  const shared = window.TrellisArchitectureDisplay.createDisplay({ metric: () => metric, aggregate: () => "max", role: () => "production", relative: () => false, showTests: () => false,
    view: () => view, model: () => drawn ?? view, shown: () => shown, endMark: () => null, scopeGroup });
  const pick = (key, value) => combine.selection.set(key, value).then(() => spike.say("set", { value }), (e) => spike.say("notset", { code: e.code }));
  const press = (node) => { for (const n of document.querySelectorAll('[aria-pressed="true"]')) n.setAttribute("aria-pressed", "false"); node?.setAttribute("aria-pressed", "true"); };
  const columns = window.TrellisArchitectureAppColumns.create({ get, make, apps, shared, scopeName, scopeGroup, setScope: (next) => { scope = next; return draw(); }, openTab() {}, inspect() {}, pressOnly: press, openReview() {}, asideBoxes: () => make("div") });
  async function draw() {
    const ticket = ++serial, active = () => ticket === serial, canvas = get("architecture-diagram");
    const { allApps, payload, parts, layout, scale } = shared.plan(view, scopeName());
    drawn = payload; columns.switcher(view);
    const width = canvas.clientWidth - 24;
    const stack = (part, extra) => ({ ...shared.options(part, scale, extra), isCurrent: active,
      onSelectModule: (m) => pick("trellis.file", m.identity.path), onSelectLayer: (l) => pick("trellis.layer", l.name), onSelectEdge() {}, onSelectNote() {}, onOpenDeviation() {}, onSelectInterface() {},
      onToggleLayer: (l) => { shown.open.set(l.name, !shared.expanded(l)); return draw(); },
      onToggleDirectory: (d) => { shown.drilled.has(d.key) ? shown.drilled.delete(d.key) : shown.drilled.add(d.key); return draw(); },
      onToggleUnassigned() {} });
    if (allApps) return columns.drawApps({ full: view, parts, canvas, width, stack, active, layout });
    const outcome = await A.render(canvas, payload, stack(parts[0], { width, ...(scopeName() ? { title: `${scopeName()} · ordered layers` } : {}) }));
    if (outcome.status !== "ready") throw new Error(outcome.error?.message || outcome.status);
    return true;
  }
  const count = () => ({ controls: document.querySelectorAll("#architecture-diagram [role=button]").length, arrows: document.querySelectorAll("[data-trellis-edge-id]").length, bands: document.querySelectorAll("[data-trellis-layer-id]").length, nodes: document.querySelectorAll("#architecture-diagram *").length, failed: document.querySelectorAll(".architecture-render-error").length });
  combine.addEventListener("data", async ({ id, parseMs }) => {
    const t0 = performance.now();
    view = unpack(combine.data.value); drawn = null;
    const t1 = performance.now();
    const ok = await draw();
    const t2 = performance.now();
    await spike.painted();
    spike.say("drawn", { id, ok, parseMs, unpackMs: t1 - t0, drawMs: t2 - t1, paintMs: performance.now() - t2, ...count() });
  });
  const fileNode = (path) => [...document.querySelectorAll("[data-trellis-module-id]")].find((n) => JSON.parse(n.getAttribute("data-trellis-module-id"))[2] === path);
  combine.selection.addEventListener("change", async ({ key, value, id }) => {
    if (key !== "trellis.file") return;
    press(fileNode(value));
    await spike.painted();
    spike.say("marked", { id, there: fileNode(value)?.getAttribute("aria-pressed") === "true" });
  });
  // For the driver only: where a file's box is, and the same drawing made from two forms of the data.
  window.trial = {
    files: () => [...document.querySelectorAll("[data-trellis-module-id]")].map((n) => { const r = n.getBoundingClientRect(); return { path: JSON.parse(n.getAttribute("data-trellis-module-id"))[2], x: r.x + r.width / 2, y: r.y + r.height / 2 }; }),
    open: async (names) => { shown.open = new Map(names.map((n) => [n, true])); await draw(); },
    async compare(fullText, shortText) {
      const forms = [fullText, shortText].map((t) => unpack(JSON.parse(t)));
      const metrics = ["layer", "cyclomatic", "cognitive", "maxNesting", "maintainabilityIndex", "halstead.volume", "fanOut"];
      const names = forms[0].layers.map((l) => l.name), different = [];
      let checked = 0, bytes = 0;
      for (const m of metrics) for (const s of [null, ...apps.groups(forms[0]).map((g) => g.name)]) for (const [state, open, hidden] of [["closed", [], false], ["two open", names.slice(0, 2), false], ["all open", names, true]]) {
        const got = [];
        for (const f of forms) {
          view = f; drawn = null; metric = m; scope = s; shown.open = new Map(names.map((n) => [n, open.includes(n)])); shown.hidden = hidden;
          await draw();
          // The one thing that may differ: the made-up `sid` in a file's id.
          got.push(get("architecture-diagram").innerHTML.replace(/&quot;sid:v1:[0-9a-f]+&quot;\]/g, "&quot;&quot;]"));
        }
        checked++; bytes += got[0].length;
        if (got[0] !== got[1] || count().failed) different.push([m, s, state]);
      }
      shown.hidden = false; shown.open = new Map(); metric = "cognitive"; scope = null;
      return JSON.stringify({ checked, bytes, different });
    },
  };
  // The measuring is done in Inter, so it has to be there first; nothing has used it yet.
  Promise.all([document.fonts.load("14px Inter"), document.fonts.load("600 14px Manrope")]).then(() => spike.say("ready", { fonts: document.fonts.check("14px Inter") }));
})();
