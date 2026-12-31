//! A loader worker: one QuickJS runtime under the caps, a fresh context per run, and the loop
//! that serves the runs the engine hands it in order. With engine.rs, one of the two files that
//! name the JS engine.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::convert::Coerced;
use rquickjs::function::Args;
use rquickjs::promise::PromiseState;
use rquickjs::{
    Array, Context, Ctx, Error, FromJs, Function, Module, Object, Promise, Runtime, Value,
};

use super::combine_loader::{COMBINE_LOADER_NAME, COMBINE_LOADER_SOURCE};
use super::engine::{JS_STACK_LIMIT, OOM_MARGIN};
use super::host_validator::HostValidator;
use super::loader_engine::{
    classify, failed, memory_limit_summary, time_limit_summary, Caught, Ending, LoaderLimits, Raw,
    Settled, Stage,
};
use crate::core::{
    classify_trigger_topic, on_answer, select_recent, OnAnswer, TriggerClass, PANEL_ERROR_TEXT_MAX,
    POINTER_MAX_BYTES, TOPIC_MAX_BYTES,
};
use crate::model::{cut_json, json_len, Checkout, EventCursor, SpaceId};
use crate::ports::{
    CliAnswer, CliCall, CliError, CliErrorCode, CliSources, CliValue, LoaderEmission,
    LoaderEmitError, LoaderEngineError, LoaderEvents, LoaderOutput, LoaderPreflight, LoaderRequest,
    LoaderRun, LoaderView, LoaderViewReceipt, LoaderViewVerdict, McpAccess, McpArguments, McpCall,
    McpFailure, McpSources, McpTool, RunErrorCode, RunFence, ScheduledLoaderRequest,
    ScheduledViewOutcome, StreamMode, StreamRefusal, StreamRequest, StreamSpec, Trace, TraceEntry,
    TraceKind, TraceOutcome, ViewCheck, ViewCheckError, ViewDiagnostic, WallClock,
    MCP_VALUE_MAX_BYTES, MCP_VALUE_MAX_DEPTH, RUN_MARGIN_MS, WINDOW_SECS_MAX, WINDOW_SECS_MIN,
};

const BINDER_SOURCE: &str = include_str!("vendor/binder.js");

/// Checks a View definition in a fresh context, with no loader installed.
pub struct QuickJsViewCheck {
    memory_limit: usize,
}

impl QuickJsViewCheck {
    pub fn new(memory_limit: usize) -> Self {
        Self { memory_limit }
    }

    fn with_context<T>(
        &self,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
        check: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<T>,
    ) -> Result<T, ViewCheckError> {
        let stopped = move || stop.load(Ordering::Relaxed) || expired();
        if stopped() {
            return Err(ViewCheckError::TimeLimit);
        }
        // QuickJS takes a zero heap limit to mean unlimited, not an unusable checker.
        if self.memory_limit == 0 {
            return Err(ViewCheckError::Unavailable);
        }
        let rt = match capped_runtime(self.memory_limit) {
            Ok(rt) => rt,
            Err(error) => {
                return Err(if stopped() {
                    ViewCheckError::TimeLimit
                } else {
                    checker_fault(None, error)
                });
            }
        };
        let interrupted = Arc::new(AtomicBool::new(false));
        rt.set_interrupt_handler(Some(Box::new({
            let interrupted = Arc::clone(&interrupted);
            let stopped = stopped.clone();
            move || {
                let hit = stopped();
                if hit {
                    interrupted.store(true, Ordering::Relaxed);
                }
                hit
            }
        })));
        let timed_out = || interrupted.load(Ordering::Relaxed) || stopped();
        let result = with_view_checker(&rt, self.memory_limit, timed_out, check);
        drop(rt);
        if timed_out() {
            Err(ViewCheckError::TimeLimit)
        } else {
            result
        }
    }
}

impl ViewCheck for QuickJsViewCheck {
    fn check(
        &self,
        view_json: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
        self.with_context(expired, stop, |ctx, binder| {
            validate_view(ctx, binder, view_json)?
                .iter::<Object>()
                .map(|error| {
                    let error = error?;
                    if error.get::<_, String>("at")? != "view" {
                        return Err(Error::new_from_js("diagnostic", "ViewDiagnostic"));
                    }
                    Ok(ViewDiagnostic {
                        pointer: error.get("pointer")?,
                        message: error.get("message")?,
                    })
                })
                .collect()
        })
    }
}

fn validate_view<'js>(
    ctx: &Ctx<'js>,
    binder: &Object<'js>,
    view_json: &str,
) -> rquickjs::Result<Array<'js>> {
    let validate: Function = binder.get("validateView")?;
    validate.call((ctx.json_parse(view_json)?,))
}

/// Runs trusted checker code in a clean realm. The caller owns the runtime's deadline and
/// interrupt handler. Only owned Rust data comes out; loader jobs are never run here.
fn with_view_checker<T>(
    rt: &Runtime,
    memory_limit: usize,
    stopped: impl Fn() -> bool,
    check: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<T>,
) -> Result<T, ViewCheckError> {
    if stopped() {
        return Err(ViewCheckError::TimeLimit);
    }
    if rt.is_job_pending() {
        return Err(ViewCheckError::Unavailable);
    }
    let result = (|| {
        let context = Context::full(rt).map_err(|error| checker_fault(None, error))?;
        let result = context.with(|ctx| {
            let checked = || {
                let mut options = EvalOptions::default();
                options.global = true;
                options.strict = true;
                ctx.eval_with_options::<(), _>(BINDER_SOURCE, options)?;
                let binder = ctx.globals().get("CombineBinder")?;
                check(&ctx, &binder)
            };
            checked().map_err(|error| checker_fault(Some(&ctx), error))
        });
        // Read occupancy while the realm still holds its allocations, and only on failure.
        if matches!(result, Err(ViewCheckError::Unavailable))
            && usize::try_from(rt.memory_usage().malloc_size)
                .unwrap_or(0)
                .saturating_add(OOM_MARGIN)
                >= memory_limit
        {
            Err(ViewCheckError::MemoryLimit)
        } else {
            result
        }
    })();
    let jobs_pending = rt.is_job_pending();
    // Native parsing, transfer and teardown may return late without being interrupted.
    if stopped() {
        Err(ViewCheckError::TimeLimit)
    } else if jobs_pending {
        Err(ViewCheckError::Unavailable)
    } else {
        result
    }
}

fn checker_fault(ctx: Option<&Ctx<'_>>, error: Error) -> ViewCheckError {
    let oom = match error {
        Error::Allocation => true,
        Error::Exception => ctx.is_some_and(|ctx| {
            let thrown = ctx.catch();
            thrown.is_null()
                || thrown
                    .as_object()
                    .and_then(|object| read::<String>(ctx, object, "message"))
                    .as_deref()
                    == Some("out of memory")
        }),
        _ => false,
    };
    if oom {
        ViewCheckError::MemoryLimit
    } else {
        ViewCheckError::Unavailable
    }
}

fn malformed_verdict() -> Error {
    Error::new_from_js("checker reply", "View verdict")
}

/// Binds the original admitted records and checks the bound inputs without exporting the tree.
fn check_result_view<'js>(
    ctx: &Ctx<'js>,
    binder: &Object<'js>,
    view_json: &str,
    text: &str,
    shape: LoaderPreflight,
    now_ms: u64,
) -> rquickjs::Result<Option<String>> {
    let original = ctx.json_parse(text)?;
    let records: Array = match shape {
        LoaderPreflight::BareArray => original.get()?,
        LoaderPreflight::EnvelopeRecords => original
            .as_object()
            .ok_or_else(malformed_verdict)?
            .get("records")?,
        LoaderPreflight::Refused => return Err(malformed_verdict()),
    };
    let inputs = Object::new(ctx.clone())?;
    inputs.set("now_ms", now_ms as f64)?;
    inputs.set("zone", 0)?;
    let bind: Function = binder.get("bindView")?;
    let reply: Object = bind.call((ctx.json_parse(view_json)?, records, inputs))?;
    if !reply.get::<_, bool>("ok")? {
        let errors: Array = reply.get("errors")?;
        if errors.len() != 1 {
            return Err(malformed_verdict());
        }
        let error: Object = errors.get(0)?;
        if error.get::<_, String>("at")? != "result" {
            return Err(malformed_verdict());
        }
        return view_summary("step 2: the result", " ", &error).map(Some);
    }
    let tree: Value = reply.get("tree")?;
    if !(tree.is_null() || tree.is_object()) {
        return Err(malformed_verdict());
    }
    let check: Function = binder.get("validateBoundInputs")?;
    let error: Value = check.call((tree,))?;
    if error.is_null() {
        return Ok(None);
    }
    let error = error.as_object().ok_or_else(malformed_verdict)?;
    view_summary("step 3: the bound view", ": ", error).map(Some)
}

fn view_summary(prefix: &str, separator: &str, error: &Object<'_>) -> rquickjs::Result<String> {
    let pointer: String = error.get("pointer")?;
    let message: String = error.get("message")?;
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return Err(malformed_verdict());
    }
    let mut summary = prefix.to_owned();
    let room = PANEL_ERROR_TEXT_MAX.saturating_sub(prefix.len() + " at ".len() + separator.len());
    let cap = POINTER_MAX_BYTES.min(room.saturating_sub(json_len(&message)));
    let mut used = 0;
    let mut end = 0;
    for segment in pointer.split('/').skip(1) {
        used += 1 + json_len(segment);
        if used > cap {
            break;
        }
        end += 1 + segment.len();
    }
    if end > 0 {
        summary.push_str(" at ");
        summary.push_str(&pointer[..end]);
    }
    summary.push_str(separator);
    summary.push_str(&message);
    Ok(cut_json(&summary, PANEL_ERROR_TEXT_MAX))
}

/// Evaluated in each fresh context before the loader, so it closes over the builtins it uses.
/// It gives `load` a `ctx` of a frozen copy of `params`, a frozen `cli`, whose `run` calls the
/// host function `cliHost(label, argsText)`, which answers the parsed value, the run's triggering `event` (deep-frozen, or `null`)
/// and a frozen `events`, whose `on` and `recent` call the host functions `eventsOn(topic)` and
/// `eventsRecent(topicsText, limit)`. `ctx.cli.stream` checks the shape of its arguments and
/// calls `streamHost(label, argsText, shapeOk)`, which answers JSON text. `ctx.mcp.call` passes
/// raw values to its host, which invokes the private normalizer only after checking authority.
/// A lines run has non-null `linesText`: it calls the loader's `onLines` with `ctx` and the
/// deep-frozen parsed lines. The limits in `events.recent` are `EVENTS_KEEP_DEFAULT`,
/// `EVENTS_KEEP_MAX` and `ON_EVENT_MAX`. The runner returns a private MCP denial identity check
/// and a promise of the loader's result as JSON text: `undefined` for no value, `null` when
/// writing it ran out of stack, `false` for anything else JSON can't hold. Scheduled loads also
/// get a deep-frozen selection snapshot as `ctx.state` and `ctx.selection`. `recordCheck` is the host
/// validator's function or `null`: when it isn't `null`, the runner calls it once with the text
/// `JSON.stringify` gave, and answers that same text. `pageText` is the JSON of
/// `{ cursor }` for a `load` run of a paged panel, or `null`: the runner deep-freezes it as
/// `ctx.page`, and without it reading `ctx.page` throws. `ctx.check(result)` calls `resultCheck`,
/// which answers what the same validator finds wrong with that text, or `null`.
///
/// It first replaces the builtins whose native code QuickJS can't interrupt and that a loader
/// can do without: `normalize` throws, and `localeCompare` compares code points in JS, which the
/// time limit stops, rather than normalizing both strings first.
const RUNNER_SOURCE: &str = r#"(function () {
  "use strict";
  const { parse, stringify } = JSON;
  const { freeze, keys, defineProperty, create, getPrototypeOf, setPrototypeOf, is,
          getOwnPropertyDescriptor } = Object;
  const { apply, get, ownKeys } = Reflect;
  const then = Promise.prototype.then;
  const resolve = Promise.resolve.bind(Promise);
  const ProxyOf = Proxy;
  const Type = TypeError;
  const Internal = InternalError;
  const Range = RangeError;
  const Text = String;
  const codePointAt = String.prototype.codePointAt;
  const hasOwn = Object.prototype.hasOwnProperty;
  function replace(owner, name, value) {
    defineProperty(owner, name, { value, writable: true, enumerable: false, configurable: true });
  }
  replace(String.prototype, "normalize", function normalize() {
    throw new Type("String.prototype.normalize isn't available to loaders: the time limit can't stop it");
  });
  replace(String.prototype, "localeCompare", function localeCompare(that) {
    if (this === null || this === undefined) {
      throw new Type("String.prototype.localeCompare called on null or undefined");
    }
    const a = Text(this);
    const b = Text(that);
    let i = 0;
    let j = 0;
    while (i < a.length && j < b.length) {
      const x = apply(codePointAt, a, [i]);
      const y = apply(codePointAt, b, [j]);
      if (x !== y) return x < y ? -1 : 1;
      i += x > 0xffff ? 2 : 1;
      j += y > 0xffff ? 2 : 1;
    }
    const left = a.length - i;
    const right = b.length - j;
    return left === right ? 0 : left < right ? -1 : 1;
  });
  const ErrorOf = Error;
  const isArray = Array.isArray;
  const ABSENT = freeze({ files: true, terminal: true, state: true, lib: true, page: true });
  const { isInteger, isFinite } = Number;
  const objectProto = Object.prototype;
  const arrayProto = Array.prototype;
  const mcpDenials = new WeakSet();
  const noteMcpDenial = WeakSet.prototype.add.bind(mcpDenials);
  const isMcpDenial = WeakSet.prototype.has.bind(mcpDenials);
  function deepFreeze(value) {
    if (value !== null && typeof value === "object") {
      const names = keys(value);
      for (let i = 0; i < names.length; i += 1) deepFreeze(value[names[i]]);
      freeze(value);
    }
    return value;
  }
  const BAD_ARGS = "ctx.cli.run takes a label string and an args object of the source's slots (omit args for a source with none)";
  function sourceError(code, message) {
    const error = new ErrorOf(message);
    defineProperty(error, "name", { value: "SourceError", writable: true, enumerable: false, configurable: true });
    defineProperty(error, "code", { value: code, writable: true, enumerable: false, configurable: true });
    return error;
  }
  const BAD_STREAM = "ctx.cli.stream takes a label string and an args object of the source's slots (omit args for a source with none)";
  function cliOf(cliHost, streamHost) {
    return freeze({
      stream: function stream(label, args, options) {
        let shapeOk = typeof label === "string";
        let argsText = "";
        if (shapeOk && args !== undefined) {
          if (args === null || typeof args !== "object" || isArray(args)) {
            shapeOk = false;
          } else {
            try {
              argsText = stringify(args);
            } catch (error) {
              if (error instanceof Internal && error.message === "out of memory") throw error;
              shapeOk = false;
            }
            if (typeof argsText !== "string") shapeOk = false;
          }
        }
        let optionsText = "";
        if (options !== undefined) {
          try {
            optionsText = stringify(options);
          } catch (error) {
            if (error instanceof Internal && error.message === "out of memory") throw error;
          }
          if (typeof optionsText !== "string" || optionsText === "") optionsText = "null";
        }
        const answer = parse(streamHost(shapeOk ? label : "", shapeOk ? argsText : "", shapeOk, optionsText));
        if (answer.ok) return undefined;
        if (answer.type) throw new Type(answer.message);
        throw sourceError(answer.code, answer.message);
      },
      run: async function run(label, args) {
        if (typeof label !== "string") throw sourceError("bad_args", BAD_ARGS);
        let argsText = "";
        if (args !== undefined) {
          if (args === null || typeof args !== "object" || isArray(args)) throw sourceError("bad_args", BAD_ARGS);
          try {
            argsText = stringify(args);
          } catch (error) {
            if (error instanceof Internal && error.message === "out of memory") throw error;
            throw sourceError("bad_args", BAD_ARGS);
          }
          if (typeof argsText !== "string") throw sourceError("bad_args", BAD_ARGS);
        }
        const answer = cliHost(label, argsText);
        if (answer.ok) return answer.kind === "json" ? answer.value : { text: answer.text };
        throw sourceError(answer.code, answer.message);
      },
    });
  }
  // MCP and emit share the same descriptor walk. The reported prototype gates the shape,
  // not the object brand, and Proxy reflection runs under the loader's own limits.
  // Only the detached copy is stringified. Event mode distinguishes budget refusal (null)
  // from invalid data (undefined); MCP keeps its existing single refusal.
  function copyJsonArgs(args, maxBytes, maxDepth, event) {
    const invalid = {};
    const tooLarge = {};
    let remaining = maxBytes;
    function charge(count) {
      remaining -= count;
      if (remaining < 0) throw tooLarge;
    }
    function string(value) {
      charge(value.length);
      if (event) {
        for (let i = 0; i < value.length; i += 1) {
          const cp = apply(codePointAt, value, [i]);
          if (cp > 0xffff) i += 1;
          else if (cp >= 0xd800 && cp <= 0xdfff) throw invalid;
        }
      }
      return value;
    }
    function copy(value, depth, parent) {
      charge(1);
      if (value === null || typeof value === "boolean") return value;
      if (typeof value === "string") return string(value);
      if (typeof value === "number" && isFinite(value) && !(event && is(value, -0))) return value;
      if (typeof value !== "object" || depth > maxDepth) throw invalid;
      let ancestors;
      if (event) {
        for (let node = parent; node; node = node.parent) {
          if (node.value === value) throw invalid;
        }
        ancestors = { value, parent };
      }
      const array = isArray(value);
      const proto = getPrototypeOf(value);
      if (proto !== null && proto !== (array ? arrayProto : objectProto)) throw invalid;
      const names = ownKeys(value);
      if (event && names.length > remaining + (array ? 1 : 0)) throw tooLarge;
      const result = array ? setPrototypeOf([], null) : create(null);
      function field(name) {
        const entry = getOwnPropertyDescriptor(value, name);
        if (!entry || !entry.enumerable || !apply(hasOwn, entry, ["value"])) throw invalid;
        return copy(entry.value, depth + 1, ancestors);
      }
      if (array) {
        const size = getOwnPropertyDescriptor(value, "length");
        if (event && (!size || !apply(hasOwn, size, ["value"]))) throw invalid;
        const length = size.value;
        if (!isInteger(length) || length < 0 || names.length !== length + 1) throw invalid;
        if (event) {
          for (let i = 0; i < names.length; i += 1) {
            const name = names[i];
            if (name === "length") continue;
            if (typeof name !== "string") throw invalid;
            const index = +name;
            if (!isInteger(index) || index < 0 || index >= length || Text(index) !== name) throw invalid;
          }
        }
        for (let i = 0; i < length; i += 1) result[i] = field(i);
      } else {
        for (let i = 0; i < names.length; i += 1) {
          const name = names[i];
          if (typeof name !== "string") throw invalid;
          string(name);
          result[name] = field(name);
        }
      }
      return result;
    }
    try {
      if (args === null || typeof args !== "object" || isArray(args)) return undefined;
      const text = stringify(copy(args, 1));
      return text.length <= maxBytes ? text : (event ? null : undefined);
    } catch (error) {
      if (event) return error === tooLarge ? null : undefined;
      let oom = false;
      try { oom = error instanceof Internal && error.message === "out of memory"; } catch {}
      if (oom) throw error;
      return undefined;
    }
  }
  function mcpArgs(args, maxBytes, maxDepth) {
    return copyJsonArgs(args, maxBytes, maxDepth, false);
  }
  function mcpOf(mcpHost) {
    return freeze({
      call: async function call(server, tool, args) {
        const answer = parse(mcpHost(server, tool, args, mcpArgs));
        if (answer.ok) return answer.value;
        const error = sourceError(answer.code, answer.message);
        if (answer.code === "not_approved") noteMcpDenial(error);
        throw error;
      },
    });
  }
  const BAD_ON = "ctx.events.on takes a declared topic and a handler function";
  const BAD_RECENT = "ctx.events.recent takes a list of 1 to 16 declared topics and an optional limit from 1 to 200";
  const UNDECLARED = "ctx.events takes only topics this panel's on_event declares, or ones they cover";
  function eventsError(code = "undeclared_topic", message = UNDECLARED) {
    const error = new ErrorOf(message);
    defineProperty(error, "name", { value: "EventsError", writable: true, enumerable: false, configurable: true });
    defineProperty(error, "code", { value: code, writable: true, enumerable: false, configurable: true });
    return error;
  }
  function eventsOf(event, eventsOn, eventsRecent, eventsEmit, emitDenial) {
    let copying = false;
    let reentered = false;
    function eventArgs(payload, maxBytes, maxDepth) {
      copying = true;
      reentered = false;
      try {
        const text = copyJsonArgs(payload, maxBytes, maxDepth, true);
        return reentered ? undefined : text;
      } finally {
        copying = false;
      }
    }
    return freeze({
      emit: async function emit(topic, payload) {
        if (emitDenial != null) throw eventsError(emitDenial, "ctx.events.emit: " + emitDenial);
        if (copying) {
          reentered = true;
          throw eventsError("invalid_payload", "ctx.events.emit cannot re-enter payload extraction");
        }
        if (typeof topic !== "string" || topic.length > 128) {
          throw eventsError("invalid_arguments", "ctx.events.emit takes a plugin topic string");
        }
        const answer = parse(eventsEmit(topic, payload, eventArgs));
        if (typeof answer === "string") throw eventsError(answer, "ctx.events.emit: " + answer);
        return answer;
      },
      on: function on(topic, handler) {
        if (typeof topic !== "string" || typeof handler !== "function") throw new Type(BAD_ON);
        const answer = eventsOn(topic);
        if (answer === "undeclared") throw eventsError();
        return answer === "match" ? handler(event) : undefined;
      },
      recent: function recent(topics, limit) {
        if (!isArray(topics) || topics.length < 1 || topics.length > 16) throw new Type(BAD_RECENT);
        const names = [];
        for (let i = 0; i < topics.length; i += 1) {
          if (typeof topics[i] !== "string") throw new Type(BAD_RECENT);
          names.push(topics[i]);
        }
        if (limit === undefined) limit = 50;
        if (!isInteger(limit) || limit < 1 || limit > 200) throw new Type(BAD_RECENT);
        const answer = eventsRecent(stringify(names), limit);
        if (typeof answer !== "string") throw eventsError();
        return deepFreeze(parse(answer));
      },
    });
  }
  function checkOf(resultCheck) {
    return freeze(function check(result) {
      const text = stringify(result);
      if (typeof text !== "string") return "the result can't be written as JSON";
      return resultCheck === null ? null : (resultCheck(text) ?? null);
    });
  }
  return function run(load, paramsText, eventText, cliHost, eventsOn, eventsRecent, streamHost, linesText, recordCheck, selectionText, pageText, mcpHost, eventsEmit, emitDenial, resultCheck) {
    const triggered = parse(eventText);
    let event = null;
    if (triggered !== null) {
      event = triggered.event;
      event.coalesced = triggered.coalesced;
      deepFreeze(event);
    }
    const members = { params: deepFreeze(parse(paramsText)), cli: cliOf(cliHost, streamHost), mcp: mcpOf(mcpHost), event, events: eventsOf(event, eventsOn, eventsRecent, eventsEmit, emitDenial), check: checkOf(resultCheck) };
    if (selectionText != null) {
      const selection = deepFreeze(parse(selectionText));
      members.state = selection.state;
      members.selection = freeze({ last: selection.last });
    }
    if (pageText != null) members.page = deepFreeze(parse(pageText));
    const ctx = new ProxyOf(freeze(members), {
      __proto__: null,
      get(target, key, receiver) {
        if (typeof key === "string" && apply(hasOwn, ABSENT, [key]) && !apply(hasOwn, target, [key])) {
          throw new Type("ctx." + key + " isn't available: in this release a loader's ctx has only params, cli, mcp, check, event and events");
        }
        return get(target, key, receiver);
      },
    });
    const lines = linesText === null ? null : deepFreeze(parse(linesText));
    const started = apply(then, resolve(undefined), [() => (lines === null ? load(ctx) : load(ctx, lines))]);
    const completed = apply(then, started, [(result) => {
      let text;
      try {
        text = stringify(result);
      } catch (error) {
        if (error instanceof Internal && error.message === "out of memory") throw error;
        if (error instanceof Range && error.message === "Maximum call stack size exceeded") return null;
        return false;
      }
      if (recordCheck !== null && typeof text === "string") recordCheck(text);
      return text;
    }]);
    return [completed, isMcpDenial];
  };
})()
"#;

struct LoaderRuntime {
    rt: Runtime,
    /// Nanoseconds after `origin` at which the running call is stopped; 0 means no deadline.
    deadline: Arc<AtomicU64>,
    origin: Instant,
    interrupted: Arc<AtomicBool>,
}

pub(super) struct IsolateState {
    limits: LoaderLimits,
    mcp: Option<McpHostSources>,
    runtime: Option<LoaderRuntime>,
    last_build_error: Option<String>,
    builds: u64,
    #[cfg(test)]
    leave_job_pending: bool,
}

#[derive(Clone)]
pub(super) struct McpHostSources {
    pub(super) mcp: Arc<dyn McpSources>,
    pub(super) runtime: tokio::runtime::Handle,
}

/// One run as the worker receives it: the loader and the space its CLI sources run in.
pub(super) struct WorkerRequest {
    pub(super) request: ScheduledLoaderRequest,
    pub(super) space: Option<SpaceId>,
    /// A scheduled run's fence, claimed as the worker starts the run.
    pub(super) fence: Option<RunFence>,
    /// The JSON text of the lines an `onLines` run maps; `None` for a `load` run.
    pub(super) lines: Option<String>,
}

/// Called on a worker between receiving a run and deciding to start it; tests pause there.
pub(super) type StartHook = Arc<dyn Fn() + Send + Sync>;

/// The supervisor samples the wall clock unless the worker already sampled it at terminal
/// output for a scheduled preflight.
pub(super) struct WorkerRun {
    pub(super) output: LoaderOutput,
    pub(super) trace: Trace,
    pub(super) stream: Option<StreamRequest>,
    pub(super) scheduled: Option<(u64, ScheduledViewOutcome)>,
}

pub(super) type WorkerOutput = Result<WorkerRun, LoaderEngineError>;

/// Runs on a loader worker thread with a runtime of its own: passes the output of each request
/// in `requests` to `answer`, in order, until the channel closes or `answer` returns false. A
/// given-up worker finds its requests closed once its stuck call returns, and ends; the engine
/// drops its late answer.
pub(super) fn work(
    limits: LoaderLimits,
    sources: &Arc<dyn CliSources>,
    mcp: Option<McpHostSources>,
    wall: &dyn WallClock,
    requests: &Receiver<WorkerRequest>,
    hook: Option<&StartHook>,
    mut answer: impl FnMut(WorkerOutput) -> bool,
) {
    let mut state = IsolateState {
        mcp,
        ..IsolateState::new(limits)
    };
    while let Ok(WorkerRequest {
        request,
        space,
        fence,
        lines,
    }) = requests.recv()
    {
        if let Some(hook) = hook {
            hook();
        }
        // A withdrawn run is answered without starting: claiming and cancelling race on the
        // fence's one atomic, so a cancel up to this moment wins and one after it loses.
        let output = if fence.as_ref().is_some_and(|fence| !fence.claim_start()) {
            Err(LoaderEngineError::Cancelled)
        } else {
            state.run_worker(
                &request.loader,
                sources,
                space,
                lines.as_deref(),
                request.view.map(|view| (view, wall)),
                request.emission,
            )
        };
        if !answer(output) {
            break;
        }
    }
}

fn capped_runtime(memory_limit: usize) -> rquickjs::Result<Runtime> {
    let rt = Runtime::new()?;
    rt.set_memory_limit(memory_limit);
    rt.set_max_stack_size(JS_STACK_LIMIT);
    Ok(rt)
}

fn build(limits: &LoaderLimits) -> Result<LoaderRuntime, String> {
    let rt = capped_runtime(limits.memory_limit)
        .map_err(|error| format!("cannot create the loader runtime: {error}"))?;
    let deadline = Arc::new(AtomicU64::new(0));
    let interrupted = Arc::new(AtomicBool::new(false));
    let origin = Instant::now();
    rt.set_interrupt_handler(Some(Box::new({
        let deadline = Arc::clone(&deadline);
        let interrupted = Arc::clone(&interrupted);
        move || {
            let due = deadline.load(Ordering::Relaxed);
            let elapsed = u64::try_from(origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let hit = due != 0 && elapsed >= due;
            if hit {
                interrupted.store(true, Ordering::Relaxed);
            }
            hit
        }
    })));
    Ok(LoaderRuntime {
        rt,
        deadline,
        origin,
        interrupted,
    })
}

/// A test-only global, `__nativeStall()`, that blocks in native code without ever calling the
/// interrupt handler, as QuickJS's uninterruptible builtins do, until a test opens the gate.
#[cfg(test)]
pub(super) mod native_stall {
    use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

    /// Whether the gate is open, and how many calls have reached it since it was closed.
    static GATE: Mutex<(bool, usize)> = Mutex::new((true, 0));
    static CHANGED: Condvar = Condvar::new();

    fn gate() -> MutexGuard<'static, (bool, usize)> {
        GATE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Closes the gate: calls block until it opens.
    pub(in super::super) fn close() {
        *gate() = (false, 0);
        CHANGED.notify_all();
    }

    pub(in super::super) fn open() {
        gate().0 = true;
        CHANGED.notify_all();
    }

    /// Waits until `calls` calls have reached the closed gate.
    pub(in super::super) fn wait_for(calls: usize) {
        let mut state = gate();
        while state.1 < calls {
            state = CHANGED.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// How many calls have reached the gate since it was closed.
    pub(in super::super) fn calls() -> usize {
        gate().1
    }

    pub(super) fn wait() {
        let mut state = gate();
        state.1 += 1;
        CHANGED.notify_all();
        while !state.0 {
            state = CHANGED.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// A property read as `Option<T>`: undefined, null, a value of another type and a read that
/// throws (cleared here) all give `None`.
fn read<'js, T: FromJs<'js>>(ctx: &Ctx<'js>, object: &Object<'js>, key: &str) -> Option<T> {
    match object.get::<_, Option<T>>(key) {
        Ok(value) => value,
        Err(Error::Exception) => {
            let _ = ctx.catch();
            None
        }
        Err(_) => None,
    }
}

/// Reads what was thrown, inside the deadline: getters run loader code. An Error object gives
/// its `message`, `name` and the first `loader.js` line of its `stack`; another object gives its
/// `message` property and is never itself coerced, so its own `toString` is never called;
/// anything else is coerced to a string.
fn thrown_from<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Caught {
    let mut caught = Caught {
        thrown_null: value.is_null(),
        ..Caught::default()
    };
    match value.as_object() {
        Some(object) => {
            caught.message = read::<Coerced<String>>(ctx, object, "message").map(|text| text.0);
            if object.is_error() {
                caught.name = read::<String>(ctx, object, "name");
                if caught.name.as_deref() == Some("SourceError") {
                    caught.source_code = read::<String>(ctx, object, "code");
                }
                caught.frame = read::<String>(ctx, object, "stack").and_then(|stack| {
                    stack
                        .lines()
                        .find(|line| line.contains("loader.js"))
                        .map(|line| line.trim().to_owned())
                });
            }
        }
        None => match value.get::<Coerced<String>>() {
            Ok(text) => caught.message = Some(text.0),
            Err(Error::Exception) => {
                let _ = ctx.catch();
            }
            Err(_) => {}
        },
    }
    caught
}

fn caught_from(ctx: &Ctx<'_>, error: Error) -> Caught {
    match error {
        Error::Exception => thrown_from(ctx, ctx.catch()),
        other => Caught {
            message: Some(other.to_string()),
            ..Caught::default()
        },
    }
}

/// The runner's `cliHost`. The answer's text is parsed from Rust's memory: as a JS string it
/// would take up to five times its size in the loader's heap beside the parsed value.
fn run_host<F>(
    call: F,
) -> impl for<'js> Fn(Ctx<'js>, String, String) -> rquickjs::Result<Value<'js>>
where
    F: Fn(String, String) -> String,
{
    move |ctx, label, args| ctx.json_parse(call(label, args))
}

/// Runs every pending promise job, new ones included, until none is left. Nothing here waits:
/// with no timers or I/O, a promise that is still pending when the queue is empty never settles.
fn pump<'js>(ctx: &Ctx<'js>, first_job_error: &mut Option<Value<'js>>) {
    while let Err(error) = ctx.drain_jobs() {
        // rquickjs stops a drain at the first failing job and retains its exception in
        // the runtime. Save the first exception before later jobs can evict it.
        first_job_error.get_or_insert_with(|| {
            error
                .into_value(ctx)
                .unwrap_or_else(|_| Value::new_undefined(ctx.clone()))
        });
    }
}

fn rejection<'js>(
    ctx: &Ctx<'js>,
    promise: &Promise<'js>,
    is_mcp_denial: Option<&Function<'js>>,
) -> Caught {
    match promise.result::<Value>() {
        Some(Err(Error::Exception)) => {
            let thrown = ctx.catch();
            if is_mcp_denial
                .is_some_and(|check| matches!(check.call::<_, bool>((thrown.clone(),)), Ok(true)))
            {
                Caught {
                    name: Some("SourceError".to_owned()),
                    message: Some(McpFailure::NotApproved.summary().to_owned()),
                    mcp_denial: true,
                    ..Caught::default()
                }
            } else {
                thrown_from(ctx, thrown)
            }
        }
        Some(Err(error)) => caught_from(ctx, error),
        _ => Caught::default(),
    }
}

/// What a resolved promise holds: its JSON text, nothing, the runner's mark for a result too
/// deep to write, or something that is not JSON.
fn settled<'js>(ctx: &Ctx<'js>, promise: &Promise<'js>) -> Raw {
    match promise.result::<Value>() {
        Some(Ok(value)) if value.is_undefined() => Raw::Settled(Settled::Undefined),
        Some(Ok(value)) if value.is_null() => Raw::Settled(Settled::TooDeep),
        Some(Ok(value)) => match value.as_string().map(|text| text.to_string()) {
            Some(Ok(text)) => Raw::Settled(Settled::Text(text)),
            Some(Err(Error::Exception)) => {
                let _ = ctx.catch();
                Raw::Settled(Settled::Other)
            }
            _ => Raw::Settled(Settled::Other),
        },
        _ => Raw::Settled(Settled::Other),
    }
}

/// What a run's host calls left behind.
#[derive(Default)]
struct HostRecord {
    trace: Trace,
    /// The host refused a call as `not_approved`: only then does a thrown `SourceError` with
    /// that code count as the host's own.
    cli_refused_not_approved: bool,
    /// Whether `ctx.cli.stream` was called: it may be once per run.
    stream_called: bool,
    /// The stream entry `ctx.cli.stream` resolved.
    stream: Option<StreamSpec>,
    /// The `window_secs` it was given.
    window_secs: Option<u32>,
    /// Whether the module exports an `onLines` function.
    on_lines: bool,
}

/// The host side of the loader's source calls.
struct SourceHost {
    sources: Arc<dyn CliSources>,
    space: Option<SpaceId>,
    checkout: Option<Arc<Checkout>>,
    /// The labels the run may call; `None` filters nothing.
    allowed: Option<Arc<BTreeSet<String>>>,
    mcp: Option<McpHostSources>,
    mcp_access: McpAccess,
    /// The run's deadline, in nanoseconds after `origin`.
    due: u64,
    origin: Instant,
    /// What the run may call `ctx.cli.stream` for.
    stream_mode: StreamMode,
    record: Rc<RefCell<HostRecord>>,
}

const STREAM_UNAVAILABLE: &str =
    "ctx.cli.stream is available only in load, in a plugin panel whose type produces combine/log@1, or combine/series@1 or combine/row@1 without paging, kind and selection";
const STREAM_ONCE: &str = "ctx.cli.stream can be called once per run";
const STREAM_NO_ON_LINES: &str =
    "ctx.cli.stream needs an exported onLines(ctx, lines) in a chart or a table";
const STREAM_BAD_OPTIONS: &str =
    "ctx.cli.stream's third argument is { window_secs }, a whole number from 10 to 86400, and only for a combine/series@1 chart with x_axis time";
const STREAM_BAD_ARGS: &str = "ctx.cli.stream takes a label string and an args object of the source's slots (omit args for a source with none)";

/// The third argument of `ctx.cli.stream`, as JSON text; empty when it was left out.
fn stream_window(options: &str, mode: StreamMode) -> Result<Option<u32>, ()> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Options {
        window_secs: Option<u32>,
    }
    if options.is_empty() || mode == StreamMode::Log {
        return Ok(None);
    }
    if mode != StreamMode::Points || !options.starts_with('{') {
        return Err(());
    }
    let Options { window_secs } = serde_json::from_str(options).map_err(|_| ())?;
    if window_secs.is_some_and(|secs| !(WINDOW_SECS_MIN..=WINDOW_SECS_MAX).contains(&secs)) {
        return Err(());
    }
    Ok(window_secs)
}

impl SourceHost {
    /// Answers `ctx.cli.stream(label, …)` as JSON text: `{"ok":true}`, `{"ok":false,
    /// "type":true,"message":..}` for a `TypeError`, or `{"ok":false,"code":..,"message":..}`
    /// for a `SourceError`. The call checks only and starts nothing.
    fn stream(&self, label: &str, args: &str, shape_ok: bool, options: &str) -> String {
        fn type_error(message: &str) -> String {
            format!(
                r#"{{"ok":false,"type":true,"message":{}}}"#,
                json_string(message)
            )
        }
        fn source_error(code: CliErrorCode, message: &str) -> String {
            format!(
                r#"{{"ok":false,"code":"{}","message":{}}}"#,
                code.as_str(),
                json_string(message)
            )
        }
        if self.stream_mode == StreamMode::Off {
            return type_error(STREAM_UNAVAILABLE);
        }
        let mut record = self.record.borrow_mut();
        if std::mem::replace(&mut record.stream_called, true) {
            return type_error(STREAM_ONCE);
        }
        if self.stream_mode != StreamMode::Log && !record.on_lines {
            return type_error(STREAM_NO_ON_LINES);
        }
        let Ok(window_secs) = stream_window(options, self.stream_mode) else {
            return type_error(STREAM_BAD_OPTIONS);
        };
        if !shape_ok {
            return source_error(CliErrorCode::BadArgs, STREAM_BAD_ARGS);
        }
        let refusal = if self
            .allowed
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(label))
        {
            Some(StreamRefusal::NotApproved)
        } else {
            match self.sources.check_stream(label, args) {
                Ok(spec) => {
                    record
                        .trace
                        .record(TraceEntry::cli(label, TraceOutcome::Ok));
                    record.stream = Some(spec);
                    record.window_secs = window_secs;
                    return r#"{"ok":true}"#.to_owned();
                }
                Err(refusal) => Some(refusal),
            }
        };
        let entry = match refusal {
            Some(StreamRefusal::BadArgs) => TraceEntry::cli(label, TraceOutcome::Denied),
            _ => TraceEntry::denied(TraceKind::Cli),
        };
        record.trace.record(entry);
        match refusal {
            Some(StreamRefusal::BadArgs) => source_error(CliErrorCode::BadArgs, STREAM_BAD_ARGS),
            _ => {
                record.cli_refused_not_approved = true;
                let message = CliAnswer::denied()
                    .result
                    .err()
                    .map_or_else(String::new, |error| error.message);
                source_error(CliErrorCode::NotApproved, &message)
            }
        }
    }

    /// Runs one call and answers the JSON text the runner reads: `{"ok":true,"kind":"text",
    /// "text":..}`, `{"ok":true,"kind":"json","value":..}` or `{"ok":false,"code":..,
    /// "message":..}`. The call waits no longer than the run has left less the margin.
    fn call(&self, label: String, args: String) -> String {
        let used = u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let left_ms = self.due.saturating_sub(used) / 1_000_000;
        let answer = if self
            .allowed
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&label))
        {
            CliAnswer::denied()
        } else {
            self.sources.run(CliCall {
                space: self.space.clone(),
                checkout: self.checkout.clone(),
                label,
                args: (!args.is_empty()).then_some(args),
                budget_ms: left_ms.saturating_sub(RUN_MARGIN_MS),
            })
        };
        let mut record = self.record.borrow_mut();
        record.trace.record(answer.trace);
        if let Some(fetched) = answer.fetched_unix_ms {
            record.trace.note_fetch(fetched);
        }
        match answer.result {
            Ok(CliValue::Text(text)) => format!(
                r#"{{"ok":true,"kind":"text","text":{}}}"#,
                json_string(&text)
            ),
            Ok(CliValue::Json(value)) => format!(r#"{{"ok":true,"kind":"json","value":{value}}}"#),
            Err(CliError { code, message, .. }) => {
                record.cli_refused_not_approved |= code == CliErrorCode::NotApproved;
                format!(
                    r#"{{"ok":false,"code":"{}","message":{}}}"#,
                    code.as_str(),
                    json_string(&message)
                )
            }
        }
    }

    fn mcp_failure(&self, error: McpFailure, label: &str) -> String {
        let entry = match error {
            McpFailure::NotApproved => TraceEntry::denied(TraceKind::Mcp),
            _ => TraceEntry {
                kind: TraceKind::Mcp,
                label: label.to_owned(),
                outcome: match error {
                    McpFailure::Timeout => TraceOutcome::Timeout,
                    McpFailure::Cancelled => TraceOutcome::Cancelled,
                    _ => TraceOutcome::Failed,
                },
            },
        };
        self.record.borrow_mut().trace.record(entry);
        format!(
            r#"{{"ok":false,"code":"{}","message":{}}}"#,
            error.code(),
            json_string(error.summary())
        )
    }

    fn call_mcp<'js>(
        &self,
        server: Value<'js>,
        tool: Value<'js>,
        args: Value<'js>,
        normalize: Function<'js>,
    ) -> rquickjs::Result<String> {
        let entered_at = Instant::now();
        let (McpAccess::Declared(declared), Some(sources), Some(space)) =
            (&self.mcp_access, &self.mcp, &self.space)
        else {
            return Ok(self.mcp_failure(McpFailure::NotApproved, ""));
        };
        let checked_tool = || {
            let server = server.as_string()?.to_string().ok()?;
            let tool = tool.as_string()?.to_string().ok()?;
            McpTool::new(&server, &tool).ok()
        };
        let Some(tool) = checked_tool() else {
            return Ok(self.mcp_failure(McpFailure::BadArgs, "invalid MCP call"));
        };
        let label = format!("{}/{}", tool.server(), tool.tool());
        if !declared.iter().any(|entry| entry == &label) {
            return Ok(self.mcp_failure(McpFailure::NotApproved, ""));
        }
        let approved = match sources.mcp.approve(&tool) {
            Ok(approved) => approved,
            Err(error) => return Ok(self.mcp_failure(error, &label)),
        };
        let normalized: Option<String> =
            normalize.call((args, MCP_VALUE_MAX_BYTES, MCP_VALUE_MAX_DEPTH))?;
        let Some(arguments) = normalized
            .filter(|text| text.len() <= MCP_VALUE_MAX_BYTES)
            .and_then(|text| serde_json::from_str(&text).ok())
            .and_then(|value| McpArguments::new(value).ok())
        else {
            return Ok(self.mcp_failure(McpFailure::BadArgs, &label));
        };
        // The broker counts the call's time from when it entered the host, and stops before
        // the run's own end; both go over as millisecond budgets, as a CLI call's does.
        let spent_ms = u64::try_from(entered_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let used = u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let loader_left_ms = self.due.saturating_sub(used) / 1_000_000;
        match sources.runtime.block_on(sources.mcp.call(McpCall {
            space: space.clone(),
            approved,
            arguments,
            spent_ms,
            loader_left_ms,
        })) {
            Ok(answer) => {
                let mut record = self.record.borrow_mut();
                record.trace.note_fetch(answer.fetched_unix_ms);
                record.trace.record(TraceEntry {
                    kind: TraceKind::Mcp,
                    label,
                    outcome: answer.outcome,
                });
                Ok(format!(r#"{{"ok":true,"value":{}}}"#, answer.value))
            }
            Err(error) => Ok(self.mcp_failure(error, &label)),
        }
    }
}

const EMIT_BYTES: usize = 16_384;
const EMIT_DEPTH: usize = 32;
const EMIT_ATTEMPTS: u8 = 16;

/// The run's read snapshot and, for scheduled loads only, its emission capability.
struct EventsHost {
    events: LoaderEvents,
    emission: Option<LoaderEmission>,
    attempts: Cell<u8>,
    deadline: Instant,
    /// The run's record, where each `recent` call leaves its trace entries.
    record: Rc<RefCell<HostRecord>>,
}

impl EventsHost {
    fn emit_denial(&self) -> Option<LoaderEmitError> {
        match self.emission {
            None => Some(LoaderEmitError::NotApproved),
            Some(LoaderEmission::ClientDependent) => Some(LoaderEmitError::ClientDependent),
            Some(LoaderEmission::Shared(_)) => None,
        }
    }

    fn emit<'js>(
        &self,
        topic: rquickjs::String<'js>,
        payload: Value<'js>,
        copy: Function<'js>,
    ) -> rquickjs::Result<String> {
        let answer = match &self.emission {
            Some(LoaderEmission::Shared(send)) => match topic.to_string() {
                Ok(topic) => self
                    .emit_args(topic, payload, copy)?
                    .and_then(|(topic, text)| {
                        let deadline = self.deadline;
                        let remaining =
                            Arc::new(move || deadline.saturating_duration_since(Instant::now()));
                        send(topic, text, remaining)
                    }),
                Err(_) => Err(LoaderEmitError::InvalidArguments),
            },
            _ => Err(self.emit_denial().unwrap_or(LoaderEmitError::NotApproved)),
        };
        Ok(match answer {
            Ok(EventCursor { epoch, seq }) => {
                serde_json::json!({ "epoch": epoch, "seq": seq }).to_string()
            }
            Err(error) => json_string(error.code()),
        })
    }

    fn emit_args<'js>(
        &self,
        topic: String,
        payload: Value<'js>,
        copy: Function<'js>,
    ) -> rquickjs::Result<Result<(String, String), LoaderEmitError>> {
        use LoaderEmitError::*;
        if topic.len() > TOPIC_MAX_BYTES
            || topic.contains('*')
            || classify_trigger_topic(&topic) != Some(TriggerClass::Plugin)
        {
            return Ok(Err(InvalidArguments));
        }
        let detached: Value = copy.call((payload, EMIT_BYTES, EMIT_DEPTH))?;
        if detached.is_null() {
            return Ok(Err(PayloadTooLarge));
        }
        let Some(text) = detached.as_string() else {
            return Ok(Err(InvalidPayload));
        };
        let text = text.to_string()?;
        if text.len() > EMIT_BYTES {
            return Ok(Err(PayloadTooLarge));
        }
        let attempts = self.attempts.get();
        if attempts >= EMIT_ATTEMPTS {
            return Ok(Err(RateLimited));
        }
        self.attempts.set(attempts + 1);
        Ok(Ok((topic, text)))
    }

    /// `ctx.event`'s text for the runner: `null`, or `{"coalesced":..,"event":<envelope>}`.
    fn event_text(&self) -> String {
        match &self.events.trigger {
            Some(trigger) => format!(
                r#"{{"coalesced":{},"event":{}}}"#,
                trigger.coalesced, trigger.envelope
            ),
            None => "null".to_owned(),
        }
    }

    /// Answers `ctx.events.on(topic, …)`: `undeclared`, `match` or `no_match`.
    fn on(&self, topic: &str) -> &'static str {
        match on_answer(&self.events, topic) {
            OnAnswer::Undeclared => "undeclared",
            OnAnswer::Match => "match",
            OnAnswer::NoMatch => "no_match",
        }
    }

    /// Answers `ctx.events.recent(topics, limit)`: the JSON array of the matching envelopes, or
    /// `None` when a topic isn't covered by a declared one. Each topic leaves a trace entry
    /// labelled with the declared topic that covers it.
    fn recent(&self, topics: &str, limit: usize) -> Option<String> {
        let topics: Vec<String> = serde_json::from_str(topics).ok()?;
        let (picked, labels) = select_recent(&self.events, &topics, limit).ok()?;
        let mut record = self.record.borrow_mut();
        for label in &labels {
            record.trace.record(TraceEntry::event(label));
        }
        let mut text = String::from("[");
        for (index, envelope) in picked.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(envelope);
        }
        text.push(']');
        Some(text)
    }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

/// All the JS work of one run, inside the deadline. Setup evaluates the runner and declares
/// `@combine/loader`; Compile declares the loader, which resolves its static imports; Load
/// evaluates its top level; Run calls `load(ctx)`.
fn run_in<'js>(
    ctx: &Ctx<'js>,
    request: &LoaderRequest,
    host: SourceHost,
    events: EventsHost,
    lines: Option<&str>,
    validator: Option<Rc<HostValidator>>,
    first_job_error: &mut Option<Value<'js>>,
) -> Raw {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = true;
    let runner: Function = match ctx.eval_with_options(RUNNER_SOURCE, options) {
        Ok(runner) => runner,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let host = Rc::new(host);
    let cli = match Function::new(ctx.clone(), {
        let host = Rc::clone(&host);
        run_host(move |label, args| host.call(label, args))
    }) {
        Ok(cli) => cli,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let stream = match Function::new(ctx.clone(), {
        let host = Rc::clone(&host);
        move |label: String, args: String, shape_ok: bool, options: String| -> String {
            host.stream(&label, &args, shape_ok, &options)
        }
    }) {
        Ok(stream) => stream,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let mcp = match Function::new(ctx.clone(), {
        let host = Rc::clone(&host);
        move |server, tool, args, normalize| host.call_mcp(server, tool, args, normalize)
    }) {
        Ok(mcp) => mcp,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let events = Rc::new(events);
    let event_text = events.event_text();
    let emit_denial = events.emit_denial().map(LoaderEmitError::code);
    let emit = match Function::new(ctx.clone(), {
        let events = Rc::clone(&events);
        move |topic, payload, copy| events.emit(topic, payload, copy)
    }) {
        Ok(emit) => emit,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let on = match Function::new(ctx.clone(), {
        let events = Rc::clone(&events);
        move |topic: String| -> &'static str { events.on(&topic) }
    }) {
        Ok(on) => on,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let recent = match Function::new(ctx.clone(), {
        let events = Rc::clone(&events);
        move |topics: String, limit: usize| -> Option<String> { events.recent(&topics, limit) }
    }) {
        Ok(recent) => recent,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let result_check = match &validator {
        Some(validator) => {
            let validator = Rc::clone(validator);
            Function::new(ctx.clone(), move |text: String| validator.problem(&text))
                .map(|check| check.into_value())
        }
        None => Ok(Value::new_null(ctx.clone())),
    };
    let result_check = match result_check {
        Ok(check) => check,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let record_check = match validator {
        Some(validator) => Function::new(ctx.clone(), move |text: String| validator.check(text))
            .map(|check| check.into_value()),
        None => Ok(Value::new_null(ctx.clone())),
    };
    let record_check = match record_check {
        Ok(check) => check,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    #[cfg(test)]
    {
        let stall = Function::new(ctx.clone(), native_stall::wait)
            .and_then(|stall| ctx.globals().set("__nativeStall", stall));
        if let Err(error) = stall {
            return Raw::Threw(Stage::Setup, caught_from(ctx, error));
        }
    }
    let _combine = match Module::declare(ctx.clone(), COMBINE_LOADER_NAME, COMBINE_LOADER_SOURCE) {
        Ok(module) => module,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let declared = match Module::declare(ctx.clone(), "loader.js", request.source.as_str()) {
        Ok(module) => module,
        Err(error) => return Raw::Threw(Stage::Compile, caught_from(ctx, error)),
    };
    let (module, loaded) = match declared.eval() {
        Ok(evaluated) => evaluated,
        Err(error) => return Raw::Threw(Stage::Load, caught_from(ctx, error)),
    };
    pump(ctx, first_job_error);
    match loaded.state() {
        PromiseState::Pending => return Raw::NeverSettled(Stage::Load, None),
        PromiseState::Rejected => return Raw::Threw(Stage::Load, rejection(ctx, &loaded, None)),
        PromiseState::Resolved => {}
    }
    let export = if lines.is_some() {
        "onLines"
    } else {
        "default"
    };
    let load = match module.get::<_, Value>(export) {
        Ok(value) => match value.into_function() {
            Some(load) => load,
            None if lines.is_some() => return Raw::NoOnLines,
            None => return Raw::NotAFunction,
        },
        Err(_) if lines.is_some() => {
            let _ = ctx.catch();
            return Raw::NoOnLines;
        }
        Err(error) => return Raw::Threw(Stage::Load, caught_from(ctx, error)),
    };
    if lines.is_none() {
        let on_lines = match module.get::<_, Value>("onLines") {
            Ok(value) => value.is_function(),
            Err(_) => {
                let _ = ctx.catch();
                false
            }
        };
        host.record.borrow_mut().on_lines = on_lines;
    }
    let lines_arg = match lines {
        Some(text) => match rquickjs::String::from_str(ctx.clone(), text) {
            Ok(text) => text.into_value(),
            Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
        },
        None => Value::new_null(ctx.clone()),
    };
    let selection_text = request
        .selection
        .as_ref()
        .filter(|_| lines.is_none())
        .map(|selection| {
            serde_json::json!({ "state": selection.state, "last": selection.last }).to_string()
        });
    let page_text = request
        .page
        .as_ref()
        .filter(|_| lines.is_none())
        .map(|page| serde_json::json!({ "cursor": page.cursor }).to_string());
    let mut arguments = Args::new(ctx.clone(), 15);
    let pushed = arguments
        .push_arg(load)
        .and_then(|()| arguments.push_arg(request.params.as_str()))
        .and_then(|()| arguments.push_arg(event_text))
        .and_then(|()| arguments.push_arg(cli))
        .and_then(|()| arguments.push_arg(on))
        .and_then(|()| arguments.push_arg(recent))
        .and_then(|()| arguments.push_arg(stream))
        .and_then(|()| arguments.push_arg(lines_arg))
        .and_then(|()| arguments.push_arg(record_check))
        .and_then(|()| arguments.push_arg(selection_text.as_deref()))
        .and_then(|()| arguments.push_arg(page_text.as_deref()))
        .and_then(|()| arguments.push_arg(mcp))
        .and_then(|()| arguments.push_arg(emit))
        .and_then(|()| arguments.push_arg(emit_denial))
        .and_then(|()| arguments.push_arg(result_check));
    if let Err(error) = pushed {
        return Raw::Threw(Stage::Setup, caught_from(ctx, error));
    }
    let started = match runner.call_arg::<Array>(arguments) {
        Ok(started) => started,
        Err(error) => return Raw::Threw(Stage::Run, caught_from(ctx, error)),
    };
    let (promise, is_mcp_denial) = match started
        .get::<Promise>(0)
        .and_then(|promise| Ok((promise, started.get::<Function>(1)?)))
    {
        Ok(started) => started,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    pump(ctx, first_job_error);
    match promise.state() {
        PromiseState::Pending => Raw::NeverSettled(Stage::Run, None),
        PromiseState::Rejected => {
            Raw::Threw(Stage::Run, rejection(ctx, &promise, Some(&is_mcp_denial)))
        }
        PromiseState::Resolved => settled(ctx, &promise),
    }
}

impl IsolateState {
    pub(super) fn new(limits: LoaderLimits) -> IsolateState {
        IsolateState {
            limits,
            mcp: None,
            runtime: None,
            last_build_error: None,
            builds: 0,
            #[cfg(test)]
            leave_job_pending: false,
        }
    }

    fn rebuild_if_needed(&mut self) {
        if self.runtime.is_some() {
            return;
        }
        match build(&self.limits) {
            Ok(runtime) => {
                self.runtime = Some(runtime);
                self.last_build_error = None;
                self.builds += 1;
            }
            Err(error) => self.last_build_error = Some(error),
        }
    }

    /// Runs one loader in a fresh context under the time and memory caps, its CLI calls going to
    /// `sources` in `space`'s folder. A runtime that ended over a cap, or with a failed or
    /// pending job, is dropped; the next run builds anew. Answers the output and the calls made.
    #[cfg(test)]
    pub(super) fn run(
        &mut self,
        request: &LoaderRequest,
        sources: &Arc<dyn CliSources>,
        space: Option<SpaceId>,
    ) -> Result<(LoaderOutput, Trace), LoaderEngineError> {
        self.run_streaming(request, sources, space, None)
            .map(|(output, trace, _)| (output, trace))
    }

    /// [`IsolateState::run`], answering too the stream a `load` run asked for. With `lines`, the
    /// run calls the module's `onLines` on them instead, and may not stream.
    #[cfg(test)]
    fn run_streaming(
        &mut self,
        request: &LoaderRequest,
        sources: &Arc<dyn CliSources>,
        space: Option<SpaceId>,
        lines: Option<&str>,
    ) -> Result<(LoaderOutput, Trace, Option<StreamRequest>), LoaderEngineError> {
        self.run_worker(request, sources, space, lines, None, None)
            .map(|run| (run.output, run.trace, run.stream))
    }

    fn run_worker(
        &mut self,
        request: &LoaderRequest,
        sources: &Arc<dyn CliSources>,
        space: Option<SpaceId>,
        lines: Option<&str>,
        view: Option<(LoaderView, &dyn WallClock)>,
        emission: Option<LoaderEmission>,
    ) -> WorkerOutput {
        let validator = match (&request.record_schema, lines) {
            (Some(schema), None) => Some(Rc::new(
                HostValidator::new(schema).map_err(LoaderEngineError::Unavailable)?,
            )),
            _ => None,
        };
        self.rebuild_if_needed();
        let Some(runtime) = self.runtime.take() else {
            return Err(LoaderEngineError::Unavailable(
                self.last_build_error
                    .clone()
                    .unwrap_or_else(|| "the loader runtime is not running".to_owned()),
            ));
        };
        runtime.interrupted.store(false, Ordering::Relaxed);
        let limits = self
            .limits
            .for_run(lines.is_some(), request.time_limit_secs);
        let allowed = u64::try_from(limits.time_limit.as_nanos()).unwrap_or(u64::MAX);
        let due = u64::try_from(runtime.origin.elapsed().as_nanos())
            .unwrap_or(u64::MAX)
            .saturating_add(allowed)
            .max(1);
        runtime.deadline.store(due, Ordering::Relaxed);
        let context = match Context::full(&runtime.rt) {
            Ok(context) => context,
            Err(error) => {
                runtime.deadline.store(0, Ordering::Relaxed);
                return Err(LoaderEngineError::Unavailable(format!(
                    "cannot create a loader context: {error}"
                )));
            }
        };
        let record = Rc::new(RefCell::new(HostRecord::default()));
        let host = SourceHost {
            sources: Arc::clone(sources),
            space,
            checkout: request.checkout.clone(),
            allowed: request
                .allowed_cli
                .as_ref()
                .map(|labels| Arc::new(labels.iter().cloned().collect())),
            mcp: self.mcp.clone(),
            mcp_access: request.mcp_access.clone(),
            due,
            origin: runtime.origin,
            stream_mode: match lines {
                None => request.stream_mode,
                Some(_) => StreamMode::Off,
            },
            record: Rc::clone(&record),
        };
        let events = EventsHost {
            events: request.events.clone(),
            emission: emission.filter(|_| lines.is_none()),
            attempts: Cell::new(0),
            deadline: runtime.origin + Duration::from_nanos(due),
            record: Rc::clone(&record),
        };
        let (mut raw, job_failed) = context.with(|ctx| {
            let mut first_job_error = None;
            let raw = run_in(
                &ctx,
                request,
                host,
                events,
                lines,
                validator.clone(),
                &mut first_job_error,
            );
            let job_failed = first_job_error.is_some();
            let raw = match raw {
                Raw::NeverSettled(stage, None) => {
                    Raw::NeverSettled(stage, first_job_error.map(|error| thrown_from(&ctx, error)))
                }
                other => other,
            };
            (raw, job_failed)
        });
        #[cfg(test)]
        if std::mem::take(&mut self.leave_job_pending) {
            context.with(|ctx| ctx.eval::<(), _>("queueMicrotask(() => {});").unwrap());
        }
        let mut record = std::mem::take(&mut *record.borrow_mut());
        if record.cli_refused_not_approved {
            record.trace.note_refused_not_approved();
        }
        if let Raw::Threw(_, caught) = &mut raw {
            if !record.cli_refused_not_approved {
                caught.source_code = None;
            }
        }
        // The deadline holds for a run that finished, too: native code that never let the
        // interrupt handler run can return after it, and its result is not taken.
        let timed_out = || {
            runtime.interrupted.load(Ordering::Relaxed)
                || runtime.origin.elapsed().as_nanos() >= u128::from(due)
        };
        let interrupted = timed_out();
        if view.is_none() {
            runtime.deadline.store(0, Ordering::Relaxed);
        }
        let malloc = usize::try_from(runtime.rt.memory_usage().malloc_size).unwrap_or(0);
        let heap_near_limit = malloc + OOM_MARGIN >= self.limits.memory_limit;
        let (mut output, mut ending) = classify(raw, interrupted, heap_near_limit, &limits);
        if let Some(validator) = &validator {
            output = validator.verdict(output);
        }
        let stream = match (&output, record.stream) {
            (LoaderOutput::Failed(_) | LoaderOutput::Refused(_), _) | (_, None) => None,
            (_, Some(spec)) => Some(StreamRequest {
                spec,
                on_lines: record.on_lines,
                mode: request.stream_mode,
                window_secs: record.window_secs,
            }),
        };
        let checked = view.filter(|_| matches!(output, LoaderOutput::Returned(_)));
        let finished_ms = checked.as_ref().map(|(_, wall)| wall.now_unix_ms());
        drop(context);
        runtime.rt.run_gc();

        let mut worker = WorkerRun {
            output,
            trace: record.trace,
            stream,
            scheduled: None,
        };
        if let (Some((view, _)), Some(finished_ms)) = (checked, finished_ms) {
            let run = LoaderRun {
                output: worker.output,
                trace: worker.trace,
                finished_ms,
                stream: worker.stream,
            };
            let (run, view, view_ending) = if validator.is_some() {
                finish_view(&runtime.rt, &limits, timed_out, view, run)
            } else {
                // A scheduled View needs the host validator's verdict on this exact text.
                unavailable_view(run)
            };
            worker = WorkerRun {
                output: run.output,
                trace: run.trace,
                stream: run.stream,
                scheduled: Some((finished_ms, view)),
            };
            ending = view_ending;
        }
        runtime.deadline.store(0, Ordering::Relaxed);
        if ending == Ending::Keep && !job_failed && !runtime.rt.is_job_pending() {
            self.runtime = Some(runtime);
        }
        Ok(worker)
    }
}

fn unavailable_view(mut run: LoaderRun) -> (LoaderRun, ScheduledViewOutcome, Ending) {
    run.stream = None;
    (run, ScheduledViewOutcome::Unavailable, Ending::Discard)
}

#[cfg(test)]
thread_local! {
    // Tests can hold a native return after conversion, without running any more JS.
    pub(super) static AFTER_RESULT_CHECK: RefCell<Option<Box<dyn FnOnce()>>> =
        const { RefCell::new(None) };
}

fn finish_view(
    rt: &Runtime,
    limits: &LoaderLimits,
    timed_out: impl Fn() -> bool,
    view: LoaderView,
    mut run: LoaderRun,
) -> (LoaderRun, ScheduledViewOutcome, Ending) {
    let LoaderOutput::Returned(text) = &run.output else {
        unreachable!("only returned text reaches preflight");
    };
    let view_json = Arc::clone(&view.view_json);
    let now_ms = view.now_ms;
    let (shape, key) = view.prepare(&run);
    if shape == LoaderPreflight::Refused {
        run.stream = None;
        let receipt = LoaderViewReceipt::new(key, LoaderViewVerdict::PreflightRefused);
        // There is already a Rust error to report, even when preflight itself finished late.
        let ending = if timed_out() {
            Ending::Discard
        } else {
            Ending::Keep
        };
        return (run, ScheduledViewOutcome::Checked(receipt), ending);
    }
    let checked = with_view_checker(rt, limits.memory_limit, timed_out, |ctx, binder| {
        let result = check_result_view(ctx, binder, &view_json, text, shape, now_ms);
        #[cfg(test)]
        AFTER_RESULT_CHECK.with(|hook| {
            if let Some(hook) = hook.take() {
                hook();
            }
        });
        result
    });
    let verdict = match checked {
        Ok(None) => LoaderViewVerdict::Passed,
        Ok(Some(summary)) => {
            run.output = failed(RunErrorCode::InvalidOutput, summary, None);
            run.stream = None;
            LoaderViewVerdict::ViewRefused
        }
        Err(error) => {
            let (code, summary) = match error {
                ViewCheckError::TimeLimit => (RunErrorCode::TimeLimit, time_limit_summary(limits)),
                ViewCheckError::MemoryLimit => {
                    (RunErrorCode::MemoryLimit, memory_limit_summary(limits))
                }
                ViewCheckError::Unavailable => return unavailable_view(run),
            };
            run.output = failed(code, summary, None);
            run.stream = None;
            return (run, ScheduledViewOutcome::Unchecked, Ending::Discard);
        }
    };
    let receipt = LoaderViewReceipt::new(key, verdict);
    (run, ScheduledViewOutcome::Checked(receipt), Ending::Keep)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use serde::Deserialize;
    use serde_json::{json, value::RawValue, Value as Json};

    use super::super::serial;
    use super::super::LOADER_MEMORY_LIMIT;
    use super::*;
    use crate::core::KindRegistry;
    use crate::model::KindId;
    use crate::ports::{LoaderFailure, NoCliSources, RecordRefusal, RecordSchema};

    const GOOD: &str = "export default async function load(ctx) { return []; }";

    fn request(source: &str) -> LoaderRequest {
        LoaderRequest {
            checkout: None,
            page: None,
            source: source.to_owned(),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            time_limit_secs: crate::model::TIME_LIMIT_DEFAULT_SECS,
            record_schema: None,
        }
    }

    fn low() -> LoaderLimits {
        LoaderLimits {
            time_limit: Duration::from_millis(250),
            memory_limit: 8 * 1024 * 1024,
            ..LoaderLimits::default()
        }
    }

    fn run(state: &mut IsolateState, source: &str) -> LoaderOutput {
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        state
            .run(&request(source), &sources, None)
            .expect("the engine runs")
            .0
    }

    fn failure(output: LoaderOutput) -> LoaderFailure {
        match output {
            LoaderOutput::Failed(failure) => failure,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn returned(output: LoaderOutput) -> String {
        match output {
            LoaderOutput::Returned(text) => text,
            other => panic!("expected a result, got {other:?}"),
        }
    }

    #[cfg(feature = "test-support")]
    mod scheduled {
        use std::sync::Mutex;

        use combine_protocol::HostId;

        use super::*;
        use crate::core::{
            EventBus, LastRun, PluginPanelEntry, RecordTypeRegistry, ResultShape, RunOrder,
            RunOutcome, ScheduledPreparation, Scheduler, SchedulerEffect, SchedulerSettings,
            RECORD_MAX_BYTES, RESULT_MAX_BYTES, RESULT_MAX_DEPTH, TABLE_RECORDS_MAX,
        };
        use crate::model::{Millis, PluginPanelFile, PluginRef, Scope, SpaceFile};
        use crate::ports::{HostTrust, LoaderViewKey, SourceCatalog, NOT_APPROVED};
        use crate::testing::FixedHostTrust;

        const FINISH_MS: u64 = 6_100;
        const DIFF: &str = r#"{"node":"diff","patch":"/x"}"#;
        const OWN: &str =
            r#"{"type":"object","required":["x"],"properties":{"x":{"type":"integer"}}}"#;

        struct Clock;

        impl WallClock for Clock {
            fn now_unix_ms(&self) -> u64 {
                FINISH_MS
            }
        }

        fn dispatch(record: &str, view: &str, paging: &str) -> (Scheduler, RunOrder) {
            let trust = FixedHostTrust::new();
            let space = SpaceId("/work".to_owned());
            trust.install(
                Scope::Host,
                &[
                    ("plugin.json", r#"{"version":1,"name":"check","release":"1.0.0","kinds":["rows"],"panels":{"rows":{"title":"Rows","kind":"check@1/rows","loader":"l.js"}}}"#),
                    ("l.js", GOOD),
                    ("kinds/rows.json", &format!(r#"{{"version":1,"title":"Rows","record":{record},"view":{view}{paging}}}"#)),
                ],
            );
            let mut scheduler =
                Scheduler::new_selection_aware(SchedulerSettings::production(), Default::default());
            scheduler.trust_changed(trust.current(), Millis(0), FINISH_MS);
            scheduler.set_panels(
                &space,
                vec![PluginPanelEntry {
                    id: "rows".into(),
                    revision: 1,
                    file: PluginPanelFile {
                        reference: PluginRef::parse("check@1/rows").unwrap(),
                        params: Default::default(),
                    },
                    created_by: None,
                }],
                Millis(0),
                FINISH_MS,
            );
            for file in [SpaceFile::Settings, SpaceFile::Lock] {
                scheduler.apply_space_file(&space, file, Ok(None), Millis(0), FINISH_MS);
            }
            let status = scheduler.statuses(&space, Millis(0)).pop().unwrap();
            let manifest = status.trust.expect("the kind resolved");
            trust.approve(
                &manifest.manifest_hash,
                &space.0,
                "rows",
                Default::default(),
            );
            scheduler.trust_changed(trust.current(), Millis(0), FINISH_MS);
            let order = scheduler
                .drain_effects()
                .into_iter()
                .find_map(|effect| match effect {
                    SchedulerEffect::Run(order) => Some(order),
                    _ => None,
                })
                .expect("dispatch the approved kind");
            (scheduler, order)
        }

        fn execute(
            state: &mut IsolateState,
            order: &RunOrder,
            source: &str,
            view: &str,
            sources: &Arc<dyn CliSources>,
        ) -> (WorkerRun, LoaderViewKey, Option<ScheduledPreparation>) {
            let prepared = Arc::new(Mutex::new(None));
            let validation = order.s2.validation.clone();
            let (view, key) = LoaderView::new(Arc::from(view), 0, {
                let prepared = Arc::clone(&prepared);
                move |run| {
                    assert_eq!(run.finished_ms, FINISH_MS);
                    let verdict = validation.prepare(RecordTypeRegistry::shipped().unwrap(), run);
                    let shape = match &verdict {
                        ScheduledPreparation::Refused(_) => LoaderPreflight::Refused,
                        ScheduledPreparation::Admitted(result) => match result.shape() {
                            ResultShape::BareArray => LoaderPreflight::BareArray,
                            ResultShape::EnvelopeRecords => LoaderPreflight::EnvelopeRecords,
                        },
                    };
                    *prepared.lock().unwrap() = Some(verdict);
                    shape
                }
            });
            let request = LoaderRequest {
                checkout: None,
                record_schema: order.record_schema(),
                page: order.page.clone(),
                ..request(source)
            };
            let reply = state
                .run_worker(
                    &request,
                    sources,
                    Some(order.space.clone()),
                    None,
                    Some((view, &Clock)),
                    None,
                )
                .expect("a worker reply");
            let prepared = prepared.lock().unwrap().take();
            (reply, key, prepared)
        }

        fn verdict(reply: &WorkerRun, key: &LoaderViewKey) -> Option<LoaderViewVerdict> {
            match &reply.scheduled {
                Some((ms, ScheduledViewOutcome::Checked(receipt))) => {
                    assert_eq!(*ms, FINISH_MS);
                    receipt.verdict_for(key)
                }
                _ => None,
            }
        }

        fn apply(
            scheduler: &mut Scheduler,
            order: &RunOrder,
            preparation: ScheduledPreparation,
        ) -> LastRun {
            let completion = match preparation {
                ScheduledPreparation::Refused(completion) => completion,
                ScheduledPreparation::Admitted(prepared) => prepared.seal(),
            };
            let mut bus = EventBus::new(HostId("host".to_owned()), Default::default());
            scheduler.apply_run_with_events(
                order.ticket,
                completion,
                Millis(1),
                Scheduler::publication_context(&mut bus, FINISH_MS, &mut || Some(1)),
            );
            scheduler
                .statuses(&order.space, Millis(1))
                .into_iter()
                .find(|status| status.panel == order.panel)
                .and_then(|status| status.run)
                .and_then(|run| run.last)
                .expect("the completed run")
        }

        #[test]
        fn v2_preflight_order() {
            let (mut scheduler, order) = dispatch(OWN, DIFF, "");
            let mut state = IsolateState::new(LoaderLimits::default());
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            // Also fails binding: the diff cannot bind /x to an integer.
            let (reply, key, prepared) = execute(
                &mut state,
                &order,
                r#"export default () => ({type:"check/rows@1", records:[{x:1}], as_of:"1970-01-01T00:00:06.101Z"})"#,
                DIFF,
                &sources,
            );
            assert_eq!(
                verdict(&reply, &key),
                Some(LoaderViewVerdict::PreflightRefused)
            );
            let last = apply(&mut scheduler, &order, prepared.unwrap());
            assert_eq!(last.code.as_deref(), Some("invalid_output"));
            assert_eq!(
                last.message.as_deref(),
                Some("the value at the pointer is later than the run finished")
            );
            assert_eq!(last.finished_unix_ms, FINISH_MS);
        }

        #[test]
        fn v2_preflight_keeps_loader_phase_and_step_one_refusals() {
            let (_, order) = dispatch(OWN, DIFF, "");
            let mut state = IsolateState::new(LoaderLimits::default());
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let (reply, _, preparation) = execute(
                &mut state,
                &order,
                r#"export default () => ({
                    type:"check/rows@1", records:[{x:"wrong"}, {x:1}],
                    as_of:"1970-01-01T00:00:06.101Z"
                })"#,
                DIFF,
                &sources,
            );
            assert!(reply.scheduled.is_none() && preparation.is_none());
            assert_eq!(
                reply.output,
                LoaderOutput::Refused(RecordRefusal {
                    index: Some(0),
                    pointer: "/x".into(),
                    summary: "record 0: the value at the pointer must be an integer".into(),
                })
            );
            let (reply, _, preparation) = execute(
                &mut state,
                &order,
                "export default () => [{x:1n}];",
                DIFF,
                &sources,
            );
            assert_eq!(reply.output, LoaderOutput::NotJson);
            assert!(reply.scheduled.is_none() && preparation.is_none());
        }

        #[test]
        fn v2_preflight_keeps_the_full_rust_refusal_order() {
            const PAGING: &str = r#","paging":{"mode":"append","key":"/x"}"#;
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(LoaderLimits::default());
            let cases = [
                (OWN, "", format!(r#"() => [{{x:"wrong", body:"a".repeat({RESULT_MAX_BYTES})}}]"#),
                    "invalid_output", format!("the limit is {RESULT_MAX_BYTES}")),
                (OWN, "", format!(r#"() => {{let body = 0; for (let i=0;i<{RESULT_MAX_DEPTH};i++) body=[body]; return [{{x:"wrong",body}}];}}"#),
                    "invalid_output", format!("the result nests deeper than {RESULT_MAX_DEPTH} levels")),
                (OWN, "", r#"() => [{x:1,body:"\uD800"}]"#.into(),
                    "invalid_output", "a lone UTF-16 surrogate".into()),
                (OWN, "", format!(r#"() => Array({}).fill({{x:1}})"#, TABLE_RECORDS_MAX + 1),
                    "invalid_output", format!("a table result holds at most {TABLE_RECORDS_MAX}")),
                (OWN, "", format!(r#"() => [{{x:1,body:"a".repeat({RECORD_MAX_BYTES})}}]"#),
                    "invalid_output", format!("a record holds at most {RECORD_MAX_BYTES}")),
                (OWN, PAGING, "() => [{x:1}]".into(),
                    "invalid_output", "a bare array of records is allowed only without paging".into()),
                (OWN, PAGING, r#"() => ({type:"check/rows@1", records:[{x:1}]})"#.into(),
                    "invalid_output", "is required: the panel type declares paging".into()),
                (OWN, PAGING, r#"() => ({type:"check/rows@1", records:[{x:1},{x:1}], page:{next_cursor:null,truncated:false}})"#.into(),
                    "invalid_output", "record 1: the value at the pointer repeats the key of an earlier record".into()),
                (r#""combine/log@1""#, "", r#"() => ({type:"check/rows@1", records:[{x:1}]})"#.into(),
                    "invalid_output", "must be the declared record type, combine/log@1".into()),
                (OWN, "", r#"async ctx => {
                    try { await ctx.cli.run("denied"); } catch (_) {}
                    return {type:"check/rows@1",records:[],errors:[{source:"src",code:"source_failed",message:"loader-chosen text"}]};
                }"#.into(), "empty_with_errors", NOT_APPROVED.into()),
            ];
            for (schema, paging, load, code, diagnostic) in cases {
                let (mut scheduler, order) = dispatch(schema, DIFF, paging);
                // A malformed checker input would fail operationally if any refusal entered V2.
                let (reply, key, prepared) = execute(
                    &mut state,
                    &order,
                    &format!("export default {load}"),
                    "not JSON",
                    &sources,
                );
                assert_eq!(
                    verdict(&reply, &key),
                    Some(LoaderViewVerdict::PreflightRefused),
                    "{load}"
                );
                let Some(ScheduledPreparation::Refused(refused)) = prepared else {
                    panic!("the Rust check admitted {load}");
                };
                let last = apply(
                    &mut scheduler,
                    &order,
                    ScheduledPreparation::Refused(refused),
                );
                assert_eq!(last.code.as_deref(), Some(code), "{load}");
                let message = last.message.unwrap();
                assert!(message.contains(&diagnostic), "{load}: {message}");
                if code == "empty_with_errors" {
                    assert!(reply.trace.refused_not_approved());
                    assert!(!message.contains("loader-chosen text"));
                }
            }
        }

        struct CachedSource;

        impl CliSources for CachedSource {
            fn run(&self, call: CliCall) -> CliAnswer {
                CliAnswer::value(
                    &call.label,
                    CliValue::Text("source data".into()),
                    1_100,
                    TraceOutcome::Cached,
                )
            }

            fn list_sources(&self) -> SourceCatalog {
                SourceCatalog::default()
            }
        }

        #[test]
        fn v2_preflight_checks_empty_and_partial_without_rewriting_the_result() {
            let mut state = IsolateState::new(LoaderLimits::default());
            let sources: Arc<dyn CliSources> = Arc::new(CachedSource);
            for (load, view, shape, outcome, as_of, original) in [
                (
                    "() => []",
                    "{}",
                    ResultShape::BareArray,
                    RunOutcome::Ok,
                    FINISH_MS,
                    "[]",
                ),
                (
                    r#"async ctx => {
                        await ctx.cli.run("cache");
                        JSON.stringify = () => "[false]";
                        Array.isArray = () => false;
                        return {records:[{z:2,x:1,patch:"+diff"}], type:"check/rows@1",
                                errors:[{source:"src",code:"source_failed",message:"one source failed"}]};
                    }"#,
                    r#"{"node":"diff","patch":"/patch"}"#,
                    ResultShape::EnvelopeRecords,
                    RunOutcome::Partial,
                    1_100,
                    r#"{"records":[{"z":2,"x":1,"patch":"+diff"}],"type":"check/rows@1","errors":[{"source":"src","code":"source_failed","message":"one source failed"}]}"#,
                ),
            ] {
                let (mut scheduler, order) = dispatch(OWN, view, "");
                let (reply, key, prepared) = execute(
                    &mut state,
                    &order,
                    &format!("export default {load}"),
                    view,
                    &sources,
                );
                assert_eq!(verdict(&reply, &key), Some(LoaderViewVerdict::Passed));
                let Some(ScheduledPreparation::Admitted(prepared)) = prepared else {
                    panic!("the Rust check refused {load}");
                };
                assert_eq!(prepared.shape(), shape);
                assert_eq!(returned(reply.output), original);
                assert_eq!(
                    reply.trace.sources_as_of_ms(),
                    (as_of != FINISH_MS).then_some(as_of)
                );
                let last = apply(
                    &mut scheduler,
                    &order,
                    ScheduledPreparation::Admitted(prepared),
                );
                assert_eq!(last.outcome, outcome);
                let kept = scheduler.last_good(&order.space, &order.panel).unwrap();
                assert_eq!(kept.as_of_unix_ms, as_of);
                assert_eq!(kept.text.as_ref(), original);
            }
            assert_eq!(state.builds, 1);
        }

        #[test]
        fn v2_checker_steps_two_and_three_reuse_a_clean_runtime() {
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(LoaderLimits::default());
            let load = r#"export default () => [{x:1,body:"a".repeat(4096)}]"#;
            let markdown = |count| json!({"node":"markdown", "value":"{/body}".repeat(count)});
            for (view, expected) in [
                (markdown(50), None),
                (markdown(51), Some("step 3: the bound view at /text: Markdown: The source is larger than 204,800 bytes.")),
                (
                    json!({"node":"stack","children":[markdown(51),{"node":"diff","patch":"/x"}]}),
                    Some("step 2: the result at /0/x must be a string or null"),
                ),
            ] {
                let view = view.to_string();
                let (_, order) = dispatch(OWN, &view, "");
                let (reply, key, prepared) = execute(&mut state, &order, load, &view, &sources);
                assert!(matches!(prepared, Some(ScheduledPreparation::Admitted(_))));
                match expected {
                    None => assert_eq!(verdict(&reply, &key), Some(LoaderViewVerdict::Passed)),
                    Some(expected) => {
                        assert_eq!(verdict(&reply, &key), Some(LoaderViewVerdict::ViewRefused));
                        let refused = failure(reply.output);
                        assert_eq!(refused.code, RunErrorCode::InvalidOutput);
                        assert_eq!(refused.summary, expected);
                    }
                }
            }
            assert_eq!(
                state.builds, 1,
                "authored refusals do not dirty the runtime"
            );
            assert!(state.runtime.is_some());
        }

        #[test]
        fn v2_checker_lifecycle_discards_memory_and_unavailable_failures() {
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(LoaderLimits {
                memory_limit: 2 * 1024 * 1024,
                ..LoaderLimits::default()
            });
            let (_, order) = dispatch(OWN, "{}", "");
            let oversized =
                json!({"node":"markdown","value":"a".repeat(3 * 1024 * 1024)}).to_string();
            for view in [oversized.as_str(), "not JSON"] {
                let (reply, key, prepared) = execute(&mut state, &order, GOOD, view, &sources);
                assert!(matches!(prepared, Some(ScheduledPreparation::Admitted(_))));
                assert_eq!(verdict(&reply, &key), None);
                if view == "not JSON" {
                    assert_eq!(
                        reply.scheduled,
                        Some((FINISH_MS, ScheduledViewOutcome::Unavailable))
                    );
                } else {
                    assert_eq!(failure(reply.output).code, RunErrorCode::MemoryLimit);
                }
                assert!(state.runtime.is_none());
            }
            let (next, key, _) = execute(&mut state, &order, GOOD, "{}", &sources);
            assert_eq!(verdict(&next, &key), Some(LoaderViewVerdict::Passed));
            assert_eq!(state.builds, 3);
        }

        #[test]
        fn v2_checker_lifecycle_distinguishes_pending_from_failed_drained_jobs() {
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(LoaderLimits::default());
            let (_, order) = dispatch(OWN, "{}", "");
            let (reply, key, _) = execute(
                &mut state,
                &order,
                "export default () => { queueMicrotask(() => { throw Error('a failed job'); }); return []; }",
                "{}",
                &sources,
            );
            assert_eq!(verdict(&reply, &key), Some(LoaderViewVerdict::Passed));
            assert!(
                state.runtime.is_none(),
                "a drained, failed job still dirties the runtime"
            );

            // Leave one real loader-realm job at the handoff, after the normal drain.
            state.leave_job_pending = true;
            AFTER_RESULT_CHECK.set(Some(Box::new(|| {
                panic!("the checker entered with a pending job")
            })));
            let (reply, key, prepared) = execute(&mut state, &order, GOOD, "{}", &sources);
            AFTER_RESULT_CHECK.set(None);
            assert!(matches!(prepared, Some(ScheduledPreparation::Admitted(_))));
            assert_eq!(verdict(&reply, &key), None);
            assert_eq!(
                reply.scheduled,
                Some((FINISH_MS, ScheduledViewOutcome::Unavailable))
            );
            assert!(
                state.runtime.is_none(),
                "the checker does not drain old jobs"
            );

            let (reply, key, _) = execute(&mut state, &order, GOOD, "{}", &sources);
            assert_eq!(verdict(&reply, &key), Some(LoaderViewVerdict::Passed));
            assert_eq!(state.builds, 3);
        }

        #[test]
        fn v2_checker_lifecycle_keeps_the_deadline_through_transfer() {
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(low());
            let (_, order) = dispatch(OWN, DIFF, "");
            assert_eq!(run(&mut state, GOOD), LoaderOutput::Returned("[]".into()));
            let rt = state.runtime.as_ref().unwrap();
            let deadline = Arc::clone(&rt.deadline);
            let interrupted = Arc::clone(&rt.interrupted);
            let origin = rt.origin;
            let (view, key) = LoaderView::new(Arc::from(DIFF), 0, move |_| {
                let due = deadline.load(Ordering::Relaxed);
                assert_ne!(due, 0, "the loader deadline is still armed in preflight");
                AFTER_RESULT_CHECK.set(Some(Box::new(move || {
                    assert_eq!(
                        deadline.load(Ordering::Relaxed),
                        due,
                        "checker reused the loader deadline"
                    );
                    std::thread::sleep(
                        Duration::from_nanos(due).saturating_sub(origin.elapsed())
                            + Duration::from_millis(5),
                    );
                })));
                LoaderPreflight::BareArray
            });
            let request = LoaderRequest {
                checkout: None,
                record_schema: order.record_schema(),
                ..request("export default () => [{x:1}]")
            };
            let reply = state
                .run_worker(&request, &sources, None, None, Some((view, &Clock)), None)
                .unwrap();
            assert_eq!(verdict(&reply, &key), None);
            assert_eq!(failure(reply.output).code, RunErrorCode::TimeLimit);
            assert!(
                !interrupted.load(Ordering::Relaxed),
                "the native return went late without a JS interrupt"
            );
            assert!(state.runtime.is_none());
            assert_eq!(run(&mut state, GOOD), LoaderOutput::Returned("[]".into()));
            assert_eq!(state.builds, 2);
        }

        #[test]
        fn v2_checker_lifecycle_does_not_restart_the_budget_after_preflight() {
            let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
            let mut state = IsolateState::new(low());
            let (_, order) = dispatch(OWN, "{}", "");
            let request = LoaderRequest {
                checkout: None,
                record_schema: order.record_schema(),
                ..request(GOOD)
            };
            for shape in [LoaderPreflight::BareArray, LoaderPreflight::Refused] {
                let limit = state.limits.time_limit;
                let (view, key) = LoaderView::new("{}".into(), 0, move |_| {
                    std::thread::sleep(limit);
                    shape
                });
                let reply = state
                    .run_worker(&request, &sources, None, None, Some((view, &Clock)), None)
                    .unwrap();
                if shape == LoaderPreflight::Refused {
                    assert_eq!(
                        verdict(&reply, &key),
                        Some(LoaderViewVerdict::PreflightRefused)
                    );
                } else {
                    assert_eq!(verdict(&reply, &key), None);
                    assert_eq!(failure(reply.output).code, RunErrorCode::TimeLimit);
                }
                assert!(state.runtime.is_none());
            }
        }
    }

    fn fixture_paths(directory: &str) -> Vec<PathBuf> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../app/web/test/fixtures")
            .join(directory);
        let mut paths: Vec<_> = fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
            .map(|entry| entry.expect("fixture directory entry").path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .collect();
        assert!(
            !paths.is_empty(),
            "{} has no JSON fixtures",
            directory.display()
        );
        paths.sort();
        paths
    }

    fn view_deadline() -> Arc<dyn Fn() -> bool + Send + Sync> {
        let deadline = Instant::now() + Duration::from_secs(1);
        Arc::new(move || Instant::now() >= deadline)
    }

    fn json_result<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Json> {
        let text = ctx
            .json_stringify(value)?
            .expect("a JSON value")
            .to_string()?;
        Ok(serde_json::from_str(&text).expect("valid JSON from the checker"))
    }

    #[test]
    fn quickjs_matches_every_view_check_fixture() {
        #[derive(Deserialize)]
        struct Fixture<'a> {
            #[serde(borrow)]
            view: &'a RawValue,
            errors: Json,
        }

        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        for path in fixture_paths("view-check") {
            let text = fs::read_to_string(&path).expect("read the view-check fixture");
            let fixture: Fixture<'_> =
                serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path:?}: {error}"));
            let actual = checker
                .with_context(view_deadline(), Arc::default(), |ctx, binder| {
                    let errors = validate_view(ctx, binder, fixture.view.get())?;
                    json_result(ctx, errors.into_value())
                })
                .unwrap_or_else(|error| panic!("{path:?}: {error:?}"));
            assert_eq!(actual, fixture.errors, "{path:?}");
        }
    }

    #[test]
    fn quickjs_matches_every_binder_fixture() {
        #[derive(Deserialize)]
        struct Fixture<'a> {
            #[serde(borrow)]
            view: &'a RawValue,
            #[serde(borrow)]
            records: &'a RawValue,
            #[serde(borrow)]
            inputs: &'a RawValue,
            expected: Json,
        }

        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        for path in fixture_paths("binder") {
            let text = fs::read_to_string(&path).expect("read the binder fixture");
            let Fixture {
                view,
                records,
                inputs,
                mut expected,
            } = serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path:?}: {error}"));
            expected["ok"] = json!(expected.get("tree").is_some());
            let actual = checker
                .with_context(view_deadline(), Arc::default(), |ctx, binder| {
                    let bind: Function = binder.get("bindView")?;
                    let reply = bind.call((
                        ctx.json_parse(view.get())?,
                        ctx.json_parse(records.get())?,
                        ctx.json_parse(inputs.get())?,
                    ))?;
                    json_result(ctx, reply)
                })
                .unwrap_or_else(|error| panic!("{path:?}: {error:?}"));
            assert_eq!(actual, expected, "{path:?}");
        }
    }

    #[test]
    fn k4_compiled_starter_kinds_bind_shared_fixtures() {
        #[derive(Deserialize)]
        struct Corpus {
            inputs: Json,
            cases: Vec<Case>,
        }

        #[derive(Deserialize)]
        struct Case {
            name: String,
            kind: String,
            records: Vec<Json>,
            expected: Json,
            page: Option<Json>,
            #[serde(default)]
            view_only: bool,
        }

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../app/web/test/fixtures/starter-kinds.json");
        let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        let corpus: Corpus =
            serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path:?}: {error}"));
        assert_eq!(
            corpus.inputs,
            json!({"now_ms": 1_767_326_400_000_u64, "zone": 0})
        );
        let ids = BTreeSet::from([
            "combine/checks",
            "combine/diff",
            "combine/issue-detail",
            "combine/issue-list",
            "combine/pr-detail",
            "combine/pr-list",
        ]);
        let kinds = KindRegistry::with_built_ins().expect("the shipped kinds load");
        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        let inputs = corpus.inputs.to_string();
        let mut names = BTreeSet::new();
        let mut admitted = BTreeSet::new();
        let mut empty = BTreeSet::new();
        let mut nonempty_view_only = Vec::new();
        for case in &corpus.cases {
            let name = case.name.as_str();
            let kind_id = case.kind.as_str();
            assert!(names.insert(name), "repeated fixture name: {name}");
            if case.view_only {
                assert!(
                    case.page.is_none(),
                    "{name}: View-only fixtures have no page"
                );
                if case.records.is_empty() {
                    assert_eq!(case.expected["node"], "empty", "{name}");
                    assert!(empty.insert(kind_id), "repeated empty case for {kind_id}");
                } else {
                    nonempty_view_only.push((name, kind_id));
                }
            } else {
                assert!(!case.records.is_empty(), "{name}: no records to admit");
                admitted.insert(kind_id);
            }

            let id = KindId::parse(kind_id).unwrap_or_else(|| panic!("{name}: invalid {kind_id}"));
            let kind = kinds
                .resolve(&id)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let view = kind
                .view()
                .unwrap_or_else(|| panic!("{name}: no compiled View"))
                .to_string();
            let records = serde_json::to_string(&case.records).unwrap();
            let actual = checker
                .with_context(view_deadline(), Arc::default(), |ctx, binder| {
                    let bind: Function = binder.get("bindView")?;
                    let reply = bind.call((
                        ctx.json_parse(view.as_str())?,
                        ctx.json_parse(records.as_str())?,
                        ctx.json_parse(inputs.as_str())?,
                    ))?;
                    json_result(ctx, reply)
                })
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            assert_eq!(actual, json!({"ok": true, "tree": case.expected}), "{name}");
        }
        assert_eq!(admitted, ids);
        assert_eq!(empty, ids);
        assert!(nonempty_view_only.is_empty(), "{nonempty_view_only:?}");
        assert_eq!(names.len(), 17);
    }

    #[test]
    fn the_checker_realm_is_clean_and_will_not_pump_loader_jobs() {
        let rt = capped_runtime(LOADER_MEMORY_LIMIT).expect("a loader runtime");
        let loader = Context::full(&rt).expect("a loader context");
        loader.with(|ctx| {
            ctx.eval::<(), _>("globalThis.__loader = true; Object.keys = () => ['poison'];")
                .expect("set loader globals");
        });
        let answer = with_view_checker(
            &rt,
            LOADER_MEMORY_LIMIT,
            || false,
            |ctx, binder| {
                for name in [
                    "__loader", "ctx", "std", "os", "require", "fetch", "process",
                ] {
                    assert!(
                        ctx.globals().get::<_, Value>(name)?.is_undefined(),
                        "{name}"
                    );
                }
                Ok(validate_view(ctx, binder, "{}")?.len())
            },
        );
        assert_eq!(answer, Ok(0));

        loader.with(|ctx| {
            ctx.eval::<(), _>("Promise.resolve().then(() => { globalThis.ran = true; });")
                .expect("queue a loader job");
        });
        let answer = with_view_checker::<()>(
            &rt,
            LOADER_MEMORY_LIMIT,
            || false,
            |_, _| panic!("the checker cannot enter with a pending job"),
        );
        assert_eq!(answer, Err(ViewCheckError::Unavailable));
        assert!(rt.is_job_pending());
    }

    #[test]
    fn view_check_distinguishes_operational_failures_from_authored_errors() {
        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        assert_eq!(
            checker.check(
                "({node: 'markdown', text: 'not JSON'})",
                view_deadline(),
                Arc::default()
            ),
            Err(ViewCheckError::Unavailable),
        );
        assert_eq!(
            QuickJsViewCheck::new(1).check("{}", view_deadline(), Arc::default()),
            Err(ViewCheckError::MemoryLimit),
        );

        let checker = QuickJsViewCheck::new(2 * 1024 * 1024);
        assert_eq!(
            checker.check("{}", view_deadline(), Arc::default()),
            Ok(vec![])
        );
        let oversized = format!(
            r#"{{"node":"text","value":"{}"}}"#,
            "a".repeat(3 * 1024 * 1024)
        );
        assert_eq!(
            checker.check(&oversized, view_deadline(), Arc::default()),
            Err(ViewCheckError::MemoryLimit),
        );
    }

    #[test]
    fn view_check_uses_the_callers_deadline_and_rejects_late_native_returns() {
        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        let deadline = Instant::now();
        assert_eq!(
            checker.check(
                "{}",
                Arc::new(move || Instant::now() >= deadline),
                Arc::default(),
            ),
            Err(ViewCheckError::TimeLimit),
        );

        // Advance the caller's clock during native verdict conversion, without any JS to poll it.
        let expired = Arc::new(AtomicBool::new(false));
        let clock = Arc::clone(&expired);
        let answer = checker.with_context(
            Arc::new(move || clock.load(Ordering::Relaxed)),
            Arc::default(),
            |ctx, binder| {
                let verdict = validate_view(ctx, binder, "{}")?.len();
                expired.store(true, Ordering::Relaxed);
                Ok(verdict)
            },
        );
        assert_eq!(answer, Err(ViewCheckError::TimeLimit));
    }

    #[test]
    fn view_check_cooperatively_interrupts_js_when_stopped() {
        let checker = QuickJsViewCheck::new(LOADER_MEMORY_LIMIT);
        let stop = Arc::new(AtomicBool::new(true));
        assert_eq!(
            checker.check("{}", view_deadline(), Arc::clone(&stop)),
            Err(ViewCheckError::TimeLimit),
        );
        stop.store(false, Ordering::Relaxed);
        let answer = checker.with_context(Arc::new(|| false), Arc::clone(&stop), |ctx, _| {
            stop.store(true, Ordering::Relaxed);
            let result = ctx.eval::<(), _>("for (let i = 0; i < 100_000; ++i) {}");
            assert!(
                matches!(result, Err(Error::Exception)),
                "JS was not interrupted"
            );
            result
        });
        assert_eq!(answer, Err(ViewCheckError::TimeLimit));
    }

    #[test]
    fn a_busy_loop_hits_the_time_cap_and_the_runtime_is_rebuilt() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        for _ in 0..3 {
            let output = run(
                &mut state,
                "export default async function load(ctx) { for (;;) {} }",
            );
            assert_eq!(failure(output).code, RunErrorCode::TimeLimit);
            assert!(state.runtime.is_none());
        }
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
        assert_eq!(state.builds, 4);
    }

    #[test]
    fn a_job_loop_hits_the_time_cap() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            "export default async function load(ctx) { for (;;) await null; }",
        );
        assert_eq!(failure(output).code, RunErrorCode::TimeLimit);
        assert!(state.runtime.is_none());
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
    }

    #[test]
    fn an_allocation_loop_hits_the_memory_cap_and_the_runtime_is_rebuilt() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        for _ in 0..3 {
            let output = run(
                &mut state,
                r#"export default async function load(ctx) {
  try {
    const a = [];
    for (;;) a.push(new Array(1e5).fill(0));
  } catch (e) {
    return "caught";
  }
}"#,
            );
            assert_eq!(failure(output).code, RunErrorCode::MemoryLimit);
            assert!(state.runtime.is_none());
        }
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
        assert_eq!(state.builds, 4);
    }

    #[test]
    fn deep_recursion_fails_the_run_and_the_runtime_is_rebuilt() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            "function f(n) { return n ? f(n - 1) + 1 : 0; }\nexport default async function load(ctx) { return f(1e6); }",
        );
        let failure = failure(output);
        assert_eq!(failure.code, RunErrorCode::LoaderError);
        assert_eq!(
            failure.summary,
            "the loader recursed too deeply and was stopped"
        );
        assert!(state.runtime.is_none());
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
    }

    #[test]
    fn stack_overflow_is_catchable_but_internal_error_is_not() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let overflow = run(
            &mut state,
            r#"function recurse(n) { return recurse(n + 1) + 1; }
export default async function load(ctx) {
  try { return recurse(0); } catch (e) { return e.name; }
}"#,
        );
        assert_eq!(returned(overflow), r#""RangeError""#);

        let guest_error = run(
            &mut state,
            r#"export default async function load(ctx) {
  try { throw new InternalError("guest error"); } catch (e) { return "caught"; }
}"#,
        );
        let guest_error = failure(guest_error);
        assert_eq!(guest_error.code, RunErrorCode::LoaderError);
        assert!(state.runtime.is_none());
    }

    #[test]
    fn allocation_failure_in_a_job_is_detected_even_far_below_the_heap_cap() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            r#"export default async function load(ctx) {
  await null;
  try {
    return new ArrayBuffer(16 * 1024 * 1024).byteLength;
  } catch (e) {
    return "caught";
  }
}"#,
        );
        assert_eq!(failure(output).code, RunErrorCode::MemoryLimit);
        assert!(state.runtime.is_none());
    }

    #[test]
    fn a_throwing_job_leaves_later_jobs_running_but_discards_the_runtime() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            r#"queueMicrotask(() => { throw new Error("out of memory"); });
const value = await new Promise(resolve => queueMicrotask(() => resolve(42)));
export default async function load(ctx) { return value; }"#,
        );
        assert_eq!(returned(output), "42");
        assert!(state.runtime.is_none());
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
        assert_eq!(state.builds, 2);
    }

    #[test]
    fn a_stray_promise_chain_is_pumped_inside_the_caps() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            "export default async function load(ctx) { (async () => { for (;;) await null; })(); return []; }",
        );
        assert_eq!(failure(output).code, RunErrorCode::TimeLimit);
        assert!(state.runtime.is_none());
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
    }

    #[test]
    fn each_run_gets_a_fresh_context() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let first = run(
            &mut state,
            "globalThis.leak = 1; Object.freeze = null;\nexport default async function load(ctx) { return 1; }",
        );
        assert_eq!(returned(first), "1");
        let second = run(
            &mut state,
            "export default async function load(ctx) { return { leak: typeof globalThis.leak, freeze: typeof Object.freeze }; }",
        );
        assert_eq!(
            returned(second),
            r#"{"leak":"undefined","freeze":"function"}"#
        );
        assert_eq!(state.builds, 1);
    }

    #[test]
    fn a_reused_runtime_does_not_carry_selection_between_runs() {
        use crate::model::SelectionContext;
        use serde_json::json;

        let _serial = serial();
        let mut state = IsolateState::new(low());
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        let held = [
            ("selected_issue".to_owned(), json!({"id": "held"})),
            ("selected_pr".to_owned(), json!(false)),
        ]
        .into();
        let selections = [
            Some(SelectionContext {
                state: held,
                last: Some("selected_pr".to_owned()),
            }),
            Some(SelectionContext::default()),
            Some(SelectionContext {
                state: [("selected_issue".to_owned(), json!({"id": "restored"}))].into(),
                last: None,
            }),
            None,
            Some(SelectionContext::default()),
        ];
        for selection in selections {
            let request = LoaderRequest {
                checkout: None,
                page: None,
                selection: selection.clone(),
                mcp_access: McpAccess::Denied,
                ..request(
                    r#"export default function load(ctx) {
  let state = "unavailable";
  try { state = ctx.state; } catch (e) { if (!(e instanceof TypeError)) throw e; }
  return { state, selection: ctx.selection ?? null, keys: Object.keys(ctx).sort() };
}"#,
                )
            };
            let (output, _) = state.run(&request, &sources, None).expect("a run");
            let seen: serde_json::Value = serde_json::from_str(&returned(output)).expect("JSON");
            let expected = match selection {
                Some(selection) => json!({
                    "state": selection.state,
                    "selection": {"last": selection.last},
                    "keys": ["check", "cli", "event", "events", "mcp", "params", "selection", "state"],
                }),
                None => json!({
                    "state": "unavailable", "selection": null,
                    "keys": ["check", "cli", "event", "events", "mcp", "params"],
                }),
            };
            assert_eq!(seen, expected);
        }
        assert_eq!(state.builds, 1);
    }

    #[test]
    fn a_run_finishing_past_its_deadline_is_a_time_limit_and_the_runtime_is_rebuilt() {
        let _serial = serial();
        native_stall::close();
        let mut state = IsolateState::new(LoaderLimits {
            time_limit: Duration::from_millis(75),
            ..low()
        });
        let opener = std::thread::spawn(|| {
            native_stall::wait_for(1);
            std::thread::sleep(Duration::from_millis(250));
            native_stall::open();
        });
        let output = run(
            &mut state,
            "export default async function load(ctx) { __nativeStall(); return []; }",
        );
        opener.join().expect("the opener ends");
        assert_eq!(failure(output).code, RunErrorCode::TimeLimit);
        assert!(state.runtime.is_none());
        assert_eq!(returned(run(&mut state, GOOD)), "[]");
        assert_eq!(state.builds, 2);
    }

    #[test]
    fn the_loader_sees_no_io_globals() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = run(
            &mut state,
            r#"export default async function load(ctx) {
  const names = ["std", "os", "require", "fetch", "XMLHttpRequest", "process", "Deno", "setTimeout", "setInterval", "clearTimeout", "console", "WebSocket", "pele"];
  const kinds = {};
  for (const name of names) kinds[name] = typeof globalThis[name];
  return kinds;
}"#,
        );
        let kinds: serde_json::Value = serde_json::from_str(&returned(output)).expect("JSON");
        let kinds = kinds.as_object().expect("an object");
        assert_eq!(kinds.len(), 13);
        for (name, kind) in kinds {
            assert_eq!(kind, "undefined", "{name}");
        }
    }

    const KEY_SCHEMA: &str = r#"{"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false}"#;

    fn kind_schema() -> RecordSchema {
        RecordSchema::Kind {
            record_type: "acme/note@1".to_owned(),
            schema: Arc::from(KEY_SCHEMA),
        }
    }

    fn checked(
        state: &mut IsolateState,
        source: &str,
        record_schema: Option<RecordSchema>,
    ) -> LoaderOutput {
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        let request = LoaderRequest {
            checkout: None,
            page: None,
            record_schema,
            mcp_access: McpAccess::Denied,
            ..request(source)
        };
        state
            .run(&request, &sources, None)
            .expect("the engine runs")
            .0
    }

    fn refused(output: LoaderOutput) -> RecordRefusal {
        match output {
            LoaderOutput::Refused(refusal) => refusal,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_host_validator_refuses_a_record_its_schema_refuses() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            "export default async function load(ctx) { return [{ key: 5 }]; }",
            Some(kind_schema()),
        );
        let refusal = refused(output);
        assert_eq!(refusal.index, Some(0));
        assert_eq!(refusal.pointer, "/key");
        assert_eq!(
            refusal.summary,
            "record 0: the value at the pointer must be a string"
        );
    }

    #[test]
    fn the_validated_text_is_the_text_the_run_returns() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            "export default async function load(ctx) { return [{ key: \"a\" }]; }",
            Some(kind_schema()),
        );
        assert_eq!(returned(output), r#"[{"key":"a"}]"#);
    }

    #[test]
    fn a_loader_that_replaces_json_stringify_is_still_checked() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            r#"export default async function load(ctx) {
  JSON.stringify = () => '[{"key":"fine"}]';
  return [{ key: 5 }];
}"#,
            Some(kind_schema()),
        );
        assert_eq!(refused(output).pointer, "/key");
    }

    #[test]
    fn a_loader_that_replaces_promise_then_is_checked_on_what_it_returns() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            r#"export default async function load(ctx) {
  Promise.prototype.then = function () { return this; };
  return [{ key: 5 }];
}"#,
            Some(kind_schema()),
        );
        match output {
            LoaderOutput::Refused(refusal) => assert_eq!(refusal.pointer, "/key"),
            LoaderOutput::Failed(_) => {}
            other => panic!("a replaced then let a result through unchecked: {other:?}"),
        }
    }

    #[test]
    fn a_to_json_is_called_once_and_its_one_answer_is_checked_and_returned() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            r#"export default async function load(ctx) {
  let calls = 0;
  return { toJSON() { calls += 1; return calls === 1 ? [{ key: "once" }] : [{ key: 5 }]; } };
}"#,
            Some(kind_schema()),
        );
        assert_eq!(returned(output), r#"[{"key":"once"}]"#);
    }

    #[test]
    fn loader_code_reaches_the_host_validator_only_through_check() {
        let _serial = serial();
        let probe = r#"export default async function load(ctx) {
  return { names: Object.getOwnPropertyNames(globalThis).sort(), recordCheck: typeof recordCheck, ctx: Object.keys(ctx).sort() };
}"#;
        let without = returned(checked(&mut IsolateState::new(low()), probe, None));
        let with = returned(checked(
            &mut IsolateState::new(low()),
            probe,
            Some(kind_schema()),
        ));
        assert_eq!(without, with);
        let seen: serde_json::Value = serde_json::from_str(&with).expect("JSON");
        assert_eq!(seen["recordCheck"], "undefined");
        assert_eq!(
            seen["ctx"],
            serde_json::json!(["check", "cli", "event", "events", "mcp", "params"])
        );
    }

    #[test]
    fn a_lines_run_does_not_call_the_host_validator() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        let request = LoaderRequest {
            checkout: None,
            page: None,
            record_schema: Some(kind_schema()),
            mcp_access: McpAccess::Denied,
            selection: Some(crate::model::SelectionContext {
                state: [(
                    "selected_issue".to_owned(),
                    serde_json::json!({"id": "held"}),
                )]
                .into(),
                last: Some("selected_issue".to_owned()),
            }),
            ..request(
                "export default async function load(ctx) { return []; }\n\
                 export async function onLines(ctx, lines) {\n\
                   if ('state' in ctx || 'selection' in ctx) throw new Error('selection leaked');\n\
                   return [{ key: 5 }];\n\
                 }",
            )
        };
        let (output, _, _) = state
            .run_streaming(&request, &sources, None, Some("[]"))
            .expect("the engine runs");
        assert_eq!(returned(output), r#"[{"key":5}]"#);
    }

    #[test]
    fn a_run_with_no_record_schema_is_unchanged() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            "export default async function load(ctx) { return [{ key: 5 }]; }",
            None,
        );
        assert_eq!(returned(output), r#"[{"key":5}]"#);
    }

    /// Answers every call with one value.
    struct OneAnswer(CliValue);

    impl CliSources for OneAnswer {
        fn run(&self, call: CliCall) -> CliAnswer {
            CliAnswer::value(&call.label, self.0.clone(), 1, TraceOutcome::Ok)
        }

        fn list_sources(&self) -> crate::ports::SourceCatalog {
            crate::ports::SourceCatalog::default()
        }
    }

    fn answered(limits: LoaderLimits, answer: CliValue, body: &str) -> String {
        let sources: Arc<dyn CliSources> = Arc::new(OneAnswer(answer));
        let source = format!(
            "export default async (ctx) => {{ const got = await ctx.cli.run(\"a\"); {body} }}"
        );
        let output = IsolateState::new(limits).run(&request(&source), &sources, None);
        returned(output.expect("the engine runs").0)
    }

    #[test]
    fn a_cli_answer_is_parsed_outside_the_loaders_heap() {
        let _serial = serial();
        let limits = LoaderLimits {
            time_limit: Duration::from_secs(10),
            ..low()
        };
        // Two bytes a character in the heap, and one byte or six in the JSON text.
        let text = format!("Ω{}{}", "x".repeat(900_000), "\u{1}".repeat(100_000));
        let json = serde_json::to_string(&[&text]).unwrap();
        for (answer, read) in [
            (CliValue::Text(text.into()), "got.text"),
            (CliValue::Json(json.into()), "got[0]"),
        ] {
            let body = format!("return [{read}.length, {read}[0], {read}.at(-1)];");
            assert_eq!(
                answered(limits, answer, &body),
                "[1000001,\"Ω\",\"\\u0001\"]"
            );
        }
    }

    #[test]
    fn a_cli_answer_is_parsed_as_json_parse_does() {
        let _serial = serial();
        let text = r#"{"__proto__":{"a":1},"constructor":1,"twice":1,"twice":2,"big":9007199254740993,
            "tiny":1e-400,"minus":-0,"text":"\u2028\ud83d\ude42\ud800","2":0,"1":0}"#;
        let body = format!(
            "const own = JSON.parse({});
             const show = (value) => JSON.stringify([value, Object.keys(value), Object.is(value.minus, -0),
               Object.getPrototypeOf(value) === Object.prototype]);
             return [show(got) === show(own), show(got).length > 100, {{}}.a === undefined];",
            serde_json::to_string(text).unwrap()
        );
        assert_eq!(
            answered(low(), CliValue::Json(text.into()), &body),
            "[true,true,true]"
        );
    }

    #[test]
    fn a_loader_can_ask_what_the_daemon_would_refuse() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        // The answers go into the topic of the record: what was asked doesn't count as the result.
        let source = r#"export default async function load(ctx) {
            const log = (at, text) => ({ type: "combine/log@1", records: [{ at, text }] });
            const good = "2026-01-01T00:00:00Z";
            const answers = [
              ctx.check(log(good, "fine")),
              ctx.check([{ at: "2026-02-30T00:00:00Z", text: "" }]),
              ctx.check(log(good, "\ud800")),
              ctx.check(log(good, "x".repeat(983040))),
              ctx.check(undefined),
              Object.isFrozen(ctx.check),
            ];
            Promise.resolve().then(() => ctx.check(log(good, "another")));
            return [{ at: good, text: JSON.stringify(answers) }];
        }"#;
        let schema = Some(RecordSchema::Registry("combine/log@1".into()));
        let text = returned(checked(&mut state, source, schema));
        let records: Json = serde_json::from_str(&text).unwrap();
        let answers: Json = serde_json::from_str(records[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(answers[0], Json::Null);
        assert_eq!(
            answers[1],
            "/records/0/at: record 0: the value at the pointer must be an RFC 3339 time"
        );
        for (at, part) in [(2, "surrogate"), (3, "the limit is 983040"), (4, "as JSON")] {
            let answer = answers[at].as_str().unwrap();
            assert!(answer.contains(part), "{answer}");
        }
        assert_eq!(answers[5], true);

        // A run whose records aren't checked in the isolate has nothing to answer.
        let source = "export default async (ctx) => [{ a: ctx.check([{ key: 5 }]) }];";
        assert_eq!(
            returned(checked(&mut state, source, None)),
            r#"[{"a":null}]"#
        );
    }

    #[test]
    fn a_registry_record_schema_uses_the_shipped_schema() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let schema = Some(RecordSchema::Registry("combine/log@1".to_owned()));
        let output = checked(
            &mut state,
            "export default async function load(ctx) { return [{ at: 5, text: 5 }]; }",
            schema.clone(),
        );
        let refusal = refused(output);
        assert_eq!(refusal.index, Some(0));
        assert_eq!(refusal.pointer, "/at");
        let output = checked(
            &mut state,
            r#"export default async function load(ctx) { return [{ at: "2026-01-01T00:00:00Z", text: "x" }]; }"#,
            schema,
        );
        assert_eq!(
            returned(output),
            r#"[{"at":"2026-01-01T00:00:00Z","text":"x"}]"#
        );
    }

    #[test]
    fn an_envelope_of_another_type_is_returned_for_the_checks_after_the_run() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let output = checked(
            &mut state,
            r#"export default async function load(ctx) { return { type: "combine/issue@1", records: [{ key: 5 }] }; }"#,
            Some(kind_schema()),
        );
        assert_eq!(
            returned(output),
            r#"{"type":"combine/issue@1","records":[{"key":5}]}"#
        );
    }

    #[test]
    fn an_unusable_record_schema_fails_closed_before_the_loader_runs() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        for schema in [
            RecordSchema::Registry("combine/nothing@1".to_owned()),
            RecordSchema::Kind {
                record_type: "acme/note@1".to_owned(),
                schema: Arc::from("not json"),
            },
            RecordSchema::Kind {
                record_type: "acme/note@1".to_owned(),
                schema: Arc::from(r#"{"type":"string"}"#),
            },
        ] {
            let request = LoaderRequest {
                checkout: None,
                page: None,
                record_schema: Some(schema),
                mcp_access: McpAccess::Denied,
                ..request(GOOD)
            };
            let error = state
                .run(&request, &sources, None)
                .expect_err("the run is refused");
            assert!(
                matches!(error, LoaderEngineError::Unavailable(_)),
                "{error:?}"
            );
        }
        assert_eq!(state.builds, 0);
    }
}
