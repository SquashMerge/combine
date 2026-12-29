//! The built-in `@combine/loader` module: pure helpers a loader imports. It is JS source,
//! declared in each run's fresh context before the loader; this file names no JS engine.

/// The name a loader imports it by.
pub(super) const COMBINE_LOADER_NAME: &str = "@combine/loader";

/// `ok`, `ref`, `link` and `issueKeys`. For `combine/page@1`, `ok` takes the page's one value;
/// `undefined` with errors is no value. None reads a clock, a random source or anything outside its
/// arguments.
pub(super) const COMBINE_LOADER_SOURCE: &str = r#"const lower = (value) => String(value).toLowerCase();
const upper = (value) => String(value).toUpperCase();
const KEY_PREFIX = /^[A-Za-z][A-Za-z0-9_]{0,31}$/;
export function ok(type, records, options) {
  const failed = records === undefined && options && options.errors !== undefined;
  const value = failed ? [] : [records];
  const envelope = { type, records: type === "combine/page@1" ? value : records };
  if (options !== undefined && options !== null) {
    if (options.page !== undefined) envelope.page = options.page;
    if (options.as_of !== undefined) envelope.as_of = options.as_of;
    if (options.errors !== undefined) envelope.errors = options.errors;
    if (options.retry_in !== undefined) envelope.retry_secs = options.retry_in;
  }
  return envelope;
}
export function ref(backend, site, scope, id) {
  const b = lower(backend);
  let s = String(scope);
  let i = String(id);
  if (b === "github") {
    s = lower(s);
  } else if (b === "jira") {
    s = upper(s);
    i = upper(i);
  } else if (b === "linear") {
    const slash = s.indexOf("/");
    s = slash < 0 ? upper(s) : lower(s.slice(0, slash)) + "/" + upper(s.slice(slash + 1));
    i = upper(i);
  }
  return { backend: b, site: lower(site), scope: s, id: i };
}
export function link(rel, target) {
  const t = target === undefined || target === null ? {} : target;
  const out = { rel };
  if (t.type !== undefined) out.type = t.type;
  if (t.ref !== undefined) out.ref = t.ref;
  if (t.url !== undefined) out.url = t.url;
  out.label = t.label;
  if (t.state !== undefined) out.state = t.state;
  return out;
}
export function issueKeys(text, patterns) {
  const found = [];
  for (const pattern of patterns) {
    if (typeof pattern !== "string" || !KEY_PREFIX.test(pattern)) {
      throw new TypeError("issueKeys: each pattern is a key prefix such as PROJ");
    }
  }
  if (patterns.length === 0) return found;
  const keys = new RegExp("(?<![A-Za-z0-9])(" + patterns.join("|") + ")-([0-9]{1,9})(?![A-Za-z0-9])", "gi");
  for (const match of String(text).matchAll(keys)) {
    const key = match[1].toUpperCase() + "-" + match[2];
    if (!found.includes(key)) found.push(key);
  }
  return found;
}
"#;
