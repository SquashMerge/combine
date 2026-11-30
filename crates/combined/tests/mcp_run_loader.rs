#![cfg(feature = "test-support")]
//! `run_loader` over a real MCP channel and the real loader engine: a run's reply, no panel made,
//! a run stopped at its time cap followed by a good one, the `ctx` error and the audit line.

mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::time::Duration;

use combined::adapters::loader::LoaderLimits;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{PanelRig, PanelServerConfig};
use serde_json::{json, Value};

const LOG_LOADER: &str = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text: ctx.params.text }]);
}"#;

fn rig_and_wire(loader: LoaderLimits) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        loader,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig));
    wire.wait_loaded();
    (rig, wire)
}

fn log_arguments(source: &str) -> Value {
    json!({"source": source, "type": "combine/log@1", "params": {"text": "hello"}})
}

#[test]
fn run_loader_runs_a_real_loader_and_makes_no_panel() {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default());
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

#[test]
fn a_loader_over_its_time_cap_fails_and_the_next_runs() {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits {
        time_limit: Duration::from_millis(300),
        ..LoaderLimits::default()
    });
    let spin = "export default async function load(ctx) { for (;;) {} }";
    let stopped = wire.tool("run_loader", log_arguments(spin));
    assert!(!stopped.is_error, "{:?}", stopped.body);
    assert_eq!(stopped.body["outcome"], "failed");
    assert_eq!(stopped.body["error"]["code"], "time_limit");
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

#[test]
fn ctx_cli_fails_with_loader_error_and_a_clear_message() {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default());
    let source =
        r#"export default async function load(ctx) { return ctx.cli.run("git", ["status"]); }"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    assert_eq!(run.body["error"]["code"], "loader_error");
    let message = run.body["error"]["loader_message"].as_str().unwrap();
    assert!(message.contains("ctx.cli isn't available"), "{message}");
}

#[test]
fn the_audit_line_is_written_without_the_source() {
    const MARKER: &str = "SECRET-MARKER-154";
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default());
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

#[test]
fn a_string_cut_inside_an_emoji_names_its_record_and_pointer() {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default());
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

#[test]
fn a_result_nested_too_deep_to_write_says_so_not_a_cycle() {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default());
    let source = r#"export default async function load(ctx) {
  let deep = [];
  for (let i = 0; i < 200000; i += 1) deep = [deep];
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
