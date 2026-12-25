//! `run_loader` through the real `combine mcp` shim, the daemon's wire channel, the MCP server,
//! the real loader engine and the result validator, in one path (M3-L1 AC1 to AC9). A run that
//! passes, one that breaks its schema, and ones the caps stop; none makes a panel.

mod shim_support;

use std::time::Duration;

use combined::adapters::loader::LoaderLimits;
use combined::rpc::ServeOptions;
use serde_json::{json, Value};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const ISSUE_TYPE: &str = "combine/issue@1";
const SECRET: &str = "SECRET-TEXT-154-DO-NOT-ECHO";

fn server_with(loader: LoaderLimits) -> PanelServer {
    let server = PanelServer::start(PanelServerConfig {
        options: ServeOptions {
            mcp_wait: Duration::from_millis(200),
            mcp_poll: Duration::from_millis(10),
            ..ServeOptions::default()
        },
        diagram: TestDiagramCheck::Fake,
        loader,
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
}

fn shim_for(server: &PanelServer) -> Shim {
    let mut shim = Shim::spawn(server, ShimEnv::new(server));
    shim.wait_loaded();
    shim
}

fn assert_no_panel(shim: &mut Shim) {
    let listed = shim.call_tool("list_panels", json!({}));
    assert!(!listed.is_error, "{listed:?}");
    assert_eq!(listed.body["panels"], json!([]), "{}", listed.body);
    assert_eq!(listed.body["count"], 0, "{}", listed.body);
}

const ISSUE_LOADER: &str = r#"import { ok, ref, link, issueKeys } from "@combine/loader";
export default async function load(ctx) {
  await Promise.resolve();
  const keys = issueKeys("fixes " + ctx.params.text, ["PROJ"]);
  const mine = ref("GitHub", "GitHub.com", "Acme/Repo", ctx.params.number);
  const other = ref("jira", "acme.atlassian.net", "proj", keys[0]);
  const issue = {
    ref: mine,
    title: "T " + keys.join(","),
    state: "Open",
    native_state: "open",
    url: "https://github.com/acme/repo/issues/" + ctx.params.number,
    assignees: [],
    labels: [],
    updated_at: "2023-11-14T22:13:20Z",
    links: [link("relates", { type: "issue", ref: other, label: keys[0] })],
    ext: { acme: { weight: 3 } },
  };
  return ok(ctx.params.type, [issue], { as_of: "2023-11-14T22:13:20Z" });
}"#;

// AC1, AC2, AC3, AC4, AC5, AC6, AC9: an async loader through the whole path.
#[test]
fn an_async_issue_loader_with_a_link_and_ext_comes_back_valid() {
    let server = server_with(LoaderLimits::default());
    let mut shim = shim_for(&server);
    let run = shim.call_tool(
        "run_loader",
        json!({
            "source": ISSUE_LOADER,
            "type": ISSUE_TYPE,
            "plugin": "acme",
            "params": {"text": "PROJ-12", "number": "7", "type": ISSUE_TYPE},
        }),
    );
    assert!(!run.is_error, "{:?}", run.body);
    let body = &run.body;
    assert_eq!(body["outcome"], "ok", "{body}");
    assert_eq!(body["type"], ISSUE_TYPE);
    assert_eq!(body["counts"], json!({"records": 1, "errors": 0}));
    assert_eq!(body["shown"], json!({"records": 1, "errors": 0}));
    assert_eq!(body["as_of"], "2023-11-14T22:13:20Z");
    let sample = &body["records"][0];
    // `ref` normalized the case of a known backend, ctx.params reached the loader.
    assert_eq!(
        sample["ref"],
        json!({"backend": "github", "site": "github.com", "scope": "acme/repo", "id": "7"})
    );
    assert_eq!(sample["title"], "T PROJ-12");
    assert_eq!(sample["links"][0]["rel"], "relates");
    assert_eq!(sample["links"][0]["ref"]["backend"], "jira");
    assert_eq!(sample["links"][0]["ref"]["scope"], "PROJ");
    assert_eq!(sample["ext"], json!({"acme": {"weight": 3}}));
    assert_eq!(body["trace"], json!({"entries": [], "dropped": 0}));
    assert_no_panel(&mut shim);
}

// AC6: the same record without the `plugin` argument breaks the ext rule.
#[test]
fn an_ext_block_without_the_plugin_argument_is_refused() {
    let server = server_with(LoaderLimits::default());
    let mut shim = shim_for(&server);
    let run = shim.call_tool(
        "run_loader",
        json!({
            "source": ISSUE_LOADER,
            "type": ISSUE_TYPE,
            "params": {"text": "PROJ-12", "number": "7", "type": ISSUE_TYPE},
        }),
    );
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed", "{}", run.body);
    assert_eq!(run.body["error"]["code"], "invalid_output");
    assert_eq!(run.body["error"]["index"], 0);
    assert_eq!(run.body["error"]["pointer"], "/ext");
    assert_no_panel(&mut shim);
}

// AC6, AC7: a record that breaks its schema fails with index and pointer, quoting no record text.
#[test]
fn a_record_that_breaks_its_schema_fails_with_index_and_pointer_and_no_record_text() {
    let server = server_with(LoaderLimits::default());
    let mut shim = shim_for(&server);
    let source = format!(
        r#"import {{ ok }} from "@combine/loader";
export default async function load(ctx) {{
  return ok("combine/log@1", [
    {{ at: "2023-11-14T22:00:00Z", text: "fine" }},
    {{ at: "{SECRET}", text: "also fine" }},
  ]);
}}"#
    );
    let run = shim.call_tool(
        "run_loader",
        json!({"source": source, "type": "combine/log@1"}),
    );
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed", "{}", run.body);
    assert_eq!(run.body["error"]["code"], "invalid_output");
    assert_eq!(run.body["error"]["index"], 1);
    assert_eq!(run.body["error"]["pointer"], "/at");
    assert!(
        !run.body.to_string().contains(SECRET),
        "the reply quotes a record's text: {}",
        run.body
    );
    assert_no_panel(&mut shim);
}

// AC1, AC7: a promise that never settles fails as loader_error, a busy loop hits time_limit, and the next run works.
#[test]
fn a_loader_that_never_settles_or_spins_fails_within_its_caps_and_the_next_run_works() {
    let server = server_with(LoaderLimits {
        time_limit: Duration::from_millis(300),
        ..LoaderLimits::default()
    });
    let mut shim = shim_for(&server);
    let hangs = "export default function load(ctx) { return new Promise(() => {}); }";
    let spins = "export default async function load(ctx) { for (;;) {} }";
    for (name, source, code) in [
        ("hangs", hangs, "loader_error"),
        ("spins", spins, "time_limit"),
    ] {
        let run = shim.call_tool(
            "run_loader",
            json!({"source": source, "type": "combine/log@1"}),
        );
        assert!(!run.is_error, "{name}: {:?}", run.body);
        assert_eq!(run.body["outcome"], "failed", "{name}: {}", run.body);
        assert_eq!(run.body["error"]["code"], code, "{name}: {}", run.body);
    }
    let good = shim.call_tool(
        "run_loader",
        json!({
            "source": r#"import { ok } from "@combine/loader";
        export default async function load(ctx) { return ok("combine/log@1", []); }"#,
            "type": "combine/log@1",
        }),
    );
    assert_eq!(good.body["outcome"], "ok", "{}", good.body);
    assert_no_panel(&mut shim);
}

// AC1, AC2: no I/O globals, and ctx holds params, cli, mcp, event, events and check (run_loader refuses
// ctx.mcp.call, but the key exists); an unapproved cli call fails the run.
#[test]
fn a_loader_sees_no_io_and_params_and_cli_through_the_shim() {
    let server = server_with(LoaderLimits::default());
    let mut shim = shim_for(&server);
    let probe = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  const seen = [typeof fetch, typeof process, typeof require, typeof setTimeout, typeof std, typeof os];
  const text = seen.join(",") + ":" + Object.keys(ctx).join(",") + ":" + Object.isFrozen(ctx.params);
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text }]);
}"#;
    let run = shim.call_tool(
        "run_loader",
        json!({"source": probe, "type": "combine/log@1"}),
    );
    assert_eq!(run.body["outcome"], "ok", "{}", run.body);
    assert_eq!(
        run.body["records"][0]["text"],
        "undefined,undefined,undefined,undefined,undefined,undefined:params,cli,mcp,event,events,check:true"
    );
    let cli = shim.call_tool(
        "run_loader",
        json!({
            "source": "export default async function load(ctx) { return ctx.cli.run('git'); }",
            "type": "combine/log@1",
        }),
    );
    assert_eq!(cli.body["outcome"], "failed", "{}", cli.body);
    assert_eq!(cli.body["error"]["code"], "not_approved");
    assert!(
        cli.body["error"]["loader_message"]
            .as_str()
            .unwrap()
            .contains("SourceError"),
        "{}",
        cli.body
    );
    assert_no_panel(&mut shim);
}

// AC4: the envelope's own rules, through the shim.
#[test]
fn an_envelope_with_an_unknown_field_or_the_wrong_type_is_refused() {
    let server = server_with(LoaderLimits::default());
    let mut shim = shim_for(&server);
    let extra = r#"export default async function load(ctx) {
  return { type: "combine/log@1", records: [], extra: 1 };
}"#;
    let wrong = r#"export default async function load(ctx) {
  return { type: "combine/row@1", records: [] };
}"#;
    for (name, source) in [("extra", extra), ("wrong type", wrong)] {
        let run = shim.call_tool(
            "run_loader",
            json!({"source": source, "type": "combine/log@1"}),
        );
        assert_eq!(run.body["outcome"], "failed", "{name}: {}", run.body);
        assert_eq!(run.body["error"]["code"], "invalid_output", "{name}");
    }
    let bare: Value = shim
        .call_tool(
            "run_loader",
            json!({
                "source": "export default async function load(ctx) { return []; }",
                "type": "combine/log@1",
            }),
        )
        .body;
    assert_eq!(bare["outcome"], "ok", "{bare}");
    assert_no_panel(&mut shim);
}
