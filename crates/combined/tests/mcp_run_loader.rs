#![cfg(feature = "test-support")]
//! `run_loader` over a real MCP channel and the real loader engine: a run's reply, no panel made,
//! a run stopped at its time cap followed by a good one, the `ctx` error and the audit line.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::time::Duration;

use combined::adapters::loader::LoaderLimits;
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{PanelRig, PanelServerConfig};
use serde_json::{json, Value};

const LOG_LOADER: &str = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text: ctx.params.text }]);
}"#;

fn rig_and_wire(loader: LoaderLimits, era: Era) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        loader,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();
    (rig, wire)
}

fn log_arguments(source: &str) -> Value {
    json!({"source": source, "type": "combine/log@1", "params": {"text": "hello"}})
}

fn run_loader_runs_a_real_loader_and_makes_no_panel(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let before = wire.tool("list_panels", json!({}));
    let run = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok");
    assert_eq!(run.body["type"], "combine/log@1");
    assert_eq!(run.body["counts"], json!({"records": 1, "errors": 0}));
    assert_eq!(run.body["as_of"], "2023-11-14T22:13:20.000Z");
    assert_eq!(
        run.body["records"],
        json!([{"at": "2023-11-14T22:00:00Z", "text": "hello"}])
    );
    assert_eq!(run.body["trace"], json!({"entries": [], "dropped": 0}));
    let after = wire.tool("list_panels", json!({}));
    assert_eq!(before.body, after.body);
    assert!(rig.list_ids().is_empty());
}

both_eras!(run_loader_runs_a_real_loader_and_makes_no_panel);

fn a_loader_over_its_time_cap_fails_and_the_next_runs(era: Era) {
    let (_rig, mut wire) = rig_and_wire(
        LoaderLimits {
            time_limit: Duration::from_millis(300),
            ..LoaderLimits::default()
        },
        era,
    );
    let spin = "export default async function load(ctx) { for (;;) {} }";
    let stopped = wire.tool("run_loader", log_arguments(spin));
    assert!(!stopped.is_error, "{:?}", stopped.body);
    assert_eq!(stopped.body["outcome"], "failed");
    assert_eq!(stopped.body["error"]["code"], "time_limit");
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(a_loader_over_its_time_cap_fails_and_the_next_runs);

fn ctx_cli_with_an_empty_allowlist_is_not_approved(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) { return ctx.cli.run("git"); }"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    assert_eq!(run.body["error"]["code"], "not_approved");
    assert_eq!(
        run.body["trace"],
        json!({"entries": [{"kind": "cli", "label": "not approved", "outcome": "denied"}], "dropped": 0})
    );
}

both_eras!(ctx_cli_with_an_empty_allowlist_is_not_approved);

fn the_audit_line_is_written_without_the_source(era: Era) {
    const MARKER: &str = "SECRET-MARKER-154";
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = format!("// {MARKER}\n{LOG_LOADER}");
    let arguments = json!({"source": source, "type": "combine/log@1", "params": {"text": MARKER}});
    let run = wire.tool("run_loader", arguments);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    let lines = rig.audit.lines();
    assert_eq!(
        lines,
        [format!(
            "mcp run_loader space={:?} slot=null type=\"combine/log@1\" outcome=ok records=1 errors=0",
            rig.space.0
        )]
    );
    assert!(lines.iter().all(|line| !line.contains(MARKER)), "{lines:?}");
}

both_eras!(the_audit_line_is_written_without_the_source);

fn a_string_cut_inside_an_emoji_names_its_record_and_pointer(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  const at = "2023-11-14T22:00:00Z";
  return ok("combine/log@1", [{ at, text: "fine" }, { at, text: "\u{1F600} cut".slice(0, 1) }]);
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(
        error["message"],
        "record 1: the value at the pointer holds a string with a lone UTF-16 surrogate, as when \
         a string is cut inside an emoji; JSON text can't carry one"
    );
    assert_eq!(error["index"], 1);
    assert_eq!(error["pointer"], "/text");
    assert_eq!(error["loader_message"], Value::Null);
}

both_eras!(a_string_cut_inside_an_emoji_names_its_record_and_pointer);

fn the_host_validator_reports_a_refused_record_before_the_checks_after_the_run(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  return { type: "combine/log@1", records: [{ at: 5, text: 5 }], as_of: "2999-01-01T00:00:00Z" };
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(error["index"], 0);
    assert_eq!(error["pointer"], "/at");
    assert_eq!(
        error["message"],
        "record 0: the value at the pointer must be a string"
    );
    assert_eq!(error["loader_message"], Value::Null);
}

both_eras!(the_host_validator_reports_a_refused_record_before_the_checks_after_the_run);

fn an_envelope_of_another_record_type_is_still_reported_at_type(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  return { type: "combine/issue@1", records: [{ at: 5, text: 5 }] };
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(error["index"], Value::Null);
    assert_eq!(error["pointer"], "/type");
    assert_eq!(
        error["message"],
        "the value at the pointer must be the declared record type, combine/log@1"
    );
}

both_eras!(an_envelope_of_another_record_type_is_still_reported_at_type);

fn a_result_nested_too_deep_to_write_says_so_not_a_cycle(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  let deep = [];
  for (let i = 0; i < 20000; i += 1) deep = [deep];
  return deep;
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(
        error["message"],
        "the loader's result can't be written as JSON: writing it ran out of stack, so it nests \
         far deeper than the 32 levels a result may have, or a toJSON recursed without end"
    );
    assert_eq!(error["index"], Value::Null);
    assert_eq!(error["loader_message"], Value::Null);
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(a_result_nested_too_deep_to_write_says_so_not_a_cycle);

const ON_LINES: &str = r#"export default async function load(ctx) { throw new Error("load ran"); }
export async function onLines(ctx, lines) {
  return lines.map(line => ({ at: line.at, text: ctx.params.prefix + line.text, level: "info" }));
}"#;

fn lines_arguments(source: &str, lines: Value) -> Value {
    json!({"source": source, "type": "combine/log@1", "params": {"prefix": "> "}, "lines": lines})
}

fn run_loader_maps_sample_lines_through_on_lines(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let run = wire.tool(
        "run_loader",
        lines_arguments(ON_LINES, json!(["one", "two\u{1b}[0m"])),
    );
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(run.body["counts"], json!({"records": 2, "errors": 0}));
    assert_eq!(
        run.body["records"],
        json!([
            {"at": "2023-11-14T22:13:20.000Z", "text": "> one", "level": "info"},
            {"at": "2023-11-14T22:13:20.000Z", "text": "> two\\u001B[0m", "level": "info"},
        ])
    );
    assert_eq!(run.body["trace"], json!({"entries": [], "dropped": 0}));
    assert!(rig.list_ids().is_empty());
}

both_eras!(run_loader_maps_sample_lines_through_on_lines);

fn run_loader_lines_answer_as_a_stream_would_take_them(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let mapper = |body: &str| format!("export async function onLines(ctx, lines) {{ {body} }}");
    let none = wire.tool(
        "run_loader",
        lines_arguments(&mapper("return undefined;"), json!(["a"])),
    );
    assert_eq!(none.body["outcome"], "ok", "{:?}", none.body);
    assert_eq!(none.body["counts"], json!({"records": 0, "errors": 0}));

    let at = r#"{ at: "2023-11-14T22:00:00Z", text: "x" }"#;
    for (body, message) in [
        (
            format!("return Array.from({{ length: 101 }}, () => ({at}));"),
            "onLines returned 101 records; a batch maps to at most 100",
        ),
        (
            format!("return {{ records: [{at}] }};"),
            "onLines must return an array of at most 100 records, or undefined for none",
        ),
    ] {
        let run = wire.tool("run_loader", lines_arguments(&mapper(&body), json!(["a"])));
        assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
        assert_eq!(run.body["error"]["code"], "invalid_output");
        assert_eq!(run.body["error"]["message"], message);
    }

    let bad = wire.tool(
        "run_loader",
        lines_arguments(&mapper(r#"return [{ text: "no at" }];"#), json!(["a"])),
    );
    assert_eq!(
        bad.body["error"]["code"], "invalid_output",
        "{:?}",
        bad.body
    );

    let missing = wire.tool("run_loader", lines_arguments(LOG_LOADER, json!(["a"])));
    assert_eq!(missing.body["error"]["code"], "loader_error");
    assert_eq!(
        missing.body["error"]["message"],
        "the loader exports no onLines function"
    );
}

both_eras!(run_loader_lines_answer_as_a_stream_would_take_them);

fn run_loader_lines_have_the_stream_lanes_time_limit(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let spin = "export async function onLines(ctx, lines) { for (;;) {} }";
    let started = std::time::Instant::now();
    let run = wire.tool("run_loader", lines_arguments(spin, json!(["a"])));
    assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
    assert_eq!(run.body["error"]["code"], "time_limit");
    assert_eq!(
        run.body["error"]["message"],
        "the loader ran past the time limit (100ms) and was stopped"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(run_loader_lines_have_the_stream_lanes_time_limit);

fn run_loader_refuses_null_lines_and_runs_neither_export(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let run = wire.tool(
        "run_loader",
        json!({"source": ON_LINES, "type": "combine/log@1", "params": {"prefix": "> "}, "lines": null}),
    );
    assert!(run.is_error, "{:?}", run.body);
    assert_eq!(
        run.body["error"]["code"], "invalid_arguments",
        "{:?}",
        run.body
    );
    let lines = rig.audit.lines();
    assert_eq!(
        lines,
        [format!(
            "mcp run_loader space={:?} slot=null type=null error=invalid_arguments",
            rig.space.0
        )]
    );
}

both_eras!(run_loader_refuses_null_lines_and_runs_neither_export);

fn on_lines_output_over_the_depth_cap_says_so(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let deep = "export async function onLines(ctx, lines) { \
        let deep = []; for (let i = 0; i < 200; i += 1) deep = [deep]; return deep; }";
    let run = wire.tool("run_loader", lines_arguments(deep, json!(["a"])));
    assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
    assert_eq!(run.body["error"]["code"], "invalid_output");
    assert_eq!(
        run.body["error"]["message"],
        "the result nests deeper than 32 levels"
    );
}

both_eras!(on_lines_output_over_the_depth_cap_says_so);

const PAGED_LOADER: &str = r#"import { ok, ref } from "@combine/loader";
export default async function load(ctx) {
  const issue = {
    ref: ref("github", "github.com", "o/r", "1"),
    title: "T",
    state: "Open",
    native_state: "open",
    url: "https://example.com/1",
    assignees: [],
    labels: [],
    updated_at: "2023-11-14T22:00:00Z",
  };
  return ok("combine/issue@1", [issue], { page: { next_cursor: ctx.page.cursor === null ? "c1" : "x", truncated: false } });
}"#;

fn run_loader_gives_a_paged_loader_a_null_cursor(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let paged = json!({
        "source": PAGED_LOADER,
        "type": "combine/issue@1",
        "paging": {"mode": "append", "key": "/ref"},
    });
    let run = wire.tool("run_loader", paged);
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(run.body["page"]["next_cursor"], "c1");

    let unpaged = json!({"source": PAGED_LOADER, "type": "combine/issue@1"});
    let run = wire.tool("run_loader", unpaged);
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    assert_eq!(run.body["error"]["code"], "loader_error");
}

both_eras!(run_loader_gives_a_paged_loader_a_null_cursor);
