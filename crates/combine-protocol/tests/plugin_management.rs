//! Managing a host's plugins: `plugin_management`, its result, the daemon's private request and
//! reply with the plugin helper, and the `source_approval` a failed plugin panel carries.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon, golden_json};
use serde_json::{json, Value};

const TARGET: &str = r#"{"name":"github","scope":{"type":"host"}}"#;
const PROJECT_TARGET: &str = r#"{"name":"linear","scope":{"type":"project","path":"/work"}}"#;

fn client(op: &str) -> String {
    format!(r#"{{"type":"plugin_management","request":9,"host_id":"host","op":{op}}}"#)
}

fn daemon(result: &str) -> String {
    format!(r#"{{"type":"plugin_management_result","request":9,"result":{result}}}"#)
}

fn previews() -> Vec<String> {
    vec![
        format!(r#"{{"type":"starter","target":{TARGET}}}"#),
        r#"{"type":"folder","folder":"/path/to/plugin"}"#.to_owned(),
        format!(r#"{{"type":"sources","target":{PROJECT_TARGET}}}"#),
        format!(r#"{{"type":"uninstall","target":{TARGET}}}"#),
    ]
}

fn approve_panels() -> String {
    r#"{"type":"approve_panels","panels":[{"space":"/work","panel":"runs","manifest_hash":"dd","approved_hash":"ee"}]}"#
        .to_owned()
}

/// The panels an update leaves waiting.
fn updated_panels() -> String {
    r#"{"panels":[{"space":"/work","panel":"runs","title":"Runs","manifest_hash":"dd","approved_hash":"ee"}],"more":2,"commands":["gh"],"tools":["linear/save_issue"],"kinds":["github/run"],"pages":true}"#.to_owned()
}

fn not_approved(reason: &str) -> String {
    format!(
        r#"{{"type":"panels_approved","not_approved":[{{"space":"/work","panel":"runs","reason":"{reason}"}}]}}"#
    )
}

fn ops() -> Vec<String> {
    let mut ops = vec![
        r#"{"type":"list"}"#.to_owned(),
        r#"{"type":"confirm","offer":18446744073709551615}"#.to_owned(),
        approve_panels(),
        r#"{"type":"approve_panels","panels":[]}"#.to_owned(),
    ];
    ops.extend(
        previews()
            .iter()
            .map(|of| format!(r#"{{"type":"preview","of":{of}}}"#)),
    );
    ops
}

fn cli_source() -> String {
    r#"{"kind":"cli","label":"gh","state":"approve","command":"/usr/bin/gh pr list","url":null,"cwd":null,"details":["output: json"],"env_names":["GH_HOST"],"bearer_env":null,"tools":[],"dropped_tools":[],"used_by":["acme 1.2.0"],"added":false}"#.to_owned()
}

fn mcp_source() -> String {
    r#"{"kind":"mcp","label":"linear","state":"add_tools","command":null,"url":"https://mcp.example.com/mcp","cwd":"/work","details":[],"env_names":[],"bearer_env":"LINEAR_API_KEY","tools":[{"name":"get_issue","approved":false,"added":true}],"dropped_tools":["old_tool"],"used_by":[],"added":true}"#.to_owned()
}

fn install_review(action: &str, notes: &str) -> String {
    format!(
        r#"{{"type":"install","target":{TARGET},"release":"2.3.0","action":{action},"old_copy_unusable":false,"panels":[{{"title":"Pull requests","added":true}}],"removed_panels":["Checks"],"removed_sources":[{{"kind":"cli","label":"jq","tools":[]}},{{"kind":"mcp","label":"linear","tools":["save_issue"]}}],"sources":[{cli},{mcp}],"unchecked":["acme"],"files":[{{"path":"plugin.json","hash":"aa","change":"changed"}}],"skipped":[".git"],"plugin_hash":"bb","notes":{notes}}}"#,
        cli = cli_source(),
        mcp = mcp_source(),
    )
}

fn sources_review() -> String {
    format!(
        r#"{{"type":"sources","target":{PROJECT_TARGET},"release":"1.0.1","sources":[{}]}}"#,
        mcp_source()
    )
}

fn uninstall_review(kept: &str, falls_back: &str) -> String {
    format!(
        r#"{{"type":"uninstall","target":{TARGET},"release":"2.2.1","kept_sources":{kept},"falls_back":{falls_back},"dependents":["acme"],"refreshes":["listens"],"unchecked":[]}}"#
    )
}

fn review(offer: &str, review: &str) -> String {
    review_with(offer, review, "null")
}

fn review_with(offer: &str, review: &str, updated: &str) -> String {
    format!(r#"{{"type":"review","offer":{offer},"review":{review},"updated_panels":{updated}}}"#)
}

fn installed(project: &str, copy: &str) -> String {
    format!(
        r#"{{"target":{PROJECT_TARGET},"release":"1.0.1","plugin_hash":"cc","project":"{project}","copy":{copy},"update":"1.1.0","needs_approval":[],"needs_approval_count":0,"not_set_up":2,"missing_programs":[{{"name":"acli","sign_in":"acli jira auth login","found":"/usr/local/bin/acli"}},{{"name":"/opt/bin/gh","sign_in":null,"found":null}}],"updated_panels":null}}"#
    )
}

fn outcomes() -> Vec<String> {
    let rows = [
        installed("present", r#"{"type":"good"}"#),
        installed("missing", r#"{"type":"differs"}"#),
        installed("unknown", r#"{"type":"unusable","fix":"repair"}"#),
        installed("not_project", r#"{"type":"unusable","fix":"update"}"#),
        installed("not_project", r#"{"type":"unusable","fix":"reinstall"}"#),
    ]
    .join(",");
    let mut outcomes = vec![format!(
        r#"{{"type":"listed","installed":[{rows}],"starters":[],"starters_missing":true,"settings_unusable":true}}"#
    )];
    let notes = r#"[{"type":"draws_panels"},{"type":"new_major","from":1,"to":2},{"type":"pins_may_break","from":"1.0.1"},{"type":"kinds_changed","kinds":["issue"]}]"#;
    for action in [
        r#"{"type":"install"}"#,
        r#"{"type":"update","from":"2.2.1"}"#,
        r#"{"type":"replace","from":"2.4.0"}"#,
        r#"{"type":"repair"}"#,
        r#"{"type":"up_to_date"}"#,
    ] {
        outcomes.push(review("1", &install_review(action, notes)));
    }
    outcomes.push(review_with(
        "1",
        &install_review(r#"{"type":"update","from":"2.2.1"}"#, "[]"),
        &updated_panels(),
    ));
    outcomes.push(listed_result().replace(
        r#""updated_panels":null"#,
        &format!(r#""updated_panels":{}"#, updated_panels()),
    ));
    outcomes.push(r#"{"type":"panels_approved","not_approved":[]}"#.to_owned());
    outcomes.extend(["changed", "approval_changed", "gone", "not_ready"].map(not_approved));
    outcomes.push(review("null", &sources_review()));
    for kept in [
        r#"{"type":"known","labels":["gh","linear"]}"#,
        r#"{"type":"copy_unusable"}"#,
        r#"{"type":"settings_unusable"}"#,
    ] {
        outcomes.push(review("2", &uninstall_review(kept, "null")));
    }
    outcomes.push(review(
        "2",
        &uninstall_review(r#"{"type":"copy_unusable"}"#, r#""2.2.0""#),
    ));
    let states = [
        "approved",
        "approve",
        "approve_changed",
        "add_tools",
        "add",
        "replace",
        "missing",
    ];
    for state in states {
        let source = cli_source().replace(r#""state":"approve""#, &format!(r#""state":"{state}""#));
        outcomes.push(review(
            "3",
            &format!(
                r#"{{"type":"sources","target":{TARGET},"release":"2.2.1","sources":[{source}]}}"#
            ),
        ));
    }
    outcomes.extend(
        [
            r#"{"type":"done","release":"2.2.1","guidance":"Sign in with gh auth login.","needs_approval":true}"#,
            r#"{"type":"done","release":null,"guidance":null,"needs_approval":false}"#,
            r#"{"type":"partial","message":"the sources weren't written","plugin_changed":true,"sources_changed":false}"#,
            r#"{"type":"unknown"}"#,
            r#"{"type":"refused","code":"refused","message":"gh isn't installed."}"#,
        ]
        .map(str::to_owned),
    );
    for code in [
        "changed",
        "expired",
        "busy",
        "too_large",
        "unavailable",
        "update_combine",
        "refused",
    ] {
        outcomes.push(format!(
            r#"{{"type":"refused","code":"{code}","message":null}}"#
        ));
    }
    outcomes
}

fn actions() -> Vec<String> {
    let mut actions = vec![r#"{"type":"list"}"#.to_owned()];
    for of in previews() {
        actions.push(format!(r#"{{"type":"preview","of":{of}}}"#));
        actions.push(format!(r#"{{"type":"commit","of":{of},"digest":"cc"}}"#));
    }
    actions
}

fn helper_request(action: &str) -> String {
    format!(r#"{{"version":{PROTOCOL_VERSION},"action":{action}}}"#)
}

fn helper_reply(outcome: &str, digest: &str) -> String {
    format!(r#"{{"version":{PROTOCOL_VERSION},"outcome":{outcome},"digest":{digest},"copy":null}}"#)
}

fn assert_client_refused(json: &str) {
    assert!(
        matches!(decode_client(json), Err(DecodeError::BadJson { .. })),
        "{json}"
    );
}

fn assert_daemon_refused(json: &str) {
    assert!(
        matches!(decode_daemon(json), Err(DecodeError::BadJson { .. })),
        "{json}"
    );
}

#[test]
fn the_two_messages_match_their_goldens() {
    let request = golden_json("plugin_management");
    let result = golden_json("plugin_management_result");
    let sent = decode_client(&request).unwrap();
    let answered = decode_daemon(&result).unwrap();
    assert_eq!(sent.type_name(), "plugin_management");
    assert_eq!(answered.type_name(), "plugin_management_result");
    assert_eq!(sent.encode().unwrap(), control_frame(&request));
    assert_eq!(answered.encode().unwrap(), control_frame(&result));
    assert_eq!(answered.stream_attachment(), None);
}

#[test]
fn the_two_messages_keep_their_direction() {
    let unknown = |name: &str| {
        Some(DecodeError::UnknownMessageType {
            type_name: name.to_owned(),
        })
    };
    assert_eq!(
        DaemonMessage::decode(&control_frame(&golden_json("plugin_management"))).err(),
        unknown("plugin_management")
    );
    assert_eq!(
        ClientMessage::decode(&control_frame(&golden_json("plugin_management_result"))).err(),
        unknown("plugin_management_result")
    );
}

#[test]
fn every_request_round_trips() {
    for op in ops() {
        let wire = control_frame(&client(&op));
        let (message, consumed) = ClientMessage::decode(&wire).unwrap();
        assert_eq!(consumed, wire.len());
        assert!(matches!(message, ClientMessage::PluginManagement(_)));
        assert_eq!(message.encode().unwrap(), wire, "{op}");
    }
}

#[test]
fn every_result_round_trips() {
    for result in outcomes() {
        let wire = control_frame(&daemon(&result));
        let (message, consumed) = DaemonMessage::decode(&wire).expect(&result);
        assert_eq!(consumed, wire.len());
        assert!(matches!(message, DaemonMessage::PluginManagementResult(_)));
        assert_eq!(message.encode().unwrap(), wire, "{result}");
    }
}

#[test]
fn every_helper_request_and_reply_round_trips() {
    for action in actions() {
        let json = helper_request(&action);
        let request: PluginHelperRequest = serde_json::from_str(&json).expect(&json);
        assert_eq!(serde_json::to_string(&request).unwrap(), json);
    }
    for outcome in outcomes() {
        for json in [
            helper_reply(&outcome, r#""cc""#),
            helper_reply(&outcome, "null"),
            helper_reply(&outcome, "null").replace(r#""copy":null"#, r#""copy":"/share/github""#),
        ] {
            let reply: PluginHelperReply = serde_json::from_str(&json).expect(&json);
            assert_eq!(serde_json::to_string(&reply).unwrap(), json);
        }
    }
}

#[test]
fn malformed_requests_are_refused() {
    for op in [
        r#"[]"#,
        r#"{"type":"unknown"}"#,
        r#"{"type":"list","type":"list"}"#,
        r#"{"type":"list","offer":1}"#,
        r#"{"type":"preview"}"#,
        r#"{"type":"preview","of":{"type":"starter"}}"#,
        r#"{"type":"preview","of":{"type":"folder","folder":null}}"#,
        r#"{"type":"preview","of":{"type":"folder","folder":"/p","target":null}}"#,
        r#"{"type":"preview","of":{"type":"starter","target":["github",{"type":"host"}]}}"#,
        r#"{"type":"preview","of":{"type":"starter","target":{"name":"github","scope":{"type":"host","path":"/work"}}}}"#,
        r#"{"type":"preview","of":{"type":"starter","target":{"name":"github","scope":{"type":"project"}}}}"#,
        r#"{"type":"preview","of":{"type":"starter","target":{"name":"github","scope":"host"}}}"#,
        r#"{"type":"preview","of":{"type":"starter","target":{"name":"github","scope":{"type":"host"},"release":"1.0.0"}}}"#,
        r#"{"type":"confirm"}"#,
        r#"{"type":"confirm","offer":"1"}"#,
        r#"{"type":"confirm","offer":-1}"#,
        r#"{"type":"confirm","offer":18446744073709551616}"#,
        r#"{"type":"confirm","offer":1,"of":{"type":"folder","folder":"/p"}}"#,
        r#"{"type":"approve_panels"}"#,
        r#"{"type":"approve_panels","panels":[["/work","runs","dd"]]}"#,
        r#"{"type":"approve_panels","panels":[{"space":"/work","panel":"runs"}]}"#,
        r#"{"type":"approve_panels","panels":[{"space":"/work","panel":"runs","manifest_hash":"dd","approved_hash":"ee","origin":"user"}]}"#,
    ] {
        assert_client_refused(&client(op));
    }
    for fields in [
        r#""request":9"#,
        r#""request":9,"host_id":null"#,
        r#""request":9,"host_id":"host","host_id":"other""#,
        r#""request":9,"host_id":"host","instance":"core""#,
    ] {
        assert_client_refused(&format!(
            r#"{{"type":"plugin_management",{fields},"op":{{"type":"list"}}}}"#
        ));
    }
}

#[test]
fn malformed_results_are_refused() {
    let review_of = |inner: &str| review("1", inner);
    let source = |from: &str, to: &str| {
        let source = cli_source().replace(from, to);
        review_of(&format!(
            r#"{{"type":"sources","target":{TARGET},"release":"1","sources":[{source}]}}"#
        ))
    };
    let listed = |row: &str| {
        format!(
            r#"{{"type":"listed","installed":[{row}],"starters":[],"starters_missing":false,"settings_unusable":false}}"#
        )
    };
    let row = installed("present", r#"{"type":"good"}"#);
    for result in [
        r#"["unknown"]"#.to_owned(),
        r#"{"type":"other"}"#.to_owned(),
        r#"{"type":"unknown","message":"lost"}"#.to_owned(),
        r#"{"type":"done","release":null,"needs_approval":false}"#.to_owned(),
        r#"{"type":"partial","message":null,"plugin_changed":true,"sources_changed":false}"#.to_owned(),
        r#"{"type":"refused","code":"internal","message":null}"#.to_owned(),
        r#"{"type":"refused","code":"busy"}"#.to_owned(),
        r#"{"type":"refused","code":"busy","message":"try later"}"#.to_owned(),
        r#"{"type":"review","review":{"type":"sources"}}"#.to_owned(),
        review("1", &sources_review()).replace(r#","updated_panels":null"#, ""),
        review_with("1", &sources_review(), "[]"),
        review_with("1", &sources_review(), &updated_panels().replace(r#""more":2,"#, "")),
        review_with("1", &sources_review(), &updated_panels().replace(r#""title":"Runs","#, "")),
        review_with("1", &sources_review(), &updated_panels().replace(r#","pages":true"#, "")),
        r#"{"type":"panels_approved"}"#.to_owned(),
        not_approved("busy"),
        listed(&row.replace(r#","updated_panels":null"#, "")),
        review_of(&uninstall_review(r#"{"type":"known"}"#, "null")),
        review_of(&uninstall_review(r#"["gh"]"#, "null")),
        review_of(&install_review(r#"{"type":"update"}"#, "[]")),
        review_of(&install_review(r#"{"type":"install"}"#, r#"[{"type":"new_major","from":1}]"#)),
        review_of(&install_review(r#"{"type":"install"}"#, r#"[{"type":"new_major","from":1,"to":4294967296}]"#)),
        source(r#""used_by""#, r#""env":{"GH_TOKEN":"x"},"used_by""#),
        source(r#""used_by""#, r#""definition_hash":"aa","used_by""#),
        source(r#""cwd":null,"#, ""),
        source(r#""kind":"cli""#, r#""kind":"http""#),
        source(r#""state":"approve""#, r#""state":"pending""#),
        source(r#","added":false"#, ""),
        review_of(&install_review(r#"{"type":"install"}"#, "[]").replace(r#","added":true}],"dropped"#, r#"}],"dropped"#)),
        review_of(&install_review(r#"{"type":"install"}"#, "[]").replace(r#""removed_sources""#, r#""gone_sources""#)),
        review_of(&install_review(r#"{"type":"install"}"#, "[]").replace(r#","tools":[]}"#, "}")),
        review_of(&uninstall_review(r#"{"type":"copy_unusable"}"#, "null").replace(r#""refreshes":["listens"],"#, "")),
        listed(&row.replace(r#""update""#, r#""extra":null,"update""#)),
        listed(&row.replace(r#""update":"1.1.0","#, "")),
        listed(&row.replace(r#""not_set_up":2,"#, "")),
        listed(&row.replace(r#","sign_in":null"#, "")),
        listed(&row.replace(r#","found":null"#, "")),
        listed(&row.replace(r#""project":"present""#, r#""project":"gone""#)),
        listed(&row.replace(r#"{"type":"good"}"#, r#"{"type":"good","fix":"repair"}"#)),
        listed(&row.replace(r#"{"type":"good"}"#, r#"{"type":"unusable","fix":"folder"}"#)),
        listed(r#"[{"name":"a","scope":{"type":"host"}},"1","present",{"type":"good"},null,[],0]"#),
        r#"{"type":"listed","installed":[],"starters":[["jira","1"]],"starters_missing":false,"settings_unusable":false}"#.to_owned(),
        r#"{"type":"listed","installed":[],"starters":[{"name":"jira","release":"1","hash":"a"}],"starters_missing":false,"settings_unusable":false}"#.to_owned(),
    ] {
        assert_daemon_refused(&daemon(&result));
    }
    for fields in [r#""request":null"#, r#""request":9,"host_id":"host""#] {
        assert_daemon_refused(&format!(
            r#"{{"type":"plugin_management_result",{fields},"result":{{"type":"unknown"}}}}"#
        ));
    }
}

#[test]
fn malformed_helper_requests_and_replies_are_refused() {
    for json in [
        helper_request(r#"{"type":"commit","of":{"type":"folder","folder":"/p"}}"#),
        helper_request(r#"{"type":"confirm","offer":1}"#),
        r#"{"action":{"type":"list"}}"#.to_owned(),
        r#"{"version":1,"action":{"type":"list"},"config":"/c"}"#.to_owned(),
        r#"[1,{"type":"list"}]"#.to_owned(),
    ] {
        assert!(
            serde_json::from_str::<PluginHelperRequest>(&json).is_err(),
            "{json}"
        );
    }
    let unknown = r#"{"type":"unknown"}"#;
    for json in [
        helper_reply(r#"{"type":"refused","code":"busy","message":"x"}"#, "null"),
        helper_reply(unknown, r#"null,"extra":null"#),
        format!(r#"{{"version":{PROTOCOL_VERSION},"outcome":{unknown}}}"#),
        helper_reply(unknown, "null").replace(r#","copy":null"#, ""),
        format!(r#"[{PROTOCOL_VERSION},{unknown},null,null]"#),
    ] {
        assert!(
            serde_json::from_str::<PluginHelperReply>(&json).is_err(),
            "{json}"
        );
    }
}

/// `json` with the value at the JSON pointer `pointer` replaced.
fn with(json: &str, pointer: &str, value: Value) -> String {
    let mut root: Value = serde_json::from_str(json).unwrap();
    *root.pointer_mut(pointer).expect(pointer) = value;
    root.to_string()
}

fn long(bytes: usize) -> Value {
    Value::String("x".repeat(bytes))
}

/// The array at `pointer` holding `count` copies of its first item, or of `item`.
fn repeated(json: &str, pointer: &str, item: Option<Value>, count: usize) -> String {
    let root: Value = serde_json::from_str(json).unwrap();
    let item = item.unwrap_or_else(|| root.pointer(pointer).unwrap()[0].clone());
    with(json, pointer, Value::Array(vec![item; count]))
}

const NAME: usize = 256;
const PATH: usize = 4_096;
const MESSAGE: usize = 16_384;
const SHOWN: usize = 524_288;

#[test]
fn request_strings_have_limits() {
    let target = client(&format!(
        r#"{{"type":"preview","of":{{"type":"starter","target":{PROJECT_TARGET}}}}}"#
    ));
    let folder = client(r#"{"type":"preview","of":{"type":"folder","folder":"/p"}}"#);
    let approve = client(&approve_panels());
    for (json, pointer, max) in [
        (&approve, "/op/panels/0/space", PATH),
        (&approve, "/op/panels/0/panel", NAME),
        (&approve, "/op/panels/0/manifest_hash", NAME),
        (&approve, "/op/panels/0/approved_hash", NAME),
        (&target, "/host_id", NAME),
        (&target, "/op/of/target/name", NAME),
        (&target, "/op/of/target/scope/path", PATH),
        (&folder, "/op/of/folder", PATH),
    ] {
        assert!(
            decode_client(&with(json, pointer, long(max))).is_ok(),
            "{pointer}"
        );
        assert_client_refused(&with(json, pointer, long(max + 1)));
    }
    let panels = |count| repeated(&approve, "/op/panels", None, count);
    assert!(decode_client(&panels(UPDATED_PANELS_MAX)).is_ok());
    assert_client_refused(&panels(UPDATED_PANELS_MAX + 1));
}

/// Holds `field` of `result` to `max` bytes. A value of that size fills the frame's JSON but
/// stays well under its cap.
fn string_limit(result: &str, field: &str, max: usize) {
    let json = daemon(result);
    let pointer = format!("/result{field}");
    assert!(
        decode_daemon(&with(&json, &pointer, long(max))).is_ok(),
        "{field}"
    );
    assert_daemon_refused(&with(&json, &pointer, long(max + 1)));
}

fn count_limit(result: &str, field: &str, item: Option<Value>, max: usize) {
    let json = daemon(result);
    let pointer = format!("/result{field}");
    let full = repeated(&json, &pointer, item.clone(), max);
    assert!(decode_daemon(&full).is_ok(), "{field}");
    assert_daemon_refused(&repeated(&json, &pointer, item, max + 1));
}

fn listed_result() -> String {
    format!(
        r#"{{"type":"listed","installed":[{}],"starters":[{{"name":"jira","release":"2.1.1"}}],"starters_missing":false,"settings_unusable":false}}"#,
        installed("present", r#"{"type":"good"}"#)
    )
}

fn full_install_review() -> String {
    let notes =
        r#"[{"type":"pins_may_break","from":"1.0.1"},{"type":"kinds_changed","kinds":["issue"]}]"#;
    review(
        "1",
        &install_review(r#"{"type":"update","from":"2.2.1"}"#, notes),
    )
}

#[test]
fn result_strings_have_limits() {
    let listed = listed_result();
    for field in [
        "/installed/0/target/name",
        "/installed/0/release",
        "/installed/0/plugin_hash",
        "/installed/0/update",
        "/installed/0/missing_programs/0/sign_in",
        "/starters/0/name",
        "/starters/0/release",
    ] {
        string_limit(&listed, field, NAME);
    }
    string_limit(&listed, "/installed/0/missing_programs/0/name", PATH);
    string_limit(&listed, "/installed/0/missing_programs/0/found", PATH);
    let install = full_install_review();
    for field in [
        "/review/release",
        "/review/action/from",
        "/review/panels/0/title",
        "/review/removed_panels/0",
        "/review/unchecked/0",
        "/review/files/0/hash",
        "/review/plugin_hash",
        "/review/notes/0/from",
        "/review/notes/1/kinds/0",
        "/review/sources/0/label",
        "/review/sources/0/env_names/0",
        "/review/sources/0/used_by/0",
        "/review/sources/1/bearer_env",
        "/review/sources/1/tools/0/name",
        "/review/sources/1/dropped_tools/0",
        "/review/removed_sources/0/label",
        "/review/removed_sources/1/tools/0",
    ] {
        string_limit(&install, field, NAME);
    }
    for field in ["/review/files/0/path", "/review/skipped/0"] {
        string_limit(&install, field, PATH);
    }
    for field in [
        "/review/sources/0/command",
        "/review/sources/0/details/0",
        "/review/sources/1/url",
        "/review/sources/1/cwd",
    ] {
        string_limit(&install, field, SHOWN);
    }
    let uninstall = review(
        "1",
        &uninstall_review(r#"{"type":"known","labels":["gh"]}"#, r#""2.2.0""#),
    );
    for field in [
        "/review/release",
        "/review/kept_sources/labels/0",
        "/review/falls_back",
        "/review/dependents/0",
        "/review/refreshes/0",
    ] {
        string_limit(&uninstall, field, NAME);
    }
    string_limit(&review("null", &sources_review()), "/review/release", NAME);
    let done = r#"{"type":"done","release":"1","guidance":"g","needs_approval":false}"#;
    string_limit(done, "/release", NAME);
    string_limit(done, "/guidance", MESSAGE);
    let partial =
        r#"{"type":"partial","message":"m","plugin_changed":true,"sources_changed":false}"#;
    string_limit(partial, "/message", MESSAGE);
    let refused = r#"{"type":"refused","code":"refused","message":"m"}"#;
    string_limit(refused, "/message", MESSAGE);
}

#[test]
fn updated_panels_have_limits() {
    let review = review_with("1", &sources_review(), &updated_panels());
    for (field, max) in [
        ("/panels/0/space", PATH),
        ("/panels/0/panel", NAME),
        ("/panels/0/title", NAME),
        ("/panels/0/manifest_hash", NAME),
        ("/panels/0/approved_hash", NAME),
        ("/commands/0", NAME),
        ("/tools/0", NAME),
        ("/kinds/0", NAME),
    ] {
        string_limit(&review, &format!("/updated_panels{field}"), max);
    }
    for (field, max) in [
        ("/panels", UPDATED_PANELS_MAX),
        ("/commands", 64),
        ("/tools", 64),
        ("/kinds", 32),
    ] {
        count_limit(&review, &format!("/updated_panels{field}"), None, max);
    }
    let left = not_approved("gone");
    string_limit(&left, "/not_approved/0/space", PATH);
    string_limit(&left, "/not_approved/0/panel", NAME);
    count_limit(&left, "/not_approved", None, UPDATED_PANELS_MAX);
}

#[test]
fn result_lists_and_counts_have_limits() {
    let listed = listed_result();
    count_limit(&listed, "/installed", None, 64);
    count_limit(&listed, "/starters", None, 64);
    count_limit(&listed, "/installed/0/missing_programs", None, 64);
    count_limit(
        &listed,
        "/installed/0/needs_approval",
        Some(json!("gh")),
        NEEDS_APPROVAL_NAMES_MAX,
    );
    for count in ["needs_approval_count", "not_set_up"] {
        let count = |n: u64| daemon(&with(&listed, &format!("/installed/0/{count}"), json!(n)));
        assert!(decode_daemon(&count(64)).is_ok());
        assert_daemon_refused(&count(65));
    }

    let install = full_install_review();
    for (field, max) in [
        ("/review/panels", 16),
        ("/review/removed_panels", 16),
        ("/review/removed_sources", 64),
        ("/review/removed_sources/1/tools", 64),
        ("/review/sources", 64),
        ("/review/unchecked", 64),
        ("/review/files", 128),
        ("/review/skipped", 1_024),
        ("/review/notes", 8),
        ("/review/notes/1/kinds", 32),
        ("/review/sources/0/details", 16),
        ("/review/sources/0/env_names", 256),
        ("/review/sources/0/used_by", 64),
        ("/review/sources/1/tools", 64),
        ("/review/sources/1/dropped_tools", 64),
    ] {
        count_limit(&install, field, None, max);
    }
    count_limit(
        &review("null", &sources_review()),
        "/review/sources",
        None,
        64,
    );
    let uninstall = review(
        "1",
        &uninstall_review(r#"{"type":"known","labels":["gh"]}"#, "null"),
    );
    count_limit(&uninstall, "/review/kept_sources/labels", None, 64);
    count_limit(&uninstall, "/review/dependents", None, 64);
    count_limit(&uninstall, "/review/refreshes", None, 64);
    count_limit(&uninstall, "/review/unchecked", Some(json!("acme")), 64);
}

#[test]
fn the_helper_digest_has_a_limit() {
    let commit =
        helper_request(r#"{"type":"commit","of":{"type":"folder","folder":"/p"},"digest":"cc"}"#);
    let reply = helper_reply(r#"{"type":"unknown"}"#, r#""cc""#);
    let request =
        |n| serde_json::from_str::<PluginHelperRequest>(&with(&commit, "/action/digest", long(n)));
    let answer = |n| serde_json::from_str::<PluginHelperReply>(&with(&reply, "/digest", long(n)));
    assert!(request(NAME).is_ok() && answer(NAME).is_ok());
    assert!(request(NAME + 1).is_err() && answer(NAME + 1).is_err());
}

const FAILED: &str = r#"{"reference":"github@2/pull-requests","kind":null,"refresh":null,"manifest_hash":null,"announcement":null,"failed_generation":3}"#;

#[test]
fn a_plugin_panel_omits_source_approval_when_there_is_none() {
    let panel: PluginPanel = serde_json::from_str(FAILED).unwrap();
    assert_eq!(panel.source_approval, None);
    assert_eq!(serde_json::to_string(&panel).unwrap(), FAILED);

    let linked = FAILED.replace('}', &format!(r#","source_approval":{PROJECT_TARGET}}}"#));
    let panel: PluginPanel = serde_json::from_str(&linked).unwrap();
    assert_eq!(
        panel.source_approval,
        Some(Box::new(PluginTarget {
            name: "linear".into(),
            scope: PluginHome::Project {
                path: "/work".into()
            },
        }))
    );
    assert_eq!(serde_json::to_string(&panel).unwrap(), linked);

    for bad in [
        "null",
        r#"["linear",{"type":"host"}]"#,
        r#"{"name":"linear"}"#,
        r#"{"name":"linear","scope":{"type":"host"},"label":"gh"}"#,
    ] {
        let json = FAILED.replace('}', &format!(r#","source_approval":{bad}}}"#));
        assert!(serde_json::from_str::<PluginPanel>(&json).is_err(), "{bad}");
    }
}
