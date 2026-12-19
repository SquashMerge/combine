const TYPE = "m4-samples/samples@1";

function page(id, label, nextCursor) {
  return {
    type: TYPE,
    records: [{ id, label }],
    page: { next_cursor: nextCursor, truncated: false },
  };
}

export default async function load(ctx) {
  switch (ctx.page.cursor) {
    case null:
      return page("sample-a", "Amber sample", "second");
    case "second":
      return page("sample-b", "Cobalt sample", null);
    default:
      throw new Error("Unexpected sample cursor");
  }
}
