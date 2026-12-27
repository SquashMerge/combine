#![cfg(feature = "test-support")]
//! The installed Linear panels on the scheduled MCP path. All provider data is synthetic.

mod daemon_support;
mod linear_support;
mod panel_support;

use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, GetKind, PageRefusalCode, PageRequestedOutcome,
    PanelRefreshProvenance, PanelRefreshRequestedOutcome, PanelState, ParamSource,
    RequestPanelRefresh, ResultAnnouncement, SelectionReason,
};
use combined::core::{
    kind_descriptor, resolve, resolve_panel_kinds, KindIndex, LockInput, PagingMode,
    RefreshRefusal, RunDescriptor,
};
use combined::model::{PluginRef, RefreshPolicy};
use combined::ports::{HostTrust, LoaderOutput, LoaderRun, RunErrorCode, TraceEntry, TraceKind};
use linear_support::{
    shipped_plugins, shipped_timeout, with_bearer, Answer, Reply, Rig, BEARER, DETAIL_PANEL,
    LIST_PANEL, PEER_SECRET,
};
use serde_json::{json, Value};

const MALFORMED: &str = "Linear returned a malformed response";
const DETAIL_TYPE: &str = "combine/issue_detail@1";

fn fixture() -> Value {
    let data: Value = serde_json::from_str(include_str!("fixtures/linear/list.json")).unwrap();
    assert_eq!(data["provenance"], "synthetic");
    data
}

fn detail_fixture() -> Value {
    let data: Value = serde_json::from_str(include_str!("fixtures/linear/detail.json")).unwrap();
    assert_eq!(data["provenance"], "synthetic");
    data
}

fn settings() -> Value {
    json!({"linear.workspace":"Acme","linear.team":"eng"})
}

fn issue(number: u64) -> Value {
    let mut issue = fixture()["issue"].clone();
    issue["id"] = json!(format!("ENG-{number}"));
    issue["uuid"] = json!(format!("abcdef12-3456-7890-abcd-{number:012x}"));
    issue["url"] = json!(format!(
        "https://linear.app/acme/issue/ENG-{number}/check-the-issue-importer"
    ));
    issue
}

fn old_issue_identity(mut issue: Value) -> Value {
    let fields = issue.as_object_mut().unwrap();
    let uuid = fields.remove("uuid").unwrap();
    let key = fields.insert("id".to_owned(), uuid).unwrap();
    fields.insert("identifier".to_owned(), key);
    issue
}

fn args(limit: u64, cursor: Option<&str>) -> Value {
    let mut args = json!({"team":"ENG","limit":limit,"orderBy":"updatedAt"});
    if let Some(cursor) = cursor {
        args["cursor"] = json!(cursor);
    }
    args
}

fn receipt(issues: Vec<Value>, continued: bool, cursor: Value) -> Value {
    json!({"issues":issues,"hasNextPage":continued,"cursor":cursor})
}

fn envelope(payload: Value) -> Value {
    json!({"content":[],"structuredContent":payload})
}

fn page(issues: &[u64], next: Option<&str>) -> Value {
    let mut payload = json!({
        "issues":issues.iter().copied().map(issue).collect::<Vec<_>>(),
        "hasNextPage":next.is_some()
    });
    if let Some(cursor) = next {
        payload["cursor"] = json!(cursor);
    }
    envelope(payload)
}

fn text(payload: &str) -> Value {
    json!({"content":[{"type":"text","text":payload}]})
}

fn head(rig: &mut Rig, previous: Option<u64>) -> u64 {
    rig.summary("list", |panel| {
        panel.state == PanelState::Validated
            && panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|result| Some(result.result_id) != previous)
    })
    .plugin
    .unwrap()
    .announcement
    .unwrap()
    .result_id
}

fn pull(rig: &mut Rig, id: u64) -> Value {
    pull_panel(rig, "list", id)
}

fn pull_panel(rig: &mut Rig, panel: &str, id: u64) -> Value {
    let result = rig.pull(panel, id);
    assert_eq!(result.descriptor.record_type, "combine/issue@1");
    assert!(result.descriptor.columns.is_none() && result.descriptor.x_axis.is_none());
    serde_json::from_str(result.result.as_str()).unwrap()
}

fn assert_source_error(run: &LoaderRun, case: &str, code: &str, message: &str) {
    let LoaderOutput::Returned(ref output) = run.output else {
        panic!("{case}: expected one source error, got {:?}", run.output);
    };
    let data: Value = serde_json::from_str(output).unwrap();
    assert_eq!(
        data,
        json!({
            "type":"combine/issue@1",
            "records":[],
            "page":{"next_cursor":null,"truncated":false},
            "errors":[{"source":"linear/list_issues","code":code,"message":message}]
        }),
        "{case}"
    );
}

fn error_summary(code: &str, message: &str) -> String {
    format!("the loader returned no records and 1 error; the first is {code}: {message}")
}

fn assert_snapshot(result: &Value, keys: &[&str], next: Option<&str>, truncated: bool) {
    assert_eq!(result["type"], "combine/issue@1");
    let records = result["records"].as_array().unwrap();
    let ids: Vec<_> = records
        .iter()
        .map(|record| record["ref"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, keys);
    assert_eq!(
        result["page"],
        json!({"next_cursor":next,"truncated":truncated})
    );
    assert!(result.get("errors").is_none());
}

fn load_page(rig: &mut Rig, cursor: &str) -> u64 {
    match rig.page("list", cursor) {
        PageRequestedOutcome::Published { result_id } => {
            rig.run();
            result_id
        }
        other => panic!("page {cursor} was not published: {other:?}"),
    }
}

fn assert_not_offered(rig: &mut Rig, cursor: &str) {
    let dispatches = rig.dispatches();
    assert!(matches!(
        rig.page("list", cursor),
        PageRequestedOutcome::Refused {
            code: PageRefusalCode::NotOffered,
            ..
        }
    ));
    assert_eq!(rig.dispatches(), dispatches);
    rig.assert_calls(&[]);
}

fn announcement(rig: &mut Rig, later: &[u64]) -> ResultAnnouncement {
    rig.summary("list", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.announcement.as_ref())
            .is_some_and(|a| a.later_pages == later)
    })
    .plugin
    .unwrap()
    .announcement
    .unwrap()
}

#[test]
fn list_envelopes_and_mapping() {
    if !with_bearer("list_envelopes_and_mapping") {
        return;
    }
    let mut rig = Rig::start(settings());
    let payload = receipt(vec![issue(1)], false, Value::Null);
    let mut both = envelope(payload.clone());
    both["content"] = text(r#"{"issues":[],"hasNextPage":false}"#)["content"].clone();
    rig.script([both]);
    rig.start_list(json!({}));
    rig.run();
    let id = head(&mut rig, None);
    let result = pull(&mut rig, id);
    assert_eq!(
        result["records"][0]["ref"],
        json!({"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-1"}),
        "structured MCP content takes precedence over the empty text receipt"
    );
    assert_eq!(
        result["records"][0]["updated_at"],
        fixture()["issue"]["updatedAt"]
    );
    rig.assert_calls(&[args(20, None)]);

    let states = [
        ("triage", "Open"),
        ("backlog", "Open"),
        ("unstarted", "Open"),
        ("started", "InProgress"),
        ("completed", "Closed"),
        ("canceled", "Closed"),
        ("duplicate", "Closed"),
    ];
    let priorities = ["None", "Urgent", "High", "Medium", "Low"];
    let mut issues: Vec<_> = states
        .iter()
        .enumerate()
        .map(|(index, (native, _))| {
            let mut issue = issue(index as u64 + 1);
            issue["statusType"] = json!(native);
            issue["status"] = json!(format!("Custom {native}"));
            if index < priorities.len() {
                issue["priority"] = json!({"value":index,"name":format!("Native {index}")});
            } else if index == 5 {
                for key in ["priority", "assignee", "labels"] {
                    issue.as_object_mut().unwrap().remove(key);
                }
            } else {
                for key in ["priority", "assignee", "labels"] {
                    issue[key] = Value::Null;
                }
            }
            issue
        })
        .collect();
    issues[1]["url"] = json!("https://linear.app/acme/issue/ENG-2/café/%e2%98%83?view=%22#x");
    issues[1]["id"] = json!("eng-2");
    issues[1]["updatedAt"] = json!("0000-02-29t12:34:00z");
    issues[1]["title"] = json!("");
    issues[2]["updatedAt"] = json!(format!("2026-12-01T13:04:59.{}-23:59", "1".repeat(4070)));
    issues[3]["title"] = json!("🧪".repeat(129));
    issues[3]["status"] = json!("\"".repeat(129));
    issues[3]["assignee"] = json!("é".repeat(33));
    issues[3]["priority"]["name"] = json!("π".repeat(129));
    let mut labels = vec![json!("\n".repeat(11))];
    labels.extend((1..18).map(|n| json!(format!("label-{n}"))));
    issues[3]["labels"] = json!(labels);

    let structured = envelope(receipt(issues.clone(), false, json!({"not":"a cursor"})));
    let mut terminal = structured["structuredContent"].clone();
    terminal.as_object_mut().unwrap().remove("cursor");
    let mut text_only = text(&terminal.to_string());
    let content = text_only["content"].as_array_mut().unwrap();
    content.insert(
        0,
        json!({"type":"image","data":"aW1hZ2U=","mimeType":"image/png"}),
    );
    content.push(json!({"type":"text","text":"not JSON, but only the first text counts"}));
    let mut previous = id;
    for reply in [structured, text_only] {
        rig.script([reply]);
        rig.refresh("list");
        rig.run();
        let id = head(&mut rig, Some(previous));
        previous = id;
        let result = pull(&mut rig, id);
        assert_snapshot(
            &result,
            &[
                "ENG-1", "ENG-2", "ENG-3", "ENG-4", "ENG-5", "ENG-6", "ENG-7",
            ],
            None,
            false,
        );
        for (index, (_, state)) in states.iter().enumerate() {
            let record = &result["records"][index];
            assert_eq!(
                record["ref"],
                json!({
                    "backend":"linear","site":"linear.app","scope":"acme/ENG","id":format!("ENG-{}",index+1)
                })
            );
            assert_eq!(record["state"], *state);
            assert_eq!(record["url"], issues[index]["url"]);
            assert_eq!(record["updated_at"], issues[index]["updatedAt"]);
            assert!(record.get("links").is_none() && record.get("ext").is_none());
            if index != 3 {
                assert_eq!(record["native_state"], issues[index]["status"]);
            }
            match priorities.get(index) {
                Some(priority) => {
                    assert_eq!(record["priority"], *priority);
                    if index != 3 {
                        assert_eq!(record["native_priority"], issues[index]["priority"]["name"]);
                    }
                }
                None => {
                    assert!(
                        record.get("priority").is_none() && record.get("native_priority").is_none()
                    );
                    assert_eq!(record["assignees"], json!([]));
                    assert_eq!(record["labels"], json!([]));
                }
            }
        }
        assert_eq!(result["records"][1]["title"], "");
        assert_eq!(result["records"][0]["labels"], json!(["bug"]));
        assert_eq!(result["records"][0]["assignees"], json!(["Ada"]));
        let cut = &result["records"][3];
        assert_eq!(cut["title"], format!("{}…", "🧪".repeat(127)));
        assert_eq!(cut["native_state"], format!("{}…", "\"".repeat(126)));
        assert_eq!(cut["native_priority"], format!("{}…", "π".repeat(126)));
        assert_eq!(cut["assignees"], json!([format!("{}…", "é".repeat(30))]));
        assert_eq!(cut["labels"].as_array().unwrap().len(), 16);
        assert_eq!(cut["labels"][0], format!("{}…", "\n".repeat(10)));
        assert_eq!(cut["labels"][15], "label-15");
        rig.assert_calls(&[args(20, None)]);
    }
}

#[test]
fn list_settings_and_snapshot_replay() {
    if !with_bearer("list_settings_and_snapshot_replay") {
        return;
    }
    let values = json!({
        "linear.workspace":"Acme","linear.team":"eng","linear.page_size":2,"paging.page_size":3
    });
    let mut rig = Rig::start(values.clone());
    rig.write_panel("list", LIST_PANEL, json!({}));
    rig.summary("list", |panel| panel.state == PanelState::Untrusted);
    let manifest = rig.manifest("list");
    assert!(!manifest.approved);
    assert_eq!(
        manifest.unapproved_settings,
        [
            "linear.page_size",
            "linear.team",
            "linear.workspace",
            "paging.page_size"
        ]
    );
    assert!(manifest
        .params
        .iter()
        .all(|param| param.from == ParamSource::Setting));
    let text: Value = serde_json::from_str(&manifest.manifest).unwrap();
    assert_eq!(text["settings"], values);
    assert_eq!(
        text["params"],
        json!({"workspace":"Acme","team":"eng","linear_page_size":2,"shared_page_size":3})
    );
    let cursor = fixture()["cursor"].as_str().unwrap().to_owned();
    let second = "another opaque token";
    rig.script([page(&[1], Some(&cursor))]);
    rig.approve("list", &manifest.manifest_hash);
    rig.run();
    let head_id = head(&mut rig, None);
    let approved = rig.trust.current();
    let approval = approved.file.approval(&manifest.manifest_hash).unwrap();
    assert_eq!(json!(approval.settings), values);
    assert_snapshot(&pull(&mut rig, head_id), &["ENG-1"], Some("2"), false);
    rig.assert_calls(&[args(2, None)]);
    assert_not_offered(&mut rig, "3");

    // The first prefix changed between runs. This is a replacement, not an append.
    rig.script([page(&[8], Some(&cursor)), page(&[2], Some(second))]);
    let two = load_page(&mut rig, "2");
    assert_eq!(announcement(&mut rig, &[two]).result_id, head_id);
    assert_snapshot(&pull(&mut rig, two), &["ENG-8", "ENG-2"], Some("3"), false);
    rig.assert_calls(&[args(2, None), args(2, Some(&cursor))]);

    rig.script([
        page(&[8], Some(&cursor)),
        page(&[2], Some(second)),
        page(&[3, 4], None),
    ]);
    let three = load_page(&mut rig, "3");
    announcement(&mut rig, &[three]);
    assert_snapshot(
        &pull(&mut rig, three),
        &["ENG-8", "ENG-2", "ENG-3", "ENG-4"],
        None,
        false,
    );
    rig.assert_calls(&[args(2, None), args(2, Some(&cursor)), args(2, Some(second))]);

    rig.script([page(&[1], Some(&cursor))]);
    rig.refresh("list");
    rig.run();
    let new_head = head(&mut rig, Some(head_id));
    assert_eq!(announcement(&mut rig, &[]).result_id, new_head);
    assert_snapshot(&pull(&mut rig, new_head), &["ENG-1"], Some("2"), false);
    rig.assert_calls(&[args(2, None)]);
    assert_not_offered(&mut rig, "3");
    rig.script([page(&[1], Some(&cursor)), page(&[2], Some(second))]);
    load_page(&mut rig, "2");
    rig.assert_calls(&[args(2, None), args(2, Some(&cursor))]);
    // Exactly 2048 UTF-8 bytes. The capped response still has to validate its cursor.
    let cap = "α".repeat(1024);
    rig.script([
        page(&[1], Some(&cursor)),
        page(&[2], Some(second)),
        page(&[3], Some(&cap)),
    ]);
    let three = load_page(&mut rig, "3");
    assert_snapshot(
        &pull(&mut rig, three),
        &["ENG-1", "ENG-2", "ENG-3"],
        None,
        true,
    );
    rig.assert_calls(&[args(2, None), args(2, Some(&cursor)), args(2, Some(second))]);
    assert_not_offered(&mut rig, "4");

    rig.script([page(&[1], Some(&cursor))]);
    rig.refresh("list");
    rig.run();
    head(&mut rig, Some(new_head));
    rig.assert_calls(&[args(2, None)]);
    rig.script([page(&[], None)]);
    let shorter = load_page(&mut rig, "2");
    assert_snapshot(&pull(&mut rig, shorter), &[], None, false);
    rig.assert_calls(&[args(2, None)]);

    for (name, params, limit) in [
        ("linear-size", json!({"linear_page_size":4}), 4),
        ("panel-size", json!({"page_size":200}), 20),
    ] {
        rig.write_panel(name, LIST_PANEL, params);
        rig.summary(name, |panel| panel.state == PanelState::Untrusted);
        let manifest = rig.manifest(name);
        let bound: Value = serde_json::from_str(&manifest.manifest).unwrap();
        assert_eq!(
            bound["settings"].get("linear.page_size").is_none(),
            name == "linear-size"
        );
        assert_eq!(bound["settings"]["paging.page_size"], 3);
        rig.script([page(&[1], None)]);
        rig.approve(name, &manifest.manifest_hash);
        rig.run();
        let panel = rig.summary(name, |panel| panel.state == PanelState::Validated);
        let id = panel.plugin.unwrap().announcement.unwrap().result_id;
        assert_snapshot(&pull_panel(&mut rig, name, id), &["ENG-1"], None, false);
        rig.assert_calls(&[args(limit, None)]);
    }

    let mut rig =
        Rig::start(json!({"linear.workspace":"wrong","linear.team":"OLD","paging.page_size":7}));
    rig.write_panel("list", LIST_PANEL, json!({"workspace":"ACME","team":"eNg"}));
    rig.summary("list", |panel| panel.state == PanelState::Untrusted);
    let manifest = rig.manifest("list");
    let text: Value = serde_json::from_str(&manifest.manifest).unwrap();
    assert_eq!(text["settings"], json!({"paging.page_size":7}));
    assert_eq!(
        text["params"],
        json!({"workspace":"ACME","team":"eNg","shared_page_size":7})
    );
    rig.script([page(&[1], None)]);
    rig.approve("list", &manifest.manifest_hash);
    rig.run();
    let id = head(&mut rig, None);
    assert_snapshot(&pull(&mut rig, id), &["ENG-1"], None, false);
    rig.assert_calls(&[args(7, None)]);

    let mut rig = Rig::start(json!({"linear.workspace":"Acme","paging.page_size":201}));
    for (name, params) in [
        ("missing-team", json!({"shared_page_size":2})),
        ("bad-team", json!({"team":"_ENG","shared_page_size":2})),
        (
            "bad-workspace",
            json!({"team":"ENG","workspace":"-acme","shared_page_size":2}),
        ),
        ("bad-losing-size", json!({"team":"ENG","page_size":1})),
        (
            "bad-panel-size",
            json!({"team":"ENG","page_size":1.5,"shared_page_size":2}),
        ),
    ] {
        rig.write_panel(name, LIST_PANEL, params);
        rig.summary(name, |panel| {
            panel
                .error
                .as_ref()
                .is_some_and(|e| e.code == "invalid_params")
        });
        assert!(matches!(
            rig.panel.panels.refresh(&rig.panel.space, name),
            Err(RefreshRefusal::InvalidParams(_))
        ));
    }
    assert_eq!(rig.dispatches(), 0);
    rig.assert_calls(&[]);
}

#[test]
fn list_rejects_malformed_snapshots() {
    if !with_bearer("list_rejects_malformed_snapshots") {
        return;
    }
    let valid = receipt(vec![issue(1)], false, Value::Null);
    let mut authoritative = text(&valid.to_string());
    authoritative["structuredContent"] = json!({"issues":[],"hasNextPage":"false"});
    let mut text_first = text("not JSON");
    text_first["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":valid.to_string()}));
    let mut big_structured = valid.clone();
    big_structured["unused"] = json!("é".repeat(131_072));
    let mut cases = vec![
        ("no text or structure", json!({"content":[]})),
        ("malformed first text", text_first),
        ("authoritative malformed structure", authoritative),
        ("an array is not a payload", text("[]")),
        ("no alternative wrapper", envelope(json!({"data":valid}))),
        ("oversize compact structure", envelope(big_structured)),
        (
            "oversize raw text",
            text(&format!("{}{}", valid, " ".repeat(262_144))),
        ),
        (
            "issues is not an array",
            envelope(json!({"issues":{},"hasNextPage":false})),
        ),
        ("missing hasNextPage", envelope(json!({"issues":[]}))),
        (
            "page over the limit",
            page(&(1..=21).collect::<Vec<_>>(), None),
        ),
        ("empty continuation", page(&[], Some("opaque"))),
        ("empty cursor", page(&[1], Some(""))),
        (
            "non-string cursor",
            envelope(receipt(vec![issue(1)], true, json!(12))),
        ),
        (
            "oversize escaped cursor",
            page(&[1], Some(&"\"".repeat(1025))),
        ),
    ];

    // Each change spoils one otherwise valid issue, preceded by a valid row in the same page.
    for (case, pointer, value) in [
        ("bad UUID", "/uuid", json!("not-a-uuid")),
        ("bad title", "/title", Value::Null),
        ("empty native status", "/status", json!("")),
        ("unknown state type", "/statusType", json!("Started")),
        ("wrong labels shape", "/labels", json!("bug")),
        ("empty label", "/labels/0", json!("")),
        ("assignee object", "/assignee", json!({"name":"Ada"})),
        ("empty assignee", "/assignee", json!("")),
        ("fractional priority", "/priority/value", json!(0.5)),
        ("unknown priority", "/priority/value", json!(5)),
        ("empty priority name", "/priority/name", json!("")),
        ("null issue key", "/id", Value::Null),
        ("issue key differs from URL", "/id", json!("ENG-3")),
    ] {
        let mut bad = issue(2);
        *bad.pointer_mut(pointer).unwrap() = value;
        cases.push((
            case,
            envelope(receipt(vec![issue(1), bad], false, Value::Null)),
        ));
    }
    let legacy_issues = vec![issue(1), old_issue_identity(issue(2))];
    let legacy_page = receipt(legacy_issues, false, Value::Null);
    cases.push(("old layout with UUID in id", text(&legacy_page.to_string())));
    for url in [
        "http://linear.app/acme/issue/ENG-2",
        "https://linear.app.evil.test/acme/issue/ENG-2",
        "https://linear.app:443/acme/issue/ENG-2",
        "https://user@linear.app/acme/issue/ENG-2",
        "https://linear.app/other/issue/ENG-2",
        "https://linear.app/acme/issue/OTHER-2",
        "https://linear.app/acme/issue/ENG-02",
        "https://linear.app/acme/issue/ENG-12345678901234567",
        "https://linear.app/acme/issue/ENG-2/%2e.",
        "https://linear.app/acme/issue/ENG-2/%",
        "https://linear.app/acme/issue/ENG-2/a\\b",
        "https://linear.app/acme/issue/ENG-2/a\u{0085}b",
    ] {
        let mut bad = issue(2);
        bad["url"] = json!(url);
        cases.push((
            url,
            envelope(receipt(vec![issue(1), bad], false, Value::Null)),
        ));
    }
    for date in [
        "1900-02-29T00:00:00Z",
        "2026-12-01T24:00:00Z",
        "2026-12-01T00:00:00.Z",
        "2026-12-01T00:00:00+24:00",
        "2026-12-01T00:00:00-00:60",
        "2026-04-01T00:00:60+01:00",
        "2026-04-02T00:59:60+01:00",
        "2026-04-01T00:00:00Z\n",
    ] {
        let mut bad = issue(2);
        bad["updatedAt"] = json!(date);
        cases.push((
            date,
            envelope(receipt(vec![issue(1), bad], false, Value::Null)),
        ));
    }

    let mut bad = issue(2);
    let mut labels = vec![json!("label"); 16];
    labels.push(Value::Null);
    bad["labels"] = json!(labels);
    cases.push((
        "invalid label beyond the cap",
        envelope(receipt(vec![bad], false, Value::Null)),
    ));
    let mut bad = issue(2);
    let prefix = "https://linear.app/acme/issue/ENG-2/";
    bad["url"] = json!(format!("{prefix}{}", "x".repeat(4096 - prefix.len())));
    bad["updatedAt"] = json!(format!("2026-01-01T00:00:00.{}Z", "1".repeat(4075)));
    cases.push((
        "mapped record over 8 KiB",
        envelope(receipt(vec![bad.clone()], false, Value::Null)),
    ));
    bad["url"] = issue(2)["url"].clone();
    bad["updatedAt"] = json!(format!("2026-01-01T00:00:00.{}Z", "1".repeat(4076)));
    cases.push((
        "date over 4096 bytes",
        envelope(receipt(vec![bad], false, Value::Null)),
    ));
    let mut by_uuid = issue(2);
    by_uuid["uuid"] = json!(issue(1)["uuid"].as_str().unwrap().to_uppercase());
    let mut by_key = issue(1);
    by_key["uuid"] = issue(2)["uuid"].clone();
    by_key["id"] = json!("eng-1");
    by_key["url"] = json!("https://linear.app/acme/issue/ENG-1/different-slug");
    cases.push((
        "duplicate UUID ignoring case",
        envelope(receipt(vec![issue(1), by_uuid], false, Value::Null)),
    ));
    cases.push((
        "duplicate normalized ref",
        envelope(receipt(vec![issue(1), by_key], false, Value::Null)),
    ));
    let invalid_unicode = valid.to_string().replace(
        "Check the issue importer",
        &format!("{}\\ud800", "x".repeat(600)),
    );
    cases.push(("lone surrogate beyond title cut", text(&invalid_unicode)));

    // The HTTPS stand-in has a bounded ledger. Use a fresh peer for each batch.
    for batch in cases.chunks(15) {
        let mut rig = Rig::start(settings());
        rig.script([page(&[9], None)]);
        rig.start_list(json!({}));
        rig.run();
        let keep = head(&mut rig, None);
        let drawn = pull(&mut rig, keep);
        rig.assert_calls(&[args(20, None)]);
        for (case, reply) in batch {
            rig.script([reply.clone()]);
            let generation = rig.refresh("list");
            assert_source_error(&rig.run(), case, "source_failed", MALFORMED);
            let failure = rig.last_run("list", Some(generation));
            assert_eq!(failure.code.as_deref(), Some("empty_with_errors"), "{case}");
            assert_eq!(
                failure.message.as_deref(),
                Some(error_summary("source_failed", MALFORMED).as_str())
            );
            assert_eq!(announcement(&mut rig, &[]).result_id, keep);
            assert_eq!(pull(&mut rig, keep), drawn);
            rig.assert_calls(&[args(20, None)]);
        }
    }

    let mut rig = Rig::start(settings());
    let first = "opaque one";
    let second = "opaque two";
    rig.script([page(&[1], Some(first))]);
    rig.start_list(json!({}));
    rig.run();
    head(&mut rig, None);
    rig.assert_calls(&[args(20, None)]);
    rig.script([page(&[1], Some(first)), page(&[2], Some(second))]);
    let two = load_page(&mut rig, "2");
    let listed = announcement(&mut rig, &[two]);
    let drawn = pull(&mut rig, two);
    rig.assert_calls(&[args(20, None), args(20, Some(first))]);
    for (case, reply) in [
        ("malformed continuation at cap", page(&[3], Some(""))),
        ("repeated continuation at cap", page(&[3], Some(first))),
        ("duplicate identity across pages", page(&[1], None)),
    ] {
        rig.script([page(&[1], Some(first)), page(&[2], Some(second)), reply]);
        assert_eq!(
            rig.page("list", "3"),
            PageRequestedOutcome::Failed {
                code: "empty_with_errors".to_owned(),
                message: error_summary("source_failed", MALFORMED),
            },
            "{case}"
        );
        assert_source_error(&rig.run(), case, "source_failed", MALFORMED);
        assert_eq!(announcement(&mut rig, &[two]), listed);
        assert_eq!(pull(&mut rig, two), drawn);
        rig.assert_calls(&[
            args(20, None),
            args(20, Some(first)),
            args(20, Some(second)),
        ]);
    }
    rig.script([
        page(&[1], Some(first)),
        page(&[2], Some(second)),
        page(&[3], None),
    ]);
    let three = load_page(&mut rig, "3"); // The same offer survived each failed attempt.
    assert_snapshot(
        &pull(&mut rig, three),
        &["ENG-1", "ENG-2", "ENG-3"],
        None,
        false,
    );
    rig.assert_calls(&[
        args(20, None),
        args(20, Some(first)),
        args(20, Some(second)),
    ]);
}

#[test]
fn list_preserves_mcp_refusals() {
    if !with_bearer("list_preserves_mcp_refusals") {
        return;
    }
    let private_team = "FIXTUREPRIVATE";
    let mut rig = Rig::start(json!({"linear.workspace":"Acme","linear.team":private_team}));
    rig.write_panel("list", LIST_PANEL, json!({}));
    rig.summary("list", |panel| panel.state == PanelState::Untrusted);
    assert!(matches!(
        rig.panel.panels.refresh(&rig.panel.space, "list"),
        Err(RefreshRefusal::Untrusted)
    ));
    assert_eq!(rig.dispatches(), 0);
    rig.assert_calls(&[]);

    let manifest = rig.manifest("list");
    for (case, stale, tools) in [
        ("stale definition", true, &["list_issues"][..]),
        (
            "missing exact tool",
            false,
            &["List_issues", "get_issue"][..],
        ),
    ] {
        rig.grant(tools, shipped_timeout(), stale, false);
        let generation = if stale {
            rig.approve("list", &manifest.manifest_hash);
            None
        } else {
            Some(rig.refresh("list"))
        };
        let run = rig.run();
        assert_eq!(run.trace.entries(), [TraceEntry::denied(TraceKind::Mcp)]);
        let LoaderOutput::Failed(failure) = run.output else {
            panic!("{case}: expected a host refusal, got {:?}", run.output);
        };
        assert_eq!(failure.code, RunErrorCode::NotApproved, "{case}");
        assert_eq!(failure.summary, "MCP tool is not approved");
        let last = rig.last_run("list", generation);
        assert_eq!(last.code.as_deref(), Some("not_approved"));
        assert!(!run.trace.to_json().contains(private_team));
        rig.assert_calls(&[]);
    }

    let args = json!({"team":private_team,"limit":20,"orderBy":"updatedAt"});
    let mut unauthorized = Reply::status("401 Unauthorized");
    unauthorized.headers.push((
        "WWW-Authenticate",
        format!("Bearer realm=\"{PEER_SECRET}\"").into_bytes(),
    ));
    unauthorized.body = PEER_SECRET.as_bytes().to_vec();
    let mut forbidden = Reply::status("403 Forbidden");
    forbidden.body = PEER_SECRET.as_bytes().to_vec();
    let tool_error = json!({"isError":true,"content":[{"type":"text","text":PEER_SECRET}]});
    let (release, held) = tokio::sync::watch::channel(false);
    let mut timeout = Reply::json(json!({"error":PEER_SECRET}));
    timeout.hold = Some(held);

    for (case, answer, code, message, backoff) in [
        (
            "missing bearer",
            None,
            "auth_required",
            "MCP server authentication is required",
            false,
        ),
        (
            "HTTP 401",
            Some(Answer::Http(unauthorized)),
            "auth_required",
            "MCP server authentication is required",
            false,
        ),
        (
            "HTTP 403",
            Some(Answer::Http(forbidden)),
            "source_failed",
            "MCP source failed",
            true,
        ),
        (
            "tool error",
            Some(tool_error.into()),
            "source_failed",
            "MCP source failed",
            true,
        ),
        (
            "held reply",
            Some(Answer::Http(timeout)),
            "source_timeout",
            "MCP source timed out",
            true,
        ),
    ] {
        let mut rig = Rig::start(json!({"linear.workspace":"Acme","linear.team":private_team}));
        let called = answer.is_some();
        let timeout = match code {
            "source_timeout" => 1_000,
            _ => shipped_timeout(),
        };
        rig.grant(&["list_issues"], timeout, false, !called);
        rig.script(answer);
        rig.start_list(json!({}));
        if code == "source_timeout" {
            rig.wait_for_tool(); // Keep the body held until the source deadline is reported.
        }
        let run = rig.run();
        assert_source_error(&run, case, code, message);
        let last = rig.last_run("list", None);
        assert_eq!(last.code.as_deref(), Some("empty_with_errors"));
        assert_eq!(
            last.message.as_deref(),
            Some(error_summary(code, message).as_str())
        );
        let public = format!("{} {:?}", run.trace.to_json(), last.message);
        for private in [BEARER, PEER_SECRET, private_team] {
            assert!(!public.contains(private), "{case}: private data escaped");
        }
        rig.assert_calls(if called {
            std::slice::from_ref(&args)
        } else {
            &[]
        });
        if code == "source_timeout" {
            release.send_replace(true);
        }
        if backoff {
            let generation = rig.refresh("list");
            assert_source_error(
                &rig.run(),
                case,
                "rate_limited",
                "MCP source is backing off",
            );
            assert_eq!(
                rig.last_run("list", Some(generation)).code.as_deref(),
                Some("empty_with_errors")
            );
            rig.assert_calls(&[]);
        }
    }
}

#[test]
fn list_resolves_shared_issue_kind() {
    if !with_bearer("list_resolves_shared_issue_kind") {
        return;
    }
    let mut rig = Rig::start(settings());
    rig.script([envelope(receipt(
        vec![fixture()["issue"].clone()],
        false,
        Value::Null,
    ))]);
    rig.start_list(json!({}));
    rig.run();
    let id = head(&mut rig, None);
    let result = rig.pull("list", id);
    let execution = linear_execution(&mut rig, "list");

    let (_config, trust) = shipped_plugins(&["linear", "github", "jira"]);
    let installed = trust.current();
    let space = rig.panel.space.0.clone();
    let index = KindIndex::new();
    let lock = LockInput::Missing;
    let hash = result.kind_hash.as_deref().unwrap();
    let definition = pull_kind(&mut rig, hash);

    for reference in [LIST_PANEL, "github@2/issues", "jira@2/issue-list"] {
        let resolved = resolve(
            &PluginRef::parse(reference).unwrap(),
            &space,
            &installed.plugins,
            &lock,
        )
        .unwrap();
        if reference == LIST_PANEL {
            assert_eq!(resolved.panel_type.title, "Linear issues");
            assert_eq!(resolved.panel_type.refresh, RefreshPolicy::Manual);
        }
        let kinds =
            resolve_panel_kinds(&resolved, &space, &installed.plugins, &lock, &index).unwrap();
        assert!(kinds.reads.is_empty());
        let kind = kinds.filled.unwrap();
        assert_eq!(kind.id().to_string(), "combine/issue-list");
        assert_eq!(kind.major(), 1);
        assert_eq!(kind.kind_hash(), hash);
        assert_eq!(kind.contract_hash(), execution["kind"]["contract"]);
        assert_eq!(kind.view(), definition.get("view"));
        let selection = kind.selection().unwrap();
        assert_eq!(
            (selection.sets(), selection.value()),
            (Some("selected_issue"), Some("/ref"))
        );
        assert_eq!(
            kind.definition()["selection"],
            execution["kind"]["selection"]
        );
        let descriptor = kind_descriptor(&resolved.install.name, &kind);
        assert_eq!(descriptor.hash(), result.descriptor_hash);
        let RunDescriptor::Registry(descriptor) = descriptor else {
            panic!("{reference} must use the registry issue type");
        };
        assert_eq!(descriptor.record_type.name(), result.descriptor.record_type);
        let paging = descriptor.paging.unwrap();
        assert_eq!(
            (paging.mode, paging.key.as_str()),
            (PagingMode::Snapshot, "/ref")
        );
        assert!(descriptor.columns.is_empty() && descriptor.x_axis.is_none());
    }
    assert_eq!(
        serde_json::to_value(&result.descriptor).unwrap(),
        json!({"record_type":"combine/issue@1","columns":null,"x_axis":null})
    );
    rig.assert_calls(&[args(20, None)]);
}

fn pull_kind(rig: &mut Rig, hash: &str) -> Value {
    let request = rig.next_request();
    rig.client.send(&ClientMessage::GetKind(GetKind {
        request,
        hash: hash.to_owned(),
    }));
    let DaemonMessage::Kind(wire_kind) = rig.answer(request) else {
        panic!("the admitted result must reference a pullable View");
    };
    assert_eq!(wire_kind.hash, hash);
    let definition: Value = serde_json::from_str(wire_kind.definition.as_str()).unwrap();
    assert_ne!(definition["view"], json!({}));
    definition
}

fn linear_execution(rig: &mut Rig, panel: &str) -> Value {
    let manifest = rig.manifest(panel);
    assert!(manifest.approved);
    let execution: Value = serde_json::from_str(&manifest.manifest).unwrap();
    assert_eq!(
        execution["capabilities"],
        json!({"cli":[],"mcp":["linear/get_issue","linear/list_comments","linear/list_issues"]})
    );
    execution
}

fn start_list_for_selection(rig: &mut Rig) -> Value {
    rig.script([page(&[1], None)]);
    rig.start_list(json!({}));
    rig.run();
    let id = head(rig, None);
    let result = pull(rig, id);
    rig.assert_calls(&[args(20, None)]);
    result["records"][0].clone()
}

fn start_detail(rig: &mut Rig) {
    rig.write_panel("detail", DETAIL_PANEL, json!({}));
    rig.summary("detail", |panel| panel.state == PanelState::Untrusted);
    let manifest = rig.manifest("detail");
    rig.approve("detail", &manifest.manifest_hash);
}

fn detail_calls() -> [(&'static str, Value); 2] {
    [
        ("get_issue", json!({"id":"ENG-1"})),
        (
            "list_comments",
            json!({"issueId":"ENG-1","limit":100,"orderBy":"createdAt"}),
        ),
    ]
}

fn detail_draw(rig: &mut Rig, previous: Option<u64>) -> ResultAnnouncement {
    rig.summary("detail", |panel| {
        panel.state == PanelState::Validated
            && panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|result| Some(result.result_id) != previous)
    })
    .plugin
    .unwrap()
    .announcement
    .unwrap()
}

fn comment_page(count: usize) -> Value {
    let comment = detail_fixture()["comment"].clone();
    let comments: Vec<_> = (0..count)
        .map(|i| {
            let mut comment = comment.clone();
            comment["body"] = json!(format!("{i}: {}", comment["body"].as_str().unwrap()));
            comment
        })
        .collect();
    json!({"comments":comments,"hasNextPage":false})
}

fn refresh_detail(rig: &mut Rig, draw: &ResultAnnouncement) {
    let request = rig.next_request();
    rig.client
        .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            request,
            space: rig.panel.space.0.clone(),
            panel: "detail".to_owned(),
            result_id: Some(draw.result_id),
            revision: None,
            target_generation: draw.target_generation,
            provenance: PanelRefreshProvenance::Gesture,
        }));
    let DaemonMessage::PanelRefreshRequested(reply) = rig.answer(request) else {
        panic!(
            "refresh of detail {} did not receive an acknowledgement",
            draw.result_id
        );
    };
    assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
}

fn pull_detail(rig: &mut Rig, draw: &ResultAnnouncement) -> Value {
    assert!(draw.later_pages.is_empty());
    let result = rig.pull("detail", draw.result_id);
    assert_eq!(result.descriptor.record_type, DETAIL_TYPE);
    serde_json::from_str(result.result.as_str()).unwrap()
}

fn assert_detail_record(
    result: Value,
    issue: &Value,
    body: &Value,
    comments: &Value,
    total: Option<u64>,
) {
    let mut expected = json!({
        "issue":issue,
        "body_markdown":body,
        "comments":comments["comments"].as_array().unwrap().iter().take(20).map(|comment| {
            let mut shown = json!({
                "author":comment["author"]["name"],
                "created_at":comment["createdAt"],
                "body_markdown":comment["body"]
            });
            if let Some(id) = comment["id"].as_str().filter(|id| id.len() == 36) {
                shown["id"] = json!(id.to_lowercase());
            }
            shown["url"] = issue["url"].clone();
            shown
        }).collect::<Vec<_>>()
    });
    match total {
        Some(total) => expected["comments_total"] = json!(total),
        None => expected["comments_coverage"] = json!("All comments shown"),
    }
    assert_eq!(result, json!({"type":DETAIL_TYPE,"records":[expected]}));
}

fn assert_detail_unset(rig: &mut Rig, dispatches: usize) {
    let panel = rig.summary("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.selection_empty)
    });
    assert!(panel.error.is_none());
    assert!(panel.plugin.unwrap().announcement.is_none());
    assert_eq!(rig.dispatches(), dispatches);
    rig.assert_calls(&[]);
}

/// Each of the two calls is slower than the 2,250 ms the plugin's definition first allowed (#424),
/// and both together fit into the loader's own time.
#[test]
fn two_slow_detail_calls_fit_the_shipped_definition_and_one_run() {
    if !with_bearer("two_slow_detail_calls_fit_the_shipped_definition_and_one_run") {
        return;
    }
    const SLOW: Duration = Duration::from_millis(2_500);
    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    start_detail(&mut rig);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );
    let data = detail_fixture();
    let comments = comment_page(3);
    let (issue_sent, issue_held) = tokio::sync::watch::channel(false);
    let (comments_sent, comments_held) = tokio::sync::watch::channel(false);
    rig.script([
        Answer::HeldResult(envelope(data["issue"].clone()), issue_held),
        Answer::HeldResult(envelope(comments.clone()), comments_held),
    ]);

    rig.select(&listed["ref"], SelectionReason::Gesture, None);
    for (calls, sent) in [(1, issue_sent), (2, comments_sent)] {
        rig.wait_for_tools(calls);
        std::thread::sleep(SLOW);
        sent.send_replace(true);
    }

    rig.run();
    let draw = detail_draw(&mut rig, None);
    assert_detail_record(
        pull_detail(&mut rig, &draw),
        &listed,
        &data["issue"]["description"],
        &comments,
        None,
    );
    rig.assert_tool_calls(&detail_calls());
}

#[test]
fn linear_detail_calls_get_issue_then_list_comments() {
    if !with_bearer("linear_detail_calls_get_issue_then_list_comments") {
        return;
    }
    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    let dispatches = rig.dispatches();
    start_detail(&mut rig);
    assert_detail_unset(&mut rig, dispatches);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );

    let data = detail_fixture();
    let selected = &listed["ref"];
    let mut comments = comment_page(20);
    comments["comments"][0]["id"] = json!("ABCDEF12-3456-7890-abcd-000000000101");
    // Not one of Linear's: the comment is shown without it.
    comments["comments"][2]["id"] = json!("comment-3");
    comments["comments"][3]["id"] = json!(4);
    comments["comments"][1]["parentId"] = comments["comments"][0]["id"].clone();
    comments["cursor"] = json!({"ignored_on_terminal":true});
    let mut issue_reply = envelope(data["issue"].clone());
    issue_reply["content"] = text(r#"{"issue":"not the selected payload"}"#)["content"].clone();
    let mut comments_reply = text(&comments.to_string());
    comments_reply["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":"not the selected payload"}));
    let (release, held) = tokio::sync::watch::channel(false);
    rig.script([issue_reply.into(), Answer::HeldResult(comments_reply, held)]);
    rig.select(selected, SelectionReason::Gesture, None);
    rig.wait_for_tools(2);
    let in_flight = rig.summary("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| !plugin.selection_empty)
    });
    assert!(in_flight.plugin.unwrap().announcement.is_none());
    release.send_replace(true);
    rig.run();
    let mut draw = detail_draw(&mut rig, None);
    assert_detail_record(
        pull_detail(&mut rig, &draw),
        &listed,
        &data["issue"]["description"],
        &comments,
        None,
    );
    assert_eq!(
        detail_calls().map(|(name, _)| name),
        ["get_issue", "list_comments"]
    );
    rig.assert_tool_calls(&detail_calls());

    let mut incompatible = selected.clone();
    for (field, other) in [
        ("backend", "github"),
        ("site", "other.linear.app"),
        ("scope", "other/ENG"),
        ("id", "eng-1"),
    ] {
        incompatible = selected.clone();
        incompatible[field] = json!(other);
        rig.select(&incompatible, SelectionReason::Gesture, None);
        rig.run();
        draw = detail_draw(&mut rig, Some(draw.result_id));
        assert_eq!(
            pull_detail(&mut rig, &draw),
            json!({"type":DETAIL_TYPE,"records":[]}),
            "{field} is incompatible"
        );
        rig.assert_calls(&[]);
    }
    let dispatches = rig.dispatches();
    rig.select(&Value::Null, SelectionReason::Cleared, Some(&incompatible));
    assert_detail_unset(&mut rig, dispatches);

    let mut issue_without_description = data["issue"].clone();
    issue_without_description["description"] = Value::Null;
    let comments = comment_page(21);
    rig.script([
        text(&issue_without_description.to_string()),
        text(&comments.to_string()),
    ]);
    rig.select(selected, SelectionReason::Restore, None);
    let (context, _) = rig.run_with_selection();
    let context = context.unwrap();
    assert_eq!(context.state["selected_issue"], *selected);
    assert_eq!(context.last, None);
    draw = detail_draw(&mut rig, Some(draw.result_id));
    assert_detail_record(
        pull_detail(&mut rig, &draw),
        &listed,
        &json!(""),
        &comments,
        Some(21),
    );
    rig.assert_tool_calls(&detail_calls());

    let mut continuing = comment_page(100);
    continuing["hasNextPage"] = json!(true);
    continuing["cursor"] = json!("opaque next page");
    continuing["totalCount"] = json!(125);
    for (comments, total) in [
        (comment_page(0), None),
        (comment_page(100), Some(100)),
        (continuing, Some(125)),
    ] {
        rig.script([envelope(data["issue"].clone()), envelope(comments.clone())]);
        refresh_detail(&mut rig, &draw);
        rig.run();
        draw = detail_draw(&mut rig, Some(draw.result_id));
        assert_detail_record(
            pull_detail(&mut rig, &draw),
            &listed,
            &data["issue"]["description"],
            &comments,
            total,
        );
        rig.assert_tool_calls(&detail_calls());
    }

    // Without a known total the first comments are shown, and said not to be all.
    let mut no_total = comment_page(100);
    no_total["hasNextPage"] = json!(true);
    no_total["cursor"] = json!("next");
    rig.script([envelope(data["issue"].clone()), text(&no_total.to_string())]);
    refresh_detail(&mut rig, &draw);
    rig.run();
    draw = detail_draw(&mut rig, Some(draw.result_id));
    let result = pull_detail(&mut rig, &draw);
    let record = &result["records"][0];
    assert_eq!(record["comments"].as_array().unwrap().len(), 20);
    assert_eq!(record["comments_coverage"], "More comments not counted");
    assert!(record.get("comments_total").is_none());
    rig.assert_tool_calls(&detail_calls());
}

fn assert_detail_error(run: &LoaderRun, case: &str, source: &str, message: &str) {
    let LoaderOutput::Returned(ref output) = run.output else {
        panic!("{case}: expected one source error, got {:?}", run.output);
    };
    assert_eq!(
        serde_json::from_str::<Value>(output).unwrap(),
        json!({
            "type":DETAIL_TYPE,
            "records":[],
            "errors":[{"source":source,"code":"source_failed","message":message}]
        }),
        "{case}"
    );
}

fn assert_rejected_detail(case: &str, issue_reply: Value, comments_reply: Option<Value>) {
    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );
    rig.select(&listed["ref"], SelectionReason::Gesture, None);
    let (source, calls) = if comments_reply.is_some() {
        ("linear/list_comments", 2)
    } else {
        ("linear/get_issue", 1)
    };
    rig.script(std::iter::once(issue_reply).chain(comments_reply));
    start_detail(&mut rig);
    assert_detail_error(&rig.run(), case, source, MALFORMED);
    let panel = rig.summary("detail", |panel| panel.state == PanelState::Failed);
    let error = panel.error.unwrap();
    assert_eq!(error.code, "empty_with_errors", "{case}");
    assert_eq!(
        error.message,
        error_summary("source_failed", MALFORMED),
        "{case}"
    );
    assert!(panel.plugin.unwrap().announcement.is_none(), "{case}");
    rig.assert_tool_calls(&detail_calls()[..calls]);
}

fn detail_run(issue: &Value, comments: &Value) -> Value {
    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );
    rig.select(&listed["ref"], SelectionReason::Gesture, None);
    rig.script([envelope(issue.clone()), envelope(comments.clone())]);
    start_detail(&mut rig);
    rig.run();
    let draw = detail_draw(&mut rig, None);
    pull_detail(&mut rig, &draw)["records"][0].take()
}

/// A comment has its own link when Linear gives a usable one, else the issue's, else none. None of
/// them costs the user the detail.
#[test]
fn detail_comments_have_a_link_the_record_takes() {
    if !with_bearer("detail_comments_have_a_link_the_record_takes") {
        return;
    }
    const ISSUE: &str = "https://linear.app/acme/issue/ENG-1";
    let own = format!("{ISSUE}#comment-12345678");
    let mut issue = detail_fixture()["issue"].clone();
    let mut comments = comment_page(6);
    for (at, url) in [
        json!(own),
        json!(own.replace("https", "HTTPS")),
        json!(format!("{own}%")),
        json!("https://example.com/acme/issue/ENG-1#comment-12345678"),
        json!(7),
    ]
    .into_iter()
    .enumerate()
    {
        comments["comments"][at]["url"] = url;
    }
    let long = format!("{ISSUE}/{}", "x".repeat(300));
    for (url, fallback) in [
        (ISSUE, json!(ISSUE)),
        ("HTTPS://linear.app/acme/issue/ENG-1", json!(ISSUE)),
        (&long, Value::Null),
    ] {
        issue["url"] = json!(url);
        let detail = detail_run(&issue, &comments);
        let links: Vec<_> = (0..6).map(|at| &detail["comments"][at]["url"]).collect();
        assert_eq!(
            links,
            [
                &json!(own),
                &json!(own),
                &fallback,
                &fallback,
                &fallback,
                &fallback
            ],
            "{url}"
        );
    }
}

/// Every part of it is as large as the loader lets it be, and nothing had to give way.
#[test]
fn the_largest_detail_is_shown_whole() {
    if !with_bearer("the_largest_detail_is_shown_whole") {
        return;
    }
    let mut issue = detail_fixture()["issue"].clone();
    issue["description"] = json!("d".repeat(40_000));
    let mut comments = comment_page(20);
    for comment in comments["comments"].as_array_mut().unwrap() {
        comment["id"] = json!("abcdef12-3456-7890-abcd-000000000101");
        comment["author"]["name"] = json!("a".repeat(300));
        comment["body"] = json!("b".repeat(9_000));
        comment["createdAt"] = json!(format!("2026-04-01T00:00:00.{}Z", "1".repeat(43)));
        let start = "https://linear.app/acme/issue/ENG-1#";
        comment["url"] = json!(format!("{start}{}", "c".repeat(300 - start.len())));
    }
    let detail = detail_run(&issue, &comments);
    let shown = detail["comments"].as_array().unwrap();
    assert_eq!(shown.len(), 20);
    for comment in shown {
        assert_eq!(comment["created_at"].as_str().unwrap().len(), 64);
        assert_eq!(comment["url"].as_str().unwrap().len(), 300);
        assert_eq!(comment["id"].as_str().unwrap().len(), 36);
    }
    // The issue here is far below its own 8 KiB, which leave the sum below 256 KiB.
    assert!(detail.to_string().len() + 8 * 1024 < 220_000);
}

#[test]
fn detail_rejects_malformed_replies() {
    if !with_bearer("detail_rejects_malformed_replies") {
        return;
    }
    assert_rejected_detail(
        "a different issue in the same team",
        envelope(issue(2)),
        None,
    );

    let data = detail_fixture();
    let issue = &data["issue"];
    assert_rejected_detail(
        "old layout with UUID in id",
        text(&old_issue_identity(issue.clone()).to_string()),
        None,
    );
    for (field, value) in [
        ("description", json!({"body":"not Markdown"})),
        ("updatedAt", json!("2026-04-02T00:59:60+01:00")),
        ("id", json!("ENG-2")),
        ("uuid", json!("not-a-uuid")),
    ] {
        let mut malformed = issue.clone();
        malformed[field] = value;
        assert_rejected_detail(field, envelope(malformed), None);
    }
    let mut oversized = issue.clone();
    let prefix = "https://linear.app/Acme/issue/ENG-1/";
    oversized["url"] = json!(format!("{prefix}{}", "x".repeat(4096 - prefix.len())));
    let long_date = format!("2026-04-01T00:00:00.{}Z", "1".repeat(4075));
    oversized["updatedAt"] = json!(long_date);
    assert_rejected_detail("embedded issue over 8 KiB", envelope(oversized), None);

    let mut late_bad_item = comment_page(21);
    late_bad_item["comments"][20]["createdAt"] = json!("2026-04-02T00:59:60+01:00");
    let mut long_time = comment_page(1);
    long_time["comments"][0]["createdAt"] =
        json!(format!("2026-04-01T00:00:00.{}Z", "1".repeat(44)));
    let mut late_bad_author = comment_page(21);
    late_bad_author["comments"][20]["author"]["name"] = json!("");
    for (case, comments) in [
        ("invalid timestamp after comment 20", late_bad_item),
        ("empty author after comment 20", late_bad_author),
        ("a comment's time over 64 bytes", long_time),
        ("over 100 comments", comment_page(101)),
    ] {
        assert_rejected_detail(case, envelope(issue.clone()), Some(envelope(comments)));
    }

    for (case, has_next, cursor, total) in [
        (
            "continuing total equals count",
            true,
            json!("next"),
            Some(json!(1)),
        ),
        ("bad continuation cursor", true, json!({}), Some(json!(2))),
        (
            "terminal total differs from count",
            false,
            Value::Null,
            Some(json!(2)),
        ),
        (
            "null is not an omitted total",
            false,
            Value::Null,
            Some(Value::Null),
        ),
        ("fractional total", true, json!("next"), Some(json!(2.5))),
        (
            "unsafe total",
            true,
            json!("next"),
            Some(json!(9_007_199_254_740_992_u64)),
        ),
    ] {
        let mut comments = comment_page(1);
        comments["hasNextPage"] = json!(has_next);
        comments["cursor"] = cursor;
        if let Some(total) = total {
            comments["totalCount"] = total;
        }
        assert_rejected_detail(case, envelope(issue.clone()), Some(envelope(comments)));
    }

    let mut issue_with_body = issue.clone();
    issue_with_body["description"] = json!("b".repeat(32 * 1024));
    let mut comments = comment_page(20);
    for comment in comments["comments"].as_array_mut().unwrap() {
        comment["createdAt"] = json!(long_date);
        comment["body"] = json!("c".repeat(8 * 1024));
    }
    assert!(comments.to_string().len() < 256 * 1024);
    assert_rejected_detail(
        "assembled detail over 256 KiB",
        envelope(issue_with_body),
        Some(envelope(comments)),
    );

    // A tool error on a later refresh must leave the last complete detail on offer.
    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );
    rig.select(&listed["ref"], SelectionReason::Gesture, None);
    rig.script([envelope(issue.clone()), envelope(comment_page(1))]);
    start_detail(&mut rig);
    rig.run();
    let draw = detail_draw(&mut rig, None);
    let original = pull_detail(&mut rig, &draw);
    rig.assert_tool_calls(&detail_calls());

    let mut changed = issue.clone();
    changed["title"] = json!("This title must not publish");
    let (release, held) = tokio::sync::watch::channel(false);
    let tool_error = json!({"isError":true,"content":[{"type":"text","text":PEER_SECRET}]});
    rig.script([
        envelope(changed).into(),
        Answer::HeldResult(tool_error, held),
    ]);
    refresh_detail(&mut rig, &draw);
    rig.wait_for_tools(2);
    let in_flight = rig.summary("detail", |_| true);
    assert_eq!(
        in_flight.plugin.unwrap().announcement.unwrap().result_id,
        draw.result_id
    );
    release.send_replace(true);
    let run = rig.run();
    assert_detail_error(
        &run,
        "comments tool error",
        "linear/list_comments",
        "MCP source failed",
    );
    assert!(!run.trace.to_json().contains(PEER_SECRET));
    let panel = rig.summary("detail", |panel| panel.state == PanelState::Failed);
    let error = panel.error.unwrap();
    assert_eq!(error.code, "empty_with_errors");
    assert_eq!(
        error.message,
        error_summary("source_failed", "MCP source failed")
    );
    let retained = panel.plugin.unwrap().announcement.unwrap();
    assert_eq!(retained.result_id, draw.result_id);
    assert_eq!(pull_detail(&mut rig, &retained), original);
    rig.assert_tool_calls(&detail_calls());
}

#[test]
fn detail_resolves_shared_issue_kind() {
    if !with_bearer("detail_resolves_shared_issue_kind") {
        return;
    }
    let marker = "// --- Receipt and issue mapping";
    let list = include_str!("../../../plugins/linear/issue-list.js");
    let detail = include_str!("../../../plugins/linear/issue-detail.js");
    assert_eq!(
        list.split_once(marker).unwrap().1,
        detail.split_once(marker).unwrap().1
    );

    let mut rig = Rig::start(settings());
    let listed = start_list_for_selection(&mut rig);
    rig.grant(
        &["get_issue", "list_comments"],
        shipped_timeout(),
        false,
        false,
    );
    rig.select(&listed["ref"], SelectionReason::Gesture, None);
    rig.script([
        envelope(detail_fixture()["issue"].clone()),
        envelope(comment_page(0)),
    ]);
    start_detail(&mut rig);
    let (context, _) = rig.run_with_selection();
    let context = context.unwrap();
    assert_eq!(context.state["selected_issue"], listed["ref"]);
    assert_eq!(context.last.as_deref(), Some("selected_issue"));
    let draw = detail_draw(&mut rig, None);
    let result = rig.pull("detail", draw.result_id);
    let contents: Value = serde_json::from_str(result.result.as_str()).unwrap();
    assert_eq!(contents["records"][0]["issue"], listed);
    let execution = linear_execution(&mut rig, "detail");
    assert_eq!(execution["plugin"]["release"], "1.1.0");
    assert_eq!(
        execution["params"],
        json!({"workspace":"Acme","team":"eng"})
    );
    assert_eq!(
        execution["reads"],
        json!([{"key":"selected_issue","kind":null,"schema":null,"value":null}])
    );

    let (_config, trust) = shipped_plugins(&["linear", "github"]);
    let installed = trust.current();
    let linear = installed
        .plugins
        .iter()
        .find(|p| p.install.name == "linear")
        .unwrap();
    let linear = linear.approved.as_ref().unwrap();
    assert_eq!(
        linear
            .manifest
            .panels
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["issue-detail", "issue-list"]
    );
    assert_eq!(
        linear
            .loaders
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["issue-detail.js", "issue-list.js"]
    );

    let space = rig.panel.space.0.clone();
    let index = KindIndex::new();
    let lock = LockInput::Missing;
    let hash = result.kind_hash.as_deref().unwrap();
    let definition = pull_kind(&mut rig, hash);
    for reference in [DETAIL_PANEL, "github@2/issue-detail"] {
        let resolved = resolve(
            &PluginRef::parse(reference).unwrap(),
            &space,
            &installed.plugins,
            &lock,
        )
        .unwrap();
        if reference == DETAIL_PANEL {
            assert_eq!(resolved.panel_type.title, "Linear issue detail");
            assert_eq!(resolved.panel_type.refresh, RefreshPolicy::Manual);
            assert!(resolved.panel_type.reads.is_none());
        }
        let kinds =
            resolve_panel_kinds(&resolved, &space, &installed.plugins, &lock, &index).unwrap();
        assert_eq!(
            kinds.reads,
            [combined::core::ManifestRead::Default {
                key: "selected_issue".to_owned()
            }]
        );
        let kind = kinds.filled.unwrap();
        assert_eq!(kind.id().to_string(), "combine/issue-detail");
        assert_eq!(kind.major(), 1);
        assert_eq!(kind.kind_hash(), hash);
        assert_eq!(kind.contract_hash(), execution["kind"]["contract"]);
        assert_eq!(kind.view(), definition.get("view"));
        assert_eq!(kind.selection().unwrap().reads(), Some("selected_issue"));
        assert_eq!(
            kind.definition()["selection"],
            execution["kind"]["selection"]
        );
        let descriptor = kind_descriptor(&resolved.install.name, &kind);
        assert_eq!(descriptor.hash(), result.descriptor_hash);
        let RunDescriptor::Registry(descriptor) = descriptor else {
            panic!("{reference} must use the registry detail type");
        };
        assert_eq!(descriptor.record_type.name(), result.descriptor.record_type);
        assert!(descriptor.paging.is_none());
        assert!(descriptor.columns.is_empty() && descriptor.x_axis.is_none());
    }
    assert_eq!(
        serde_json::to_value(&result.descriptor).unwrap(),
        json!({"record_type":"combine/issue_detail@1","columns":null,"x_axis":null})
    );
    rig.assert_tool_calls(&detail_calls());
}
