// The same shape with only the fields the drawing reads.
const file = (m) => ({
  identity: { sourceSetId: m.identity.sourceSetId, language: m.identity.language, path: m.identity.path, sid: m.identity.sid },
  layer: m.layer, app: m.app, declarationCount: m.declarationCount, roleCounts: m.roleCounts, excludedReason: m.excludedReason,
  metrics: m.declarationCount > 0 ? { cyclomatic: m.metrics.cyclomatic, cognitive: m.metrics.cognitive, maxNesting: m.metrics.maxNesting, maintainabilityIndex: m.metrics.maintainabilityIndex, halstead: { volume: m.metrics.halstead?.volume }, fanOut: m.metrics.fanOut } : null,
});
export default async function load(ctx) {
  const { payload: p } = await ctx.cli.run("trellis");
  return [{ ...p, modules: p.modules.map(file), references: { counts: p.references.counts, coverage: p.references.coverage, externalPackages: p.references.externalPackages.filter((x) => x.layer !== null) } }];
}
