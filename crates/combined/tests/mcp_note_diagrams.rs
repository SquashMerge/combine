#![cfg(feature = "test-support")]
//! What the panel tools say about the Mermaid blocks of a Markdown panel (#501), over the running
//! server with the real engine or a scripted one, and over a scripted panel API.

mod daemon_support;
mod diagram_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{PanelState, Renderer};
use combined::adapters::loader::DiagramLimits;
use combined::core::{
    followed_path, CallerMatch, ClientRender, PanelApiError, PanelCreate, PanelList, PanelUpdate,
    PanelView, ResolvedCaller,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{Lifetime, PanelBody, SpaceId, ViewPanelFile};
use combined::ports::{
    BlockAnswer, BlockCheck, BlockReply, DiagramCheckError, DiagramFailure, DiagramVerdict,
    FailureCode,
};
use combined::rpc::ServeOptions;
use combined::testing::ANSWER_WAIT;
use daemon_support::wait_until;
use diagram_support::fan_out;
use mcp_era::{params_in, Era};
use mcp_support::{cwd_caller, wire_options, McpWire, ToolResult};
use panel_support::{mermaid, PanelRig, PanelServerConfig, TestDiagramCheck};
use serde_json::{json, Value};

const GOOD: &str = "flowchart TD\n  A --> B\n";
const BROKEN: &str = "flowchart TD\n  A[Start --> B\n";

fn fence(source: &str) -> String {
    format!("```mermaid\n{source}```\n")
}

fn note(sources: &[&str]) -> String {
    let blocks: Vec<String> = sources.iter().map(|source| fence(source)).collect();
    format!("# Plan\n\n{}", blocks.join("\n"))
}

fn ok(result: ToolResult) -> Value {
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.body["state"], "validated", "{result:?}");
    result.body
}

fn wire_of(rig: &PanelRig) -> McpWire {
    rig.spawn_terminal();
    let mut wire = McpWire::open(rig, cwd_caller(rig), Era::Legacy);
    wire.wait_loaded();
    wire
}

/// A server with the fake diagram check, whose tools wait for `wait`.
fn scripted(wait: Duration) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_options(ServeOptions {
        mcp_wait: wait,
        ..wire_options()
    });
    let wire = wire_of(&rig);
    (rig, wire)
}

/// A server with the daemon's own diagram check.
fn real() -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        options: ServeOptions {
            mcp_wait: Duration::from_secs(5),
            ..wire_options()
        },
        diagram: TestDiagramCheck::Built(|| {
            combined::wiring::diagram::build(DiagramLimits::default())
        }),
        ..PanelServerConfig::default()
    });
    let wire = wire_of(&rig);
    (rig, wire)
}

fn markdown(id: &str, content: &str) -> Value {
    json!({"id": id, "renderer": "markdown", "content": content})
}

fn failure(code: FailureCode, message: &str, line: Option<u32>) -> DiagramFailure {
    DiagramFailure {
        code,
        message: message.to_owned(),
        line,
        column: None,
        snippet: None,
    }
}

#[test]
fn each_tool_says_which_blocks_cannot_be_drawn() {
    let (rig, mut wire) = real();

    let made = ok(wire.tool("create_panel", markdown("p", &note(&[GOOD, BROKEN]))));
    let diagrams = &made["diagrams"];
    assert_eq!(
        (&diagrams["checked"], &diagrams["of"]),
        (&json!(2), &json!(2))
    );
    let failed = &diagrams["failed"][0];
    // The second fence is on line 8.
    assert_eq!(
        (&failed["line"], &failed["code"]),
        (&json!(10), &json!("syntax"))
    );
    let message = failed["message"].as_str().unwrap();
    assert!(
        message.starts_with("Expecting ") && !message.contains('\n'),
        "{message}"
    );
    assert_eq!(diagrams["failed"].as_array().unwrap().len(), 1);

    let fixed = json!({"panel": "p", "content": note(&[GOOD, GOOD])});
    let updated = ok(wire.tool("update_panel", fixed));
    assert_eq!(
        updated["diagrams"],
        json!({"checked": 2, "of": 2, "failed": []})
    );
    assert_eq!(updated["superseded"], false);
    let status = ok(wire.tool("panel_status", json!({"panel": "p"})));
    assert_eq!(status.get("diagrams"), None);

    let plain = ok(wire.tool("update_panel", json!({"panel": "p", "content": "# Plan"})));
    assert_eq!(plain.get("diagrams"), None);

    let file = PathBuf::from(&rig.space.0).join("plan.md");
    fs::write(&file, note(&[BROKEN])).unwrap();
    let show = json!({"path": "plan.md", "placement": "main"});
    let shown = ok(wire.tool("show_file", show.clone()));
    assert_eq!(shown["diagrams"]["failed"][0]["line"], 5);
    let id = shown["panel"].as_str().unwrap();
    fs::write(&file, note(&[GOOD])).unwrap();
    // Called at once: the watch hasn't reported the save yet.
    let again = ok(wire.tool("show_file", show));
    assert_eq!(again["panel"], id);
    assert_eq!(again["superseded"], false);
    assert!(again["revision"].as_u64() > shown["revision"].as_u64());
    assert_eq!(
        again["diagrams"],
        json!({"checked": 1, "of": 1, "failed": []})
    );
}

#[test]
fn a_block_has_the_limits_of_a_document_not_of_a_panel() {
    let (rig, mut wire) = real();
    // 529 edges: a Mermaid panel draws them.
    let dense = fan_out(23);
    let panel = rig.create(panel_support::named("m", mermaid(&dense)));
    panel.unwrap();
    rig.wait_state("m", PanelState::Validated);

    let made = ok(wire.tool("create_panel", markdown("p", &note(&[&dense, GOOD]))));

    assert_eq!(
        made["diagrams"],
        json!({"checked": 2, "of": 2, "failed": [
            {"line": 3, "code": "limit", "message": "Edge limit exceeded. The limit is 500."}
        ]})
    );
}

#[test]
fn a_documents_limits_end_the_check_and_are_named() {
    let (rig, mut wire) = scripted(Duration::from_secs(5));
    let checked = |rig: &PanelRig| rig.check.blocks().len();

    let many = note(&[GOOD; 53]);
    let made = ok(wire.tool("create_panel", markdown("many", &many)));
    // A block with its fences and the blank line after it is five lines.
    assert_eq!(
        made["diagrams"],
        json!({"checked": 50, "of": 53, "failed": [{
            "line": 3 + 50 * 5,
            "code": "limit",
            "message": "Not drawn: this document has more than 50 diagrams"
        }]})
    );
    assert_eq!(checked(&rig), 50);

    let of = |bytes: usize| format!("%%{}\n", "x".repeat(bytes - 3));
    let (big, over) = (of(20_000), of(20_001));
    // A block over its own limit is one of the 50, as in the app.
    let mut first_too_large = vec![over.as_str()];
    first_too_large.extend([GOOD; 50]);
    let made = ok(wire.tool("create_panel", markdown("fifty", &note(&first_too_large))));
    assert_eq!(made["diagrams"]["checked"], 50);
    assert_eq!(
        made["diagrams"]["failed"][1],
        json!({"line": 3 + 4 + 49 * 5, "code": "limit",
               "message": "Not drawn: this document has more than 50 diagrams"})
    );
    let sources = [over.as_str(), &big, &big, &big, &big, &big, GOOD, GOOD];
    let made = ok(wire.tool("create_panel", markdown("large", &note(&sources))));
    assert_eq!(
        made["diagrams"],
        json!({"checked": 6, "of": 8, "failed": [
            {"line": 3, "code": "too_large",
             "message": "Not drawn: its source is more than 20,000 bytes"},
            {"line": 3 + 6 * 4, "code": "limit", "message":
             "Not drawn: this document's diagrams have more than 100,000 bytes of source"}
        ]})
    );
    assert_eq!(checked(&rig), 104);

    rig.check.draw_blocks_as(500_000);
    let made = ok(wire.tool("create_panel", markdown("drawn", &note(&[GOOD; 10]))));
    assert_eq!(
        made["diagrams"],
        json!({"checked": 8, "of": 10, "failed": [{
            "line": 3 + 8 * 5,
            "code": "limit",
            "message": "Not drawn: this document's diagrams are more than 4,000,000 characters of SVG"
        }]})
    );
}

#[test]
fn ten_failures_are_named_and_a_block_without_a_position_has_its_fences_line() {
    let (rig, mut wire) = scripted(Duration::from_secs(5));
    let said = failure(FailureCode::Semantic, "There can be only one root", None);
    rig.check.answer_all(Ok(DiagramVerdict::Failed(said)));

    let made = ok(wire.tool("create_panel", markdown("p", &note(&[GOOD; 12]))));

    let diagrams = &made["diagrams"];
    assert_eq!(
        (&diagrams["checked"], &diagrams["of"]),
        (&json!(12), &json!(12))
    );
    let failed = diagrams["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 10);
    assert_eq!(
        failed[1],
        json!({"line": 8, "code": "semantic", "message": "There can be only one root"})
    );
}

#[test]
fn an_engine_that_is_down_leaves_the_field_out() {
    let (rig, mut wire) = scripted(Duration::from_secs(5));
    let down = DiagramCheckError::Unavailable("the engine thread has stopped".into());
    rig.check.answer_all(Err(down));
    let made = ok(wire.tool("create_panel", markdown("p", &note(&[GOOD]))));
    assert_eq!(made.get("diagrams"), None);

    // One block that gives no verdict says nothing about the others.
    let thrown = DiagramCheckError::NoVerdict("TypeError: boom".into());
    rig.check.answer_all(Ok(DiagramVerdict::Validated));
    rig.check.answer(BROKEN, Err(thrown));
    let content = note(&[BROKEN, GOOD]);
    let made = ok(wire.tool("update_panel", json!({"panel": "p", "content": content})));
    assert_eq!(
        made["diagrams"],
        json!({"checked": 1, "of": 2, "failed": []})
    );
}

#[test]
fn a_slow_block_ends_with_the_wait_and_the_note_was_there_all_along() {
    let (rig, mut wire) = scripted(Duration::from_millis(600));
    let _held = rig.check.hold(BROKEN);

    let started = Instant::now();
    wire.send_call("create_panel", {
        let mut args = markdown("p", &note(&[GOOD, BROKEN, GOOD]));
        args["placement"] = json!("main");
        args
    });
    // The note is shown and valid while its second block is still being checked.
    rig.wait_state("p", PanelState::Validated);
    assert!(wait_until(ANSWER_WAIT, || rig.check.blocks().len() == 2));
    let reply = wire.recv();

    let took = started.elapsed();
    assert!(took >= Duration::from_millis(600), "{took:?}");
    let made = ok(mcp_support::tool_result(&reply));
    assert_eq!(
        made["diagrams"],
        json!({"checked": 1, "of": 3, "failed": []})
    );
    assert_eq!(rig.check.blocks().len(), 2);
}

#[test]
fn a_change_during_the_check_leaves_the_answer_to_the_revision_checked() {
    let (rig, mut wire) = scripted(Duration::from_secs(5));
    let said = failure(FailureCode::Syntax, "Expecting 'SQE'", Some(2));
    rig.check.answer(BROKEN, Ok(DiagramVerdict::Failed(said)));
    let held = rig.check.hold(BROKEN);
    let mut args = markdown("p", &note(&[BROKEN]));
    args["placement"] = json!("main");
    wire.send_call("create_panel", args);
    assert!(wait_until(ANSWER_WAIT, || rig.check.blocks().len() == 1));

    let first = rig.get("p").unwrap().0.revision;
    let update = PanelUpdate {
        content: Some(note(&[GOOD])),
        title: None,
    };
    let newer = rig.panels.update(&rig.space, "p", update).unwrap();
    assert!(newer.revision > first);
    held.release();

    let made = ok(mcp_support::tool_result(&wire.recv()));
    assert_eq!(made["revision"], first);
    assert_eq!(made["diagrams"]["failed"][0]["line"], 5);
}

/// A panel API whose panel is at `status` when the tool asks for its state and at `content`, with
/// that text, when it reads it.
struct Scripted<'a> {
    status: u64,
    content: Result<(u64, String), PanelApiError>,
    /// Of the panel whose text is read.
    renderer: Renderer,
    /// Set by the first block, when the channel is to close during it.
    closes: Option<&'a AtomicBool>,
    blocks: Cell<usize>,
    /// Keeps the reply of a closing channel's block open.
    pending: Cell<Option<mpsc::Sender<Result<BlockAnswer, DiagramCheckError>>>>,
}

fn view(revision: u64) -> PanelView {
    PanelView {
        space: SpaceId("/work".to_owned()),
        id: "p".to_owned(),
        lifetime: Lifetime::Persistent,
        file: ViewPanelFile {
            body: PanelBody::Static(Renderer::Markdown),
            title: None,
            idempotency_key: None,
            created_by: None,
            placement: None,
        },
        revision,
        state: PanelState::Validated,
        error: None,
        followed_problem: None,
        file_error: None,
        dropped: None,
        read_only: false,
    }
}

impl PanelApi for Scripted<'_> {
    fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
        Ok(view(self.status))
    }
    fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Ok(view(self.status))
    }
    fn content(&self, _: &str) -> Result<(PanelView, String), PanelApiError> {
        self.content.clone().map(|(revision, text)| {
            let mut read = view(revision);
            read.file.body = PanelBody::Static(self.renderer);
            (read, text)
        })
    }
    fn check_block(&self, _: BlockCheck) -> BlockReply {
        self.blocks.set(self.blocks.get() + 1);
        let (reply, answer) = mpsc::channel();
        match self.closes {
            Some(closed) => {
                closed.store(true, Ordering::SeqCst);
                self.pending.set(Some(reply));
            }
            None => {
                let said = failure(FailureCode::Syntax, "Expecting 'SQE'", Some(2));
                reply.send(Ok(BlockAnswer::Failed(said))).unwrap();
            }
        }
        answer
    }
    fn list(&self) -> Result<PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
}

/// A file panel whose file is never read to the end.
struct Reading<'a> {
    api: Scripted<'a>,
    pending: Cell<Option<mpsc::Sender<()>>>,
}

impl PanelApi for Reading<'_> {
    fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
        let mut shown = view(self.api.status);
        shown.file.body = PanelBody::File(followed_path("/work", "plan.md").unwrap());
        Ok(shown)
    }
    fn read_file(&self, _: &str) -> mpsc::Receiver<()> {
        let (reply, ended) = mpsc::channel();
        self.pending.set(Some(reply));
        ended
    }
    fn update(&self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError> {
        self.api.update(id, update)
    }
    fn remove(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.api.remove(id)
    }
    fn status(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.api.status(id)
    }
    fn list(&self) -> Result<PanelList, PanelApiError> {
        self.api.list()
    }
    fn render_status(&self, id: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        self.api.render_status(id)
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl McpAudit for Recorder {
    fn record(&self, line: &str) {
        self.0.lock().unwrap().push(line.to_owned());
    }
}

/// What `update_panel` answers over `api`, and its audit line.
fn update_over(api: &Scripted<'_>, closed: &AtomicBool) -> (Option<Value>, String) {
    let call = r#"{"name":"update_panel","arguments":{"panel":"p","content":"x"}}"#;
    let (reply, line) = call_over(api, closed, call, Duration::from_secs(30));
    (reply.map(ok), line)
}

fn call_over(
    api: &dyn PanelApi,
    closed: &AtomicBool,
    call: &str,
    wait: Duration,
) -> (Option<ToolResult>, String) {
    let audit = Arc::new(Recorder::default());
    let caller = ResolvedCaller {
        space: SpaceId("/work".to_owned()),
        slot: None,
        by: CallerMatch::Terminal,
        terminal: None,
        folder: None,
        agent_socket: None,
        agent_program: None,
    };
    let options = McpOptions {
        wait,
        poll: Duration::from_millis(10),
    };
    let server = McpServer::new(caller, options, audit.clone());
    let params = params_in(Era::Legacy, call);
    let message = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{params}}}"#);
    let reply = server.handle(&message, api, closed).map(|reply| {
        let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
        mcp_support::tool_result(&reply)
    });
    let line = audit.0.lock().unwrap().concat();
    (reply, line)
}

#[test]
fn a_panel_that_moved_on_before_its_text_was_read_answers_for_that_text() {
    let closed = AtomicBool::new(false);
    let mut api = Scripted {
        status: 3,
        content: Ok((4, note(&[BROKEN]))),
        renderer: Renderer::Markdown,
        closes: None,
        blocks: Cell::new(0),
        pending: Cell::new(None),
    };
    let (reply, line) = update_over(&api, &closed);
    let reply = reply.unwrap();
    assert_eq!(
        (&reply["revision"], &reply["superseded"]),
        (&json!(4), &json!(true))
    );
    assert_eq!(reply["diagrams"]["failed"][0]["line"], 5);
    assert!(line.contains("revision=4"), "{line}");

    // A panel that became a diagram meanwhile has no blocks of a note.
    api.renderer = Renderer::Mermaid;
    let reply = update_over(&api, &closed).0.unwrap();
    assert_eq!(reply["renderer"], "mermaid");
    assert_eq!(reply.get("diagrams"), None);
    api.renderer = Renderer::Markdown;

    // A text that can't be read costs the hint only.
    api.content = Err(PanelApiError::Stopped);
    let reply = update_over(&api, &closed).0.unwrap();
    assert_eq!(
        (&reply["revision"], &reply["superseded"]),
        (&json!(3), &json!(false))
    );
    assert_eq!(reply.get("diagrams"), None);
}

#[test]
fn a_channel_that_closes_during_a_check_ends_it() {
    let closed = AtomicBool::new(false);
    let api = Scripted {
        status: 3,
        content: Ok((3, note(&[BROKEN, BROKEN]))),
        renderer: Renderer::Markdown,
        closes: Some(&closed),
        blocks: Cell::new(0),
        pending: Cell::new(None),
    };
    let started = Instant::now();
    let (reply, line) = update_over(&api, &closed);
    assert_eq!(reply, None);
    assert_eq!(api.blocks.get(), 1);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(line.contains("state=validated"), "{line}");
}

#[test]
fn a_file_that_is_not_read_in_time_has_no_verdict_from_the_text_read_before() {
    let closed = AtomicBool::new(false);
    let api = Scripted {
        status: 3,
        content: Ok((3, note(&[BROKEN]))),
        renderer: Renderer::Markdown,
        closes: None,
        blocks: Cell::new(0),
        pending: Cell::new(None),
    };
    let reading = Reading {
        api,
        pending: Cell::new(None),
    };
    let reply = call_over(
        &reading,
        &closed,
        r#"{"name":"show_file","arguments":{"path":"plan.md","placement":"main"}}"#,
        Duration::from_millis(100),
    )
    .0
    .unwrap();
    assert_eq!(reply.body["state"], "validating", "{reply:?}");
    assert!(reply.body["file_note"]
        .as_str()
        .unwrap()
        .contains("show_file again"));
    assert_eq!(reply.body.get("diagrams"), None);
    assert_eq!(reply.body["error"], Value::Null);
    assert_eq!(reading.api.blocks.get(), 0);
}
