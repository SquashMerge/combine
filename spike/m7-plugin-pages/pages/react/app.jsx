import { useEffect, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
// The hook the design speaks of: all of it.
const follow = (target, kind) => (call) => { target.addEventListener(kind, call); return () => target.removeEventListener(kind, call); };
const useData = () => useSyncExternalStore(follow(combine, "data"), () => combine.data);
const useSelection = (key) => [useSyncExternalStore(follow(combine.selection, "change"), () => combine.selection.get(key)), (value) => combine.selection.set(key, value)];
let given = null, chosen = null;
combine.addEventListener("data", (e) => { given = { id: e.id, parseMs: e.parseMs, at: performance.now() }; });
combine.selection.addEventListener("change", (e) => { chosen = e.id; });
function App() {
  const data = useData(), [file, setFile] = useSelection("trellis.file");
  useEffect(() => {
    if (!data || !given) return;
    const g = given, drawMs = performance.now() - g.at; given = null;
    spike.painted().then(() => spike.say("drawn", { id: g.id, parseMs: g.parseMs, drawMs, nodes: document.querySelectorAll("#root *").length }));
  }, [data]);
  useEffect(() => {
    if (chosen === null) return;
    const id = chosen; chosen = null;
    spike.painted().then(() => spike.say("marked", { id, there: document.querySelector("[aria-pressed=true]")?.dataset.path === file }));
  }, [file]);
  if (!data) return <p>Waiting for data</p>;
  const files = data.value.files.filter((f) => f[6] > 0).sort((a, b) => (b[10] ?? 0) - (a[10] ?? 0)), most = files[0]?.[10] || 1;
  const listed = [...new Set([...(window.wanted ?? []).map((p) => files.find((f) => f[0] === p)).filter(Boolean), ...files])].slice(0, 300);
  return <main><p>{files.length} measured files</p>{listed.map((f) => <button className="bar" key={f[0]} data-path={f[0]} aria-pressed={f[0] === file} onClick={() => setFile(f[0]).catch(() => {})}><span>{f[0]}</span><i style={{ width: (300 * f[10]) / most }} />{f[10]}</button>)}</main>;
}
createRoot(document.getElementById("root")).render(<App />);
spike.say("ready");
window.trial = { files: () => [...document.querySelectorAll("[data-path]")].map((n) => { const r = n.getBoundingClientRect(); return { path: n.dataset.path, x: r.x + 30, y: r.y + r.height / 2 }; }) };
