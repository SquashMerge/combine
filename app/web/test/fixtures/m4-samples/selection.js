const TYPE = "m4-samples/selection@1";

export default async function load(ctx) {
  const selected = ctx.state.selected_sample;
  return {
    type: TYPE,
    records: selected == null ? [] : [{ applied: `Applied selection: ${JSON.stringify(selected)}` }],
  };
}
