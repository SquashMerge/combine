//! The whole way of an agent's call: its connection, a daemon with a project on disk, the app's own
//! host connection and pages, a real view, and all of it back.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use combine_app::hosts::panels::SessionPanels;
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::web_pages::PageTraffic;
use combine_app::pages::address::PageRef;
use combine_app::pages::apps::{AppsQueue, Ways};
use combine_app::pages::drive::{Drives, PageHosts, COPIES_MAX};
use combine_app::pages::mac::{MacEngine, Needs};
use combine_app::pages::needs::PagesHandle;
use combine_app::pages::service::{FromHost, PagesQueue};
use combine_app::{report_pages, start_drives};
use combine_protocol::{
    AppUrl, ClientMessage, DaemonMessage, ErrorCode, HostId, JsonRpcMessage, LayoutSnapshot, Mcp,
    McpCaller, McpOpen, RequestId,
};
use combined::testing::WireClient;
use objc2_foundation::{NSDataBase64DecodingOptions, NSString};
use serde_json::{json, Value};

use super::app::{rules_dir, App};
use super::drives::{near, Pixels, RED};
use super::support::app_urls::{connect, watch};
use super::support::{PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000458";

/// Hands the pages what the app's own sink hands them.
struct ToPages(PageHosts);

impl LayoutSink for ToPages {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}

    fn session_panels(&self, host: &HostId, session: u64, event: SessionPanels) {
        if let SessionPanels::List(list) = event {
            self.0.send(host, session, FromHost::Panels(list));
        }
    }

    fn page_traffic(&self, host: &HostId, session: u64, traffic: PageTraffic) {
        report_pages(&self.0, host, session, traffic);
    }
}

#[derive(Clone)]
struct NoWays;

impl Ways for NoWays {
    fn open(&self, _: &PageRef, _: &AppUrl) -> u64 {
        panic!("no app is asked for")
    }
    fn close(&self, _: u64) {}
    fn left(&self, _: u64) {}
}

/// An agent's connection. It waits on the main thread, which the views need meanwhile.
struct Agent<'a> {
    app: &'a App,
    wire: WireClient,
    next: u64,
}

impl Agent<'_> {
    #[track_caller]
    fn next(&self) -> DaemonMessage {
        let mut message = None;
        let came = self.app.until(|| {
            message = self.wire.recv_within(Duration::from_millis(1));
            message.is_some()
        });
        assert!(came, "the daemon says nothing");
        message.expect("a message")
    }

    fn open(&mut self, space: &str) {
        let caller = McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(space.to_owned()),
            agent_socket: None,
            agent_program: None,
        };
        // The daemon may not have listed the project's terminal yet.
        for request in (1..=500).map(RequestId) {
            let caller = caller.clone();
            self.wire
                .send(&ClientMessage::McpOpen(McpOpen { request, caller }));
            match self.next() {
                DaemonMessage::McpOpened(opened) => return assert_eq!(opened.space, space),
                DaemonMessage::Error(error) => {
                    assert_eq!(error.message, "no terminal or space matches the caller");
                }
                other => panic!("{other:?}"),
            }
            self.app.wait(Duration::from_millis(20));
        }
        panic!("the project never became a space");
    }

    /// What a tool answers: whether it is an error, its JSON, and the picture.
    #[track_caller]
    fn call(&mut self, tool: &str, arguments: Value) -> (bool, Value, Vec<u8>) {
        self.next += 1;
        let id = self.next;
        let call = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}});
        let message = JsonRpcMessage::new(call.to_string()).unwrap();
        self.wire.send(&ClientMessage::Mcp(Mcp { message }));
        let result = loop {
            if let DaemonMessage::Mcp(Mcp { message }) = self.next() {
                let mut reply: Value = serde_json::from_str(message.as_str()).unwrap();
                if reply["id"] == json!(id) {
                    break reply["result"].take();
                }
            }
        };
        let text = result["content"][0]["text"].as_str().expect("a text");
        let body = serde_json::from_str(text).expect("JSON");
        let image = &result["content"][1];
        let jpeg = image["data"].as_str().map_or_else(Vec::new, |data| {
            assert_eq!(image["mimeType"], json!("image/jpeg"));
            from_base64(data)
        });
        (result["isError"] == json!(true), body, jpeg)
    }

    #[track_caller]
    fn done(&mut self, tool: &str, arguments: Value) -> (Value, Vec<u8>) {
        let (is_error, body, jpeg) = self.call(tool, arguments);
        assert!(!is_error, "{tool}: {body}");
        (body, jpeg)
    }
}

fn from_base64(text: &str) -> Vec<u8> {
    let options = NSDataBase64DecodingOptions::empty();
    let text = NSString::from_str(text);
    let data = objc2_foundation::NSData::initWithBase64EncodedString_options(
        <objc2_foundation::NSData as objc2::AllocAnyThread>::alloc(),
        &text,
        options,
    );
    data.expect("base64").to_vec()
}

const PAGE: &str = r#"<title>Shop</title><style>body { margin: 0 }
    #lamp { position: absolute; top: 200px; left: 0; width: 100px; height: 100px }</style>
  <input aria-label="Name"><button>Order</button><div id="lamp"></div><script>
  console.log("ready");
  document.querySelector("button").onclick = event => {
    document.getElementById("lamp").style.background = "rgb(220, 30, 30)";
    console.log(`${document.querySelector("input").value} ordered ${event.isTrusted}`);
  };</script>"#;

pub fn from_the_agents_call_to_the_page_and_back(app: &App, dir: &Path) {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    daemon.keep_trust();
    daemon.start();

    let (queue, drives) = (PagesQueue::default(), Drives::default());
    let sink = Arc::new(ToPages(PageHosts {
        pages: queue.hosts(),
        drives: drives.clone(),
    }));
    let service = connect(&scratch, &daemon, sink);
    let engine =
        |reports, rules: std::path::PathBuf| -> Box<dyn combine_app::pages::engine::AppEngine> {
            let main = app.main_view().into_super();
            let needs = Needs::new(rules_dir(&rules));
            Box::new(MacEngine::new(main, needs, reports, app.call(), app.mtm))
        };
    let apps = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
    let shown = PagesHandle::nowhere();
    start_drives(&engine, &drives, shown, &service, apps, &NoWays, dir);
    watch(&service, &daemon);

    let (wire, _) = WireClient::open(daemon.checked_socket());
    let mut agent = Agent { app, wire, next: 0 };
    agent.open(&daemon.space().0);
    while agent.call("list_panels", json!({})).0 {
        app.wait(Duration::from_millis(20));
    }
    let page = json!({"renderer": "web", "id": "shop", "content": PAGE, "hosts": [],
        "placement": "main"});
    agent.done("create_panel", page);

    let size = json!({"panel": "shop", "width": 500, "height": 400});
    let (body, jpeg) = agent.done("page_check", size);
    assert_eq!(body["loaded"], json!(true), "{body}");
    let said = |body: &Value| body["from_page"]["console"].to_string();
    assert!(said(&body).contains("ready"), "{body}");
    // Two pixels a point on some screens.
    let lamp = |jpeg: &[u8]| {
        let picture = Pixels::of(jpeg);
        let scale = picture.size().0 / 500;
        near(picture.at(50 * scale, 250 * scale), RED)
    };
    assert!(!lamp(&jpeg));

    let steps = json!([
        {"do": "type", "text": "Ada", "on": "Name"},
        {"do": "click", "on": "Order"},
    ]);
    let act = json!({"panel": "shop", "target": "test", "steps": steps});
    let (body, jpeg) = agent.done("page_act", act);
    assert_eq!(body["steps_done"], json!(2), "{body}");
    assert!(said(&body).contains("Ada ordered true"), "{body}");
    assert!(lamp(&jpeg), "the click shows in the picture");

    // The copy goes with its agent.
    let copies = || app.views().len();
    assert_eq!(copies(), 1);
    drop(agent);
    assert!(app.until(|| copies() == 0), "the copy stayed");
}
