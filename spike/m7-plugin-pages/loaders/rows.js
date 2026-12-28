// One short row a file; the page builds the objects again (pages/trellis/page.js, unpack). `sid` is left out: a path
// is unique in its source set, and the drawing only needs the four parts to be unique together.
export function rows(p) {
  const tables = { set: [], language: [], layer: [], app: [], excluded: [] }, seen = {};
  for (const name in tables) seen[name] = new Map();
  const at = (name, value) => {
    if (!seen[name].has(value)) { seen[name].set(value, tables[name].length); tables[name].push(value); }
    return seen[name].get(value);
  };
  const files = p.modules.map((m) => {
    const row = [m.identity.path, at("set", m.identity.sourceSetId), at("language", m.identity.language), at("layer", m.layer), at("app", m.app), at("excluded", m.excludedReason ?? null), m.declarationCount, m.roleCounts?.production ?? 0, m.roleCounts?.test ?? 0];
    const x = m.metrics;
    if (m.declarationCount > 0) row.push(x.cyclomatic, x.cognitive, x.maxNesting, x.maintainabilityIndex, x.halstead?.volume ?? null, x.fanOut);
    return row;
  });
  const { modules, references: r, partialFiles, ...rest } = p;
  return { ...rest, tables, files, edges: p.edges.map(({ key, ...edge }) => edge), rules: { counts: p.rules.counts, unassignedCount: p.rules.unassignedCount },
    references: { counts: r.counts, coverage: r.coverage, externalPackages: r.externalPackages.filter((x) => x.layer !== null) } };
}
export default async function load(ctx) {
  return [rows((await ctx.cli.run("trellis")).payload)];
}
