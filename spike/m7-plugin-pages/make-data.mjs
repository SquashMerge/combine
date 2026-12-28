// Made-up architecture answers with the fields of Trellis's real one, of any size:
//   node make-data.mjs <files> <out.json>
// No name, path or number comes from a real project. The same arguments give the same bytes.
import { writeFileSync } from "node:fs";
const files = Number(process.argv[2]), out = process.argv[3];
let seed = 554;
const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff), seed / 0x7fffffff);
const int = (n) => Math.floor(rnd() * n);
const hex = (n) => Array.from({ length: n }, () => int(16).toString(16)).join("");
const uuid = "12345678-1234-4123-8123-123456789abc", set = `source-set:v1:${uuid}`;
const small = files < 300;
const spec = small
  ? [["server", ["entry", "api", "services", "store"], "rust"], ["webapp", ["shell", "views", "client"], "javascript"]]
  : [["server", ["entry", "api", "services", "planning", "indexing", "store", "adapters", "fixtures"], "rust"], ["webapp", ["shell", "views", "drawing", "client", "webtests"], "javascript"], ["worker", ["jobs", "queue", "runtime"], "python"]];
const hidden = new Set(["fixtures", "webtests"]);
const layers = spec.flatMap(([app, names]) => names.map((name, order) => ({ app, apps: null, display: hidden.has(name) ? "hidden" : null, name, order: hidden.has(name) ? 0 : order, shared: false })));
layers.push({ app: null, apps: null, display: null, name: "common", order: null, shared: true });
const words = ["graph", "index", "layout", "query", "render", "session", "source", "token", "update", "window", "worker", "cache", "event", "route", "schema"];
const ext = { rust: "rs", javascript: "js", python: "py" };
const modules = [];
for (let i = 0; i < files; i++) {
  const layer = layers[int(layers.length)], [app, , language] = spec.find(([name]) => name === layer.app) ?? spec[0];
  const measured = !hidden.has(layer.name) && rnd() > (small ? 0.1 : 0.45), test = !measured && rnd() > 0.5;
  const cog = int(rnd() > 0.9 ? 60 : 18), n = 1 + int(30);
  const known = (value) => (measured ? value : null); // as Trellis: a file with no counted functions has no numbers
  modules.push({
    app: layer.app ?? app, contentHash: hex(64), declarationCount: measured ? n : 0,
    ...(hidden.has(layer.name) ? { excludedReason: layer.name === "fixtures" ? "fixture" : "hidden_layer" } : { excludedReason: null }),
    identity: { language, path: `${app}/src/${layer.name}/${words[int(15)]}_${words[int(15)]}/${words[int(15)]}_${i}.${ext[language]}`, sid: `sid:v1:${hex(32)}`, sourceSetId: set },
    layer: layer.name,
    metrics: { cognitive: measured ? cog : null, commentLines: int(90), cyclomatic: known(1 + int(20)), exits: { returns: int(5), throws: int(2) }, fanIn: { unavailable: "call resolution not yet produced (#40/#68)", value: null }, fanOut: known(int(30)),
      halstead: { N1: int(400), N2: int(400), difficulty: int(90) / 2, effort: int(90000) + 0.336666, estimatedBugs: int(1000) / 1000, length: int(800), n1: int(40), n2: int(90), vocabulary: int(130), volume: known(int(400000) / 100) },
      loc: int(300), maintainabilityIndex: known(20 + int(80000000) / 1e6), maxNesting: known(int(6)), parameters: int(8), sloc: int(200) },
    physicalLines: 10 + int(900), provenanceId: `native-proof:v1:${hex(64)}`, revisionId: `revision:v2:${hex(64)}`, roleCounts: { production: measured ? n : 0, test: test ? 1 + int(9) : 0 },
  });
}
const edges = [];
for (const a of layers) for (const b of layers) {
  if (a === b || (a.app !== b.app && !b.shared) || rnd() > 0.55) continue;
  const up = !b.shared && !a.shared && b.order < a.order;
  if (up && rnd() > 0.2) continue;
  const sites = 200 + int(6000), mapped = Math.floor(sites * 0.7);
  edges.push({ count: 1 + int(400), coverage: { complete: false, mappedSites: mapped, semanticSites: 0, sites, unresolvedSites: sites - mapped }, destinationLayer: b.name, evidenceTier: "syntax", excepted: false, exceptionReason: null, key: hex(64), role: "production", semanticSites: 0, sourceLayer: a.name, status: up ? "deviates" : "conforms" });
}
const pin = { indexGeneration: uuid, indexRevision: 1 }, counts = { comparable: 900, conforms: 700, deviates: 5, excepted: 0, unknown: 195 };
const rulesFile = { contentHash: hex(64), path: ".trellis/rules.toml", source: "checkout-config" };
const link = (client, clientLayer, serverLayer) => ({ client, counts: { callSites: 9, clientOnly: 1, confidence: { exact: 5, template: 2, unresolved: 1, wrapperInferred: 2 }, matchedRoutes: 8, serverOnly: 2 }, ends: [{ callSites: 9, clientLayer, routes: 8, serverLayer }], kind: "http", server: "server", wrappers: { callees: ["fetch"], prefix: { client: "/api/", server: "/api/" } } });
const packages = Array.from({ length: small ? 8 : 125 }, (_, i) => ({ ecosystem: "npm", evidence: [{ catalog: "declared-npm-roots:v1", entry: `made-up-${i}`, kind: "declaredDependency", manifest: "webapp/package.json", versionRequirement: "^1.0.0", section: "dependencies", hash: hex(64), document: { path: "webapp/package.json", sourceSetId: set } }], identity: { kind: "externalPackage", language: "javascript", package: `made-up-${i}`, sourceSetId: set, standardLibrary: false }, layer: null }));
const payload = { aggregate: "max",
  apps: spec.map(([name, , language]) => ({ counts, entries: [], fileCount: modules.filter((m) => m.app === name).length, kind: null, languages: [language], manifest: null, name, roots: [name], source: "override", unassignedFileCount: 0 })),
  edges, evidenceTier: "syntax", exceptionCount: 0, ...pin, interfaces: small ? [link("webapp", "client", "api")] : [link("webapp", "client", "api"), link("worker", "runtime", "api")],
  layers, metricsVersion: "metrics:v1", modules, noApp: { counts: { comparable: 0, conforms: 0, deviates: 0, excepted: 0, unknown: 0 }, unassignedFileCount: 0 }, partialFiles: [],
  references: { counts: { mappedSites: 900, scannedDocuments: files, semanticSites: 0, unresolvedSites: 90 }, coverage: layers.map((l) => ({ layer: l.name, mappedSites: 700, role: "production", semanticSites: 0, sites: 1000, unresolvedSites: 300 })), evidenceTier: "syntax", externalPackages: packages, ...pin, limitations: ["Made-up data."], partialFiles: [], referencesVersion: "references:v2", semanticComplete: false, semanticProducers: [] },
  role: "production", rules: { counts, ...pin, limitations: [], partialFiles: [], rulesFile, rulesVersion: "rules:v2", testCounts: counts, unassignedCount: 0 }, rulesFile, semanticComplete: false, state: "ready", workbench: true };
const text = JSON.stringify({ catchingUp: false, payload });
writeFileSync(out, text);
console.log(out, files, "files", text.length, "bytes");
