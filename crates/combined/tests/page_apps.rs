#![cfg(feature = "test-support")]
//! The page tools on a space's app URLs: which one a name or an address means, that only what the
//! user approved is used and only in a hidden page, and what ends it (SPEC.md, Web pages).

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_support;
mod panel_support;

use std::fs;
use std::path::Path;

use combine_protocol::{
    AppUrl, ApproveAppUrl, ClientMessage, DaemonMessage, DrivenPage, PageRefusal, PageReport,
    PageStep, PageTarget, PageTask, SaveAppUrls,
};
use mcp_support::{tool_result, McpWire};
use page_support::{App, PageRig, Project};
use serde_json::{json, Value};

const SHOP: &str = "http://localhost:3000/";

fn app_url(name: &str, url: &str, ports: &[u16]) -> AppUrl {
    AppUrl::parse(name, url, ports).unwrap()
}

/// The user's own list, saved in Combine, which approves what is new in it.
fn save(app: &mut App, project: &Project, before: &[AppUrl], after: &[AppUrl]) {
    let space = project.space.0.clone();
    let (expected, urls) = (before.to_vec(), after.to_vec());
    let saved = app.ask(|request| {
        ClientMessage::SaveAppUrls(SaveAppUrls {
            request,
            space,
            expected,
            urls,
        })
    });
    assert!(matches!(saved, DaemonMessage::AppUrlsSaved(saved) if saved.approved));
}

/// Puts the list in the project, as a checkout does.
fn check_out(project: &Project, urls: &[AppUrl]) {
    let dir = Path::new(&project.space.0).join(".workspace");
    fs::create_dir_all(&dir).unwrap();
    let text = json!({"version": 1, "app_urls": urls}).to_string();
    fs::write(dir.join("settings.json"), text).unwrap();
}

fn approve(app: &mut App, project: &Project, of: &AppUrl) {
    let space = project.space.0.clone();
    let (url, ports) = (of.url.clone(), of.ports.clone());
    let approved = app.ask(|request| {
        ClientMessage::ApproveAppUrl(ApproveAppUrl {
            request,
            space,
            url,
            ports,
        })
    });
    assert!(
        matches!(approved, DaemonMessage::AppUrlApproved(_)),
        "{approved:?}"
    );
}

/// A project whose user added `urls`.
fn made(rig: &PageRig, urls: &[AppUrl]) -> (Project, McpWire, App) {
    let project = rig.project();
    let agent = rig.agent(&project);
    let mut app = rig.app(&project);
    save(&mut app, &project, &[], urls);
    (project, agent, app)
}

fn done() -> PageReport {
    PageReport {
        loaded: true,
        address: Some(format!("{SHOP}tasks")),
        ..PageReport::default()
    }
}

fn failed(agent: &mut McpWire, id: u64) -> (String, String) {
    let reply = agent.recv();
    assert_eq!(reply["id"], json!(id));
    let result = tool_result(&reply);
    (result.code().to_owned(), reply.to_string())
}

fn code(agent: &mut McpWire, id: u64) -> String {
    failed(agent, id).0
}

fn value(agent: &mut McpWire, id: u64) -> Value {
    let reply = agent.recv();
    assert_eq!(reply["id"], json!(id));
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{reply}"))
}

#[test]
fn an_app_goes_by_its_name_or_its_address() {
    let rig = PageRig::new();
    let shop = app_url("Shop", SHOP, &[4000]);
    let docs = app_url("Docs", "http://localhost:3000/docs", &[]);
    let (project, mut agent, mut app) = made(&rig, &[shop.clone(), docs.clone()]);
    for (named, of) in [
        ("Shop", &shop),
        ("http://localhost:3000", &shop),
        ("HTTP://LOCALHOST:3000/", &shop),
        ("Docs", &docs),
        ("http://localhost:3000/docs", &docs),
    ] {
        let id = agent.send_call("page_check", json!({"app": named, "path": "/tasks?a=1"}));
        let ask = app.asked();
        assert_eq!(ask.space, project.space.0);
        let page = DrivenPage::App {
            url: of.url.clone(),
            ports: of.ports.clone(),
            path: Some("/tasks?a=1".to_owned()),
        };
        assert_eq!(ask.page, page, "{named}");
        app.answer(ask.run, done(), &[]);
        let answer = value(&mut agent, id);
        assert_eq!(answer["app"], named);
        assert_eq!(answer.get("panel"), None);
        assert_eq!(answer.get("version"), None);
        assert_eq!(answer["from_page"]["address"], format!("{SHOP}tasks"));
    }

    // The hidden page is used where the check made it, and goes to other paths of the app.
    let steps = json!([{"do": "go", "path": "/done"}]);
    let arguments = json!({"app": "Docs", "target": "test", "steps": steps});
    let id = agent.send_call("page_act", arguments);
    let ask = app.asked();
    let (target, path) = (PageTarget::Test, "/done".to_owned());
    let steps = vec![PageStep::Go { path }];
    assert_eq!(ask.what, PageTask::Act { target, steps });
    app.answer(ask.run, done(), &[]);
    value(&mut agent, id);
}

#[test]
fn what_no_agent_may_use_is_refused_before_any_app_hears_of_it() {
    let rig = PageRig::new();
    let shop = app_url("Shop", SHOP, &[]);
    let twice = [
        app_url("Api", "http://localhost:4000/", &[]),
        app_url("Api", "http://localhost:5000/", &[]),
    ];
    let urls = [&[shop][..], &twice].concat();
    let (_project, mut agent, mut app) = made(&rig, &urls);

    let id = agent.send_call("page_check", json!({"app": "Shp"}));
    let (code_of, text) = failed(&mut agent, id);
    assert_eq!(code_of, "unknown_app");
    assert!(text.contains(SHOP) && text.contains("Shop"), "{text}");
    // Another port of this host isn't the app's, nor is a path of it another app.
    for named in [
        "http://localhost:3001/",
        "http://localhost:3000/admin",
        "Api",
    ] {
        let id = agent.send_call("page_check", json!({"app": named}));
        assert_eq!(code(&mut agent, id), "unknown_app", "{named}");
    }
    for (tool, arguments, wanted) in [
        (
            "page_check",
            json!({"app": "https://example.com/"}),
            "not_supported",
        ),
        ("page_check", json!({"panel": SHOP}), "not_supported"),
        (
            "page_check",
            json!({"panel": "map", "app": "Shop"}),
            "invalid_arguments",
        ),
        ("page_check", json!({}), "invalid_arguments"),
        (
            "page_check",
            json!({"panel": "map", "path": "/a"}),
            "invalid_arguments",
        ),
        (
            "page_check",
            json!({"app": "Shop", "path": "https://example.com/"}),
            "invalid_arguments",
        ),
        (
            "page_check",
            json!({"app": "Shop", "path": "a b"}),
            "invalid_arguments",
        ),
        // The user's own tab is never an agent's.
        (
            "page_read",
            json!({"app": "Shop", "target": "shown"}),
            "not_supported",
        ),
        (
            "page_act",
            json!({"app": "Shop", "target": "shown", "steps": [{"do": "click", "on": "Buy"}]}),
            "not_supported",
        ),
        (
            "page_act",
            json!({"app": "Shop", "target": "test", "steps": [{"do": "go", "path": "//@"}, {"do": "go"}]}),
            "invalid_arguments",
        ),
        (
            "page_act",
            json!({"panel": "map", "target": "test", "steps": [{"do": "go", "path": "/a"}]}),
            "invalid_arguments",
        ),
        (
            "page_read",
            json!({"app": "Shop", "target": "test"}),
            "no_copy",
        ),
    ] {
        let id = agent.send_call(tool, arguments.clone());
        assert_eq!(code(&mut agent, id), wanted, "{tool} {arguments}");
    }
    assert!(app.asked_nothing());
}

#[test]
fn an_app_of_the_repository_waits_for_the_user() {
    let rig = PageRig::new();
    let project = rig.project();
    let shop = app_url("Shop", SHOP, &[]);
    check_out(&project, std::slice::from_ref(&shop));
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    assert_eq!(code(&mut agent, id), "not_approved");
    assert!(app.asked_nothing());
    approve(&mut app, &project, &shop);
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let ask = app.asked();
    app.answer(ask.run, done(), &[]);
    value(&mut agent, id);

    // With another port it is another app, and waits again: also for a run that is at it.
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let run = app.asked().run;
    check_out(&project, &[app_url("Shop", SHOP, &[4000])]);
    assert!(matches!(app.drive(), DaemonMessage::StopPageDrive(stop) if stop.run == run));
    assert!(matches!(app.drive(), DaemonMessage::PageAgentGone(_)));
    assert_eq!(code(&mut agent, id), "not_approved");
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    assert_eq!(code(&mut agent, id), "not_approved");
}

#[test]
fn an_app_of_another_space_is_unknown() {
    let rig = PageRig::new();
    let (_project, _agent, _app) = made(&rig, &[app_url("Shop", SHOP, &[])]);
    let mut stranger = rig.agent(&rig.second_project());
    let id = stranger.send_call("page_check", json!({"app": SHOP}));
    let (code, text) = failed(&mut stranger, id);
    assert_eq!(code, "unknown_app");
    assert!(!text.contains("Shop"), "{text}");
}

#[test]
fn a_run_ends_when_its_app_may_not_be_opened_any_more() {
    let rig = PageRig::new();
    let shop = app_url("Shop", SHOP, &[]);
    let wider = app_url("Shop", SHOP, &[4000]);
    let docs = app_url("Docs", "http://localhost:3000/docs", &[]);
    let (project, mut agent, mut app) = made(&rig, &[shop.clone(), docs.clone()]);

    // What happens to another app URL is nothing to it.
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let run = app.asked().run;
    save(
        &mut app,
        &project,
        &[shop.clone(), docs],
        std::slice::from_ref(&shop),
    );
    app.answer(run, done(), &[]);
    value(&mut agent, id);

    // Changed, then removed.
    let changed = std::slice::from_ref(&wider);
    for (before, after) in [(&[shop][..], changed), (changed, &[])] {
        let id = agent.send_call("page_check", json!({"app": "Shop"}));
        let run = app.asked().run;
        save(&mut app, &project, before, after);
        assert!(matches!(app.drive(), DaemonMessage::StopPageDrive(stop) if stop.run == run));
        assert!(matches!(app.drive(), DaemonMessage::PageAgentGone(_)));
        assert_eq!(code(&mut agent, id), "not_approved");
    }

    // A hidden page nobody is at goes as well.
    save(&mut app, &project, &[], changed);
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let run = app.asked().run;
    app.answer(run, done(), &[]);
    value(&mut agent, id);
    assert!(app.asked_nothing());
    save(&mut app, &project, changed, &[]);
    assert!(matches!(app.drive(), DaemonMessage::PageAgentGone(_)));
}

#[test]
fn what_the_app_refuses_is_said_of_an_app_url() {
    let rig = PageRig::new();
    let (_project, mut agent, mut app) = made(&rig, &[app_url("Shop", SHOP, &[])]);
    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let run = app.asked().run;
    app.refuse(run, PageRefusal::NotApproved);
    let (code_of, text) = failed(&mut agent, id);
    assert_eq!(code_of, "not_approved");
    assert!(text.contains("app URL"), "{text}");

    let id = agent.send_call("page_check", json!({"app": "Shop"}));
    let run = app.asked().run;
    let nobody = PageReport {
        problem: Some("nothing answers at its address: the app isn't running there".to_owned()),
        ..PageReport::default()
    };
    app.answer(run, nobody, &[]);
    let answer = value(&mut agent, id);
    assert_eq!(answer["loaded"], false);
    assert!(answer["problem"]
        .as_str()
        .unwrap()
        .contains("nothing answers"));
}
