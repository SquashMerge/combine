import { ok, ref } from "@combine/loader";

const TYPE = "combine/check@1";
const SOURCE = "github-pr-checks";
const SITE = "github.com";
const SCOPE = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\.\.[A-Za-z0-9._-]{1,98})$/;
const ZERO_TIME = "0001-01-01T00:00:00Z";

export default async function load(ctx) {
  const selected = selectionOf(ctx);
  if (selected === null) return ok(TYPE, []);
  const { scope, id } = selected;
  let data;
  try {
    data = await ctx.cli.run(SOURCE, { number: Number(id), repo: `${SITE}/${scope}` });
  } catch (error) {
    return sourceFailure(error);
  }
  const malformed = () => failed("source_failed", "gh pr checks returned unusable data.");
  if (!Array.isArray(data)) return malformed();
  if (data.length > 1000) return failed("source_failed", "gh pr checks returned more than 1000 checks.");

  const subject = { type: "pull_request", ref: ref("github", SITE, scope, id) };
  const records = [];
  for (const check of data) {
    if (!check || typeof check !== "object" || Array.isArray(check)) return malformed();
    const { name, state, link, startedAt, completedAt, bucket } = check;
    if (typeof name !== "string" || name === "" || typeof state !== "string" || state === "" ||
        typeof link !== "string" || typeof startedAt !== "string" || typeof completedAt !== "string") {
      return malformed();
    }
    const mapped = stateOf(bucket, state);
    if (mapped === null) return malformed();
    // The exporter has no provider ID. Identity is unique in this ordered export.
    const record = {
      ref: ref("github", SITE, scope, `pr-${id}-check-${records.length + 1}`),
      name,
      state: mapped,
      native_state: state,
      url: link || `https://${SITE}/${scope}/pull/${id}`,
      subject,
    };
    if (startedAt !== ZERO_TIME) record.started_at = startedAt;
    if (completedAt !== ZERO_TIME) record.finished_at = completedAt;
    records.push(record);
  }
  return ok(TYPE, records);
}

function stateOf(bucket, state) {
  switch (bucket) {
    case "pass": return "Passed";
    case "fail": return "Failed";
    case "cancel": return "Cancelled";
    case "skipping": return "Skipped";
    case "pending": return asciiEquals(state, "in_progress") ? "Running" : "Queued";
    default: return null;
  }
}

function selectionOf(ctx) {
  let state;
  try {
    state = ctx.state;
  } catch (error) {
    if (error instanceof TypeError && error.message.startsWith("ctx.state isn't available:")) {
      return null;
    }
    throw error;
  }
  const selected = state?.selected_pr;
  if (!selected || !asciiEquals(selected.backend, "github") || !asciiEquals(selected.site, SITE)) {
    return null;
  }
  const { scope, id } = selected;
  if (typeof scope !== "string" || !SCOPE.test(scope) ||
      typeof id !== "string" || !/^[1-9][0-9]{0,9}$/.test(id) || Number(id) > 2147483647) {
    return null;
  }
  return { scope: scope.toLowerCase(), id };
}

function asciiEquals(value, lower) {
  return typeof value === "string" && /^[A-Za-z._]+$/.test(value) && value.toLowerCase() === lower;
}

function sourceFailure(error) {
  if (!error || error.name !== "SourceError" || error.code === "not_approved") throw error;
  if (error.code === "source_timeout") return failed("source_timeout", "gh didn't answer in time");
  if (error.code === "rate_limited") return failed("rate_limited", "gh is waiting out its backoff");
  if (error.code === "source_failed" && error.message.endsWith("exited with status 4")) {
    return failed("auth_required", "gh isn't signed in to GitHub on this host: run gh auth login");
  }
  if (error.code === "source_failed") return failed("source_failed", error.message);
  return failed("source_failed", "gh couldn't fetch pull request checks");
}

function failed(code, message) {
  return ok(TYPE, [], { errors: [{ source: SOURCE, code, message }] });
}
