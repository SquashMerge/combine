// The answer as it is, only parsed.
export default async function load(ctx) {
  const answer = await ctx.cli.run("trellis");
  return [answer.payload];
}
