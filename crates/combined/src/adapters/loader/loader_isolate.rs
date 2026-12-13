//! A loader worker: one QuickJS runtime under the caps, a fresh context per run, and the loop
//! that serves the runs the engine hands it in order. With engine.rs, one of the two files that
//! name the JS engine.

use std::cell::RefCell;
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
use super::loader_engine::{classify, Caught, Ending, LoaderLimits, Raw, Settled, Stage};
use crate::core::{on_answer, select_recent, OnAnswer};
use crate::model::SpaceId;
use crate::ports::{
    CliAnswer, CliCall, CliError, CliErrorCode, CliSources, CliValue, LoaderEngineError,
    LoaderEvents, LoaderOutput, LoaderRequest, McpAccess, McpArguments, McpCall, McpFailure,
    McpSources, McpTool, RunFence, StreamRefusal, StreamRequest, StreamSpec, Trace, TraceEntry,
    TraceKind, TraceOutcome, MCP_VALUE_MAX_BYTES, MCP_VALUE_MAX_DEPTH, RUN_MARGIN_MS,
};

/// Evaluated in each fresh context before the loader, so it closes over the builtins it uses.
/// It gives `load` a `ctx` of a frozen copy of `params`, a frozen `cli`, whose `run` calls the
/// host function `cliHost(label, argsText)`, the run's triggering `event` (deep-frozen, or `null`)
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
/// `ctx.page`, and without it reading `ctx.page` throws.
///
/// It first replaces the builtins whose native code QuickJS can't interrupt and that a loader
/// can do without: `normalize` throws, and `localeCompare` compares code points in JS, which the
/// time limit stops, rather than normalizing both strings first.
const RUNNER_SOURCE: &str = r#"(function () {
  "use strict";
  const { parse, stringify } = JSON;
  const { freeze, keys, defineProperty, create, getPrototypeOf, setPrototypeOf,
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
      stream: function stream(label, args) {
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
        const answer = parse(streamHost(shapeOk ? label : "", shapeOk ? argsText : "", shapeOk));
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
        const answer = parse(cliHost(label, argsText));
        if (answer.ok) return answer.kind === "json" ? answer.value : { text: answer.text };
        throw sourceError(answer.code, answer.message);
      },
    });
  }
  // Copy only JSON data, without calling getters or letting toJSON, sparse arrays, coercion
  // or prototype changes silently replace values. The depth cap also excludes cycles.
  function mcpArgs(args, maxBytes, maxDepth) {
    const invalid = {};
    let remaining = maxBytes;
    function charge(count) {
      remaining -= count;
      if (remaining < 0) throw invalid;
    }
    function copy(value, depth) {
      charge(1);
      if (value === null || typeof value === "boolean") return value;
      if (typeof value === "string") {
        charge(value.length);
        return value;
      }
      if (typeof value === "number" && isFinite(value)) return value;
      if (typeof value !== "object" || depth > maxDepth) throw invalid;
      const array = isArray(value);
      const proto = getPrototypeOf(value);
      if (proto !== null && proto !== (array ? arrayProto : objectProto)) throw invalid;
      const names = ownKeys(value);
      const result = array ? setPrototypeOf([], null) : create(null);
      function field(name) {
        const entry = getOwnPropertyDescriptor(value, name);
        if (!entry || !entry.enumerable || !apply(hasOwn, entry, ["value"])) throw invalid;
        return copy(entry.value, depth + 1);
      }
      if (array) {
        const length = getOwnPropertyDescriptor(value, "length").value;
        if (!isInteger(length) || length < 0 || names.length !== length + 1) throw invalid;
        for (let i = 0; i < length; i += 1) result[i] = field(i);
      } else {
        for (let i = 0; i < names.length; i += 1) {
          const name = names[i];
          if (typeof name !== "string") throw invalid;
          charge(name.length);
          result[name] = field(name);
        }
      }
      return result;
    }
    try {
      if (args === null || typeof args !== "object" || isArray(args)) return undefined;
      const text = stringify(copy(args, 1));
      return text.length <= maxBytes ? text : undefined;
    } catch (error) {
      let oom = false;
      try { oom = error instanceof Internal && error.message === "out of memory"; } catch {}
      if (oom) throw error;
      return undefined;
    }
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
  function eventsError() {
    const error = new ErrorOf(UNDECLARED);
    defineProperty(error, "name", { value: "EventsError", writable: true, enumerable: false, configurable: true });
    defineProperty(error, "code", { value: "undeclared_topic", writable: true, enumerable: false, configurable: true });
    return error;
  }
  function eventsOf(event, eventsOn, eventsRecent) {
    return freeze({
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
  return function run(load, paramsText, eventText, cliHost, eventsOn, eventsRecent, streamHost, linesText, recordCheck, selectionText, pageText, mcpHost) {
    const triggered = parse(eventText);
    let event = null;
    if (triggered !== null) {
      event = triggered.event;
      event.coalesced = triggered.coalesced;
      deepFreeze(event);
    }
    const members = { params: deepFreeze(parse(paramsText)), cli: cliOf(cliHost, streamHost), mcp: mcpOf(mcpHost), event, events: eventsOf(event, eventsOn, eventsRecent) };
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
          throw new Type("ctx." + key + " isn't available: in this release a loader's ctx has only params, cli, mcp, event and events");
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
}

#[derive(Clone)]
pub(super) struct McpHostSources {
    pub(super) mcp: Arc<dyn McpSources>,
    pub(super) runtime: tokio::runtime::Handle,
}

/// One run as the worker receives it: the loader and the space its CLI sources run in.
pub(super) struct WorkerRequest {
    pub(super) request: LoaderRequest,
    pub(super) space: Option<SpaceId>,
    /// A scheduled run's fence, claimed as the worker starts the run.
    pub(super) fence: Option<RunFence>,
    /// The JSON text of the lines an `onLines` run maps; `None` for a `load` run.
    pub(super) lines: Option<String>,
}

/// Called on a worker between receiving a run and deciding to start it; tests pause there.
pub(super) type StartHook = Arc<dyn Fn() + Send + Sync>;

/// What a worker answers: the run's output, the calls it made and the stream it asked for.
pub(super) type WorkerOutput =
    Result<(LoaderOutput, Trace, Option<StreamRequest>), LoaderEngineError>;

/// Runs on a loader worker thread with a runtime of its own: passes the output of each request
/// in `requests` to `answer`, in order, until the channel closes or `answer` returns false. A
/// given-up worker finds its requests closed once its stuck call returns, and ends; the engine
/// drops its late answer.
pub(super) fn work(
    limits: LoaderLimits,
    sources: &Arc<dyn CliSources>,
    mcp: Option<McpHostSources>,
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
            state.run_streaming(&request, sources, space, lines.as_deref())
        };
        if !answer(output) {
            break;
        }
    }
}

fn build(limits: &LoaderLimits) -> Result<LoaderRuntime, String> {
    let rt =
        Runtime::new().map_err(|error| format!("cannot create the loader runtime: {error}"))?;
    rt.set_memory_limit(limits.memory_limit);
    rt.set_max_stack_size(JS_STACK_LIMIT);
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
    /// Whether the module exports an `onLines` function.
    on_lines: bool,
}

/// The host side of the loader's source calls.
struct SourceHost {
    sources: Arc<dyn CliSources>,
    space: Option<SpaceId>,
    /// The labels the run may call; `None` filters nothing.
    allowed: Option<Arc<BTreeSet<String>>>,
    mcp: Option<McpHostSources>,
    mcp_access: McpAccess,
    /// The run's deadline, in nanoseconds after `origin`.
    due: u64,
    origin: Instant,
    /// Whether the run may call `ctx.cli.stream`.
    may_stream: bool,
    record: Rc<RefCell<HostRecord>>,
}

const STREAM_UNAVAILABLE: &str =
    "ctx.cli.stream is available only in load, in a plugin panel whose type produces combine/log@1";
const STREAM_ONCE: &str = "ctx.cli.stream can be called once per run";
const STREAM_BAD_ARGS: &str = "ctx.cli.stream takes a label string and an args object of the source's slots (omit args for a source with none)";

impl SourceHost {
    /// Answers `ctx.cli.stream(label, …)` as JSON text: `{"ok":true}`, `{"ok":false,
    /// "type":true,"message":..}` for a `TypeError`, or `{"ok":false,"code":..,"message":..}`
    /// for a `SourceError`. The call checks only and starts nothing.
    fn stream(&self, label: &str, args: &str, shape_ok: bool) -> String {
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
        if !self.may_stream {
            return type_error(STREAM_UNAVAILABLE);
        }
        let mut record = self.record.borrow_mut();
        if std::mem::replace(&mut record.stream_called, true) {
            return type_error(STREAM_ONCE);
        }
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
            Err(CliError { code, message }) => {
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
        match sources.runtime.block_on(sources.mcp.call(McpCall {
            space: space.clone(),
            approved,
            arguments,
            entered_at,
            loader_deadline: self.origin + Duration::from_nanos(self.due),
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

/// The host side of `ctx.events`: the run's declared topics and the ring events it may read.
struct EventsHost {
    events: LoaderEvents,
    /// The run's record, where each `recent` call leaves its trace entries.
    record: Rc<RefCell<HostRecord>>,
}

impl EventsHost {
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
        move |label: String, args: String| -> String { host.call(label, args) }
    }) {
        Ok(cli) => cli,
        Err(error) => return Raw::Threw(Stage::Setup, caught_from(ctx, error)),
    };
    let stream = match Function::new(ctx.clone(), {
        let host = Rc::clone(&host);
        move |label: String, args: String, shape_ok: bool| -> String {
            host.stream(&label, &args, shape_ok)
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
    let mut arguments = Args::new(ctx.clone(), 12);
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
        .and_then(|()| arguments.push_arg(mcp));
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
    pub(super) fn run_streaming(
        &mut self,
        request: &LoaderRequest,
        sources: &Arc<dyn CliSources>,
        space: Option<SpaceId>,
        lines: Option<&str>,
    ) -> Result<(LoaderOutput, Trace, Option<StreamRequest>), LoaderEngineError> {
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
        let limits = self.limits.for_run(lines.is_some());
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
            allowed: request
                .allowed_cli
                .as_ref()
                .map(|labels| Arc::new(labels.iter().cloned().collect())),
            mcp: self.mcp.clone(),
            mcp_access: request.mcp_access.clone(),
            due,
            origin: runtime.origin,
            may_stream: request.may_stream && lines.is_none(),
            record: Rc::clone(&record),
        };
        let events = EventsHost {
            events: request.events.clone(),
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
        let late = u64::try_from(runtime.origin.elapsed().as_nanos()).unwrap_or(u64::MAX) >= due;
        runtime.deadline.store(0, Ordering::Relaxed);
        let malloc = usize::try_from(runtime.rt.memory_usage().malloc_size).unwrap_or(0);
        let heap_near_limit = malloc + OOM_MARGIN >= self.limits.memory_limit;
        drop(context);
        runtime.rt.run_gc();
        let interrupted = late || runtime.interrupted.load(Ordering::Relaxed);
        let (mut output, ending) = classify(raw, interrupted, heap_near_limit, &limits);
        if let Some(validator) = &validator {
            output = validator.verdict(output);
        }
        if ending == Ending::Keep && !job_failed && !runtime.rt.is_job_pending() {
            self.runtime = Some(runtime);
        }
        let stream = match (&output, record.stream) {
            (LoaderOutput::Failed(_) | LoaderOutput::Refused(_), _) | (_, None) => None,
            (_, Some(spec)) => Some(StreamRequest {
                spec,
                on_lines: record.on_lines,
            }),
        };
        Ok((output, record.trace, stream))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::serial;
    use super::*;
    use crate::ports::{LoaderFailure, NoCliSources, RecordRefusal, RecordSchema, RunErrorCode};

    const GOOD: &str = "export default async function load(ctx) { return []; }";

    fn request(source: &str) -> LoaderRequest {
        LoaderRequest {
            page: None,
            source: source.to_owned(),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            may_stream: false,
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
                    "keys": ["cli", "event", "events", "mcp", "params", "selection", "state"],
                }),
                None => json!({
                    "state": "unavailable", "selection": null,
                    "keys": ["cli", "event", "events", "mcp", "params"],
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
    fn loader_code_cannot_reach_the_host_validator() {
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
            serde_json::json!(["cli", "event", "events", "mcp", "params"])
        );
    }

    #[test]
    fn a_lines_run_does_not_call_the_host_validator() {
        let _serial = serial();
        let mut state = IsolateState::new(low());
        let sources: Arc<dyn CliSources> = Arc::new(NoCliSources);
        let request = LoaderRequest {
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
