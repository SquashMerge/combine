#![cfg(feature = "test-support")]
//! The rules of the app URLs (#520) without a daemon: the setting, its approval, and what is
//! under way of an app's streams.

use combine_protocol::{
    AppUrl, ForwardEndReason, RequestId, STREAMS_MAX, STREAM_CHUNK, STREAM_WINDOW,
};
use combined::core::{
    app_url_allowed, app_url_approval, app_url_list, app_url_standing, app_urls_typed,
    edit_app_urls, edit_setting, Forwards, SaveRefusal, StreamOut, StreamRefusal, FORWARDS_MAX,
};
use combined::model::{
    encode_space_settings, parse_space_settings, parse_trust_file, ContentHash, Millis, SpaceId,
    SpaceSettings, TrustFile, ValueApproval,
};
use combined::ports::{StoreRevision, StoredFile};
use serde_json::{json, Value};

const T0: Millis = Millis(10_000);
const FORWARD: RequestId = RequestId(7);

fn space() -> SpaceId {
    SpaceId("/work/shop".to_owned())
}

fn app(name: &str, url: &str, ports: &[u16]) -> AppUrl {
    AppUrl::parse(name, url, ports).unwrap()
}

fn shop() -> AppUrl {
    app("Shop", "http://localhost:3000", &[])
}

fn settings(urls: &[AppUrl]) -> SpaceSettings {
    SpaceSettings {
        app_urls: urls.to_vec(),
        ..SpaceSettings::default()
    }
}

fn stored(text: &str) -> StoredFile {
    StoredFile {
        bytes: text.as_bytes().to_vec(),
        revision: StoreRevision(1),
        hash: ContentHash([1; 32]),
        read_only: false,
    }
}

fn parsed(value: Value) -> Result<SpaceSettings, String> {
    parse_space_settings(value.to_string().as_bytes())
}

#[test]
fn the_settings_file_holds_the_urls_beside_the_values() {
    let read = parsed(json!({
        "version": 1,
        "settings": {"focus.team": "web"},
        "app_urls": [
            {"name": "Shop", "url": "http://localhost:3000"},
            {"name": "Admin", "url": "http://127.0.0.1:4000/admin", "ports": [4001]},
        ],
    }))
    .unwrap();
    assert_eq!(read.values["focus.team"], json!("web"));
    let names: Vec<_> = read.app_urls.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Shop", "Admin"]);
    assert_eq!(read.app_urls[1].all_ports(), [4000, 4001]);
    let again = parse_space_settings(encode_space_settings(&read).as_bytes()).unwrap();
    assert_eq!(again, read);
    // Alone, and a file of before.
    assert_eq!(
        parsed(json!({"version": 1, "app_urls": []})).unwrap(),
        SpaceSettings::default()
    );
    let before = encode_space_settings(&SpaceSettings::default());
    assert!(!before.contains("app_urls"), "{before}");
}

#[test]
fn a_url_that_leads_elsewhere_makes_the_file_unusable_and_says_why() {
    let one = |entry: Value| parsed(json!({"version": 1, "app_urls": [entry]}));
    for entry in [
        json!({"name": "Shop", "url": "http://example.com"}),
        json!({"name": "Shop", "url": "http://192.168.1.4:3000"}),
        json!({"name": "Shop", "url": "http://0.0.0.0:3000"}),
        json!({"name": "Shop", "url": "file:///etc/passwd"}),
        json!({"name": "Shop", "url": "http://user:pw@localhost:3000"}),
        json!({"name": "", "url": "http://localhost:3000"}),
        json!({"name": "Shop"}),
        json!({"name": "Shop", "url": "http://localhost:3000", "ports": [0]}),
        json!({"name": "Shop", "url": "http://localhost:3000", "ports": [70000]}),
        json!({"name": "Shop", "url": "http://localhost:3000", "ports": "all"}),
        json!({"name": "Shop", "url": "http://localhost:3000", "port": 4000}),
        json!("http://localhost:3000"),
    ] {
        let why = one(entry.clone()).unwrap_err();
        assert!(!why.is_empty(), "{entry}");
    }
    let many: Vec<Value> = (0..9)
        .map(|n| json!({"name": format!("App {n}"), "url": format!("http://localhost:{}", 3000 + n)}))
        .collect();
    assert!(parsed(json!({"version": 1, "app_urls": &many[..8]})).is_ok());
    assert!(parsed(json!({"version": 1, "app_urls": many})).is_err());
}

#[test]
fn a_stream_outlives_its_forward_while_another_names_its_port() {
    let mut forwards = Forwards::default();
    let other = RequestId(8);
    let admin = app("Admin", "http://localhost:3000/admin", &[4000]);
    assert!(forwards.start(FORWARD, space(), shop()));
    assert!(forwards.start(other, SpaceId("/work/tree".to_owned()), admin));
    assert_eq!(forwards.open(FORWARD, 1, 3000, T0), Ok(()));
    assert_eq!(forwards.open(other, 2, 4000, T0), Ok(()));
    assert_eq!(forwards.stop(FORWARD), [0; 0]);
    assert!(forwards.has(1) && forwards.has(2));
    assert_eq!(forwards.stop(other), [1, 2]);
    assert!(!forwards.has(1) && !forwards.has(2));
    // One that doesn't name the port takes nothing over.
    assert!(forwards.start(FORWARD, space(), shop()));
    assert!(forwards.start(other, space(), app("Docs", "http://localhost:5000", &[])));
    assert_eq!(forwards.open(FORWARD, 3, 3000, T0), Ok(()));
    assert_eq!(forwards.stop(FORWARD), [3]);
}

#[test]
fn a_save_replaces_the_list_the_user_saw_and_keeps_the_rest_of_the_file() {
    let old = json!({"version": 1, "settings": {"focus.team": "web"}, "app_urls": [{"name": "Shop", "url": "http://localhost:3000"}]});
    let read = Ok(Some(stored(&old.to_string())));
    let next = [app("Admin", "http://localhost:4000", &[]), shop()];
    let edit = edit_app_urls(&read, &[shop()], &next).unwrap();
    let written = parse_space_settings(&edit.bytes.unwrap()).unwrap();
    assert_eq!(written.app_urls, next);
    assert_eq!(written.values["focus.team"], json!("web"));

    assert_eq!(
        edit_app_urls(&read, &[], &next).unwrap_err(),
        SaveRefusal::Conflict
    );
    assert_eq!(
        edit_app_urls(&read, &[shop()], &[shop()]).unwrap().bytes,
        None
    );
    assert_eq!(edit_app_urls(&Ok(None), &[], &[]).unwrap().bytes, None);
    let broken = Ok(Some(stored("{")));
    assert!(matches!(
        edit_app_urls(&broken, &[], &next),
        Err(SaveRefusal::Unusable(_))
    ));

    // And a plugin's setting saved keeps the URLs.
    let edit = edit_setting(&read, "focus.team", &json!("api"), Some(&json!("web"))).unwrap();
    assert_eq!(edit.settings.app_urls, [shop()]);
}

#[test]
fn an_approval_is_of_the_address_and_ports_in_one_space_and_not_of_the_name() {
    let trust = TrustFile::empty().with_value(app_url_approval(&space(), &shop(), 5));
    let trust = parse_trust_file(trust.encode().as_bytes()).unwrap();
    assert!(app_url_allowed(&trust, &space(), &shop()));
    assert!(app_url_allowed(
        &trust,
        &space(),
        &app("Store", "http://localhost:3000/", &[])
    ));
    let elsewhere = SpaceId("/work/other".to_owned());
    assert!(!app_url_allowed(&trust, &elsewhere, &shop()));
    for other in [
        app("Shop", "http://localhost:3001", &[]),
        app("Shop", "http://localhost:3000", &[4000]),
        app("Shop", "http://127.0.0.1:3000", &[]),
        app("Shop", "https://localhost:3000", &[]),
        app("Shop", "http://localhost:3000/admin", &[]),
    ] {
        assert!(!app_url_allowed(&trust, &space(), &other), "{other:?}");
    }
    // A setting of a plugin can't stand for one.
    let plugin = TrustFile::empty().with_value(ValueApproval {
        key: "focus.app_url".to_owned(),
        ..app_url_approval(&space(), &shop(), 5)
    });
    assert!(!app_url_allowed(&plugin, &space(), &shop()));
}

#[test]
fn a_save_approves_what_the_user_typed_and_not_what_was_there() {
    let theirs = app("Theirs", "http://localhost:5000", &[]);
    let typed = app("Mine", "http://localhost:6000", &[]);
    let renamed = AppUrl {
        name: "Renamed".to_owned(),
        ..theirs.clone()
    };
    let more = app("Theirs", "http://localhost:5000", &[5001]);
    let of = |next: &[AppUrl]| app_urls_typed(&[shop(), theirs.clone()], next);
    assert_eq!(of(&[typed.clone(), shop(), theirs.clone()]), [typed]);
    assert_eq!(of(&[renamed, shop()]), []);
    assert_eq!(of(&[shop(), more.clone()]), [more]);
}

#[test]
fn the_list_says_what_waits_and_why_there_is_none() {
    let trust = TrustFile::empty().with_value(app_url_approval(&space(), &shop(), 5));
    let theirs = app("Theirs", "http://localhost:5000", &[]);
    let settings = settings(&[shop(), theirs.clone()]);
    let list = app_url_list(&space(), Ok(Some(&settings)), &trust);
    let allowed: Vec<_> = list.urls.iter().map(|entry| entry.allowed).collect();
    assert_eq!(allowed, [true, false]);
    assert_eq!(app_url_list(&space(), Ok(None), &trust).urls, []);
    let broken = app_url_list(&space(), Err("not JSON"), &trust);
    assert_eq!(
        (broken.urls.len(), broken.problem.as_deref()),
        (0, Some("not JSON"))
    );

    let standing = |app: &AppUrl, settings| app_url_standing(&space(), app, settings, &trust);
    assert_eq!(standing(&shop(), Ok(Some(&settings))), Ok(()));
    assert_eq!(
        standing(&theirs, Ok(Some(&settings))),
        Err(ForwardEndReason::NotApproved)
    );
    assert_eq!(standing(&shop(), Ok(None)), Err(ForwardEndReason::Removed));
    assert_eq!(
        standing(&shop(), Err("not JSON")),
        Err(ForwardEndReason::Removed)
    );
}

fn forwards() -> Forwards {
    let mut forwards = Forwards::default();
    let app = app("Shop", "http://localhost:3000", &[4000]);
    assert!(forwards.start(FORWARD, space(), app));
    forwards
}

fn data(out: &[StreamOut]) -> Vec<(u64, usize)> {
    out.iter()
        .filter_map(|item| match item {
            StreamOut::Data(stream, bytes) => Some((*stream, bytes.len())),
            _ => None,
        })
        .collect()
}

fn sum(out: &[StreamOut]) -> usize {
    data(out).iter().map(|(_, bytes)| bytes).sum()
}

#[test]
fn a_stream_opens_to_a_port_its_url_names_once_and_no_more_than_the_limit() {
    let mut f = forwards();
    assert_eq!(f.open(FORWARD, 1, 3000, T0), Ok(()));
    assert_eq!(f.open(FORWARD, 2, 4000, T0), Ok(()));
    assert_eq!(f.open(FORWARD, 3, 22, T0), Err(StreamRefusal::NotNamed));
    assert_eq!(
        f.open(RequestId(8), 4, 3000, T0),
        Err(StreamRefusal::NotNamed)
    );
    assert_eq!(f.open(FORWARD, 4, 3000, T0), Err(StreamRefusal::Reused));
    let closed = |stream| StreamOut::Closed {
        stream,
        refused: false,
    };
    assert_eq!(f.take(T0), [closed(3), closed(4)]);
    for stream in 5..5 + STREAMS_MAX as u64 - 2 {
        assert_eq!(f.open(FORWARD, stream, 3000, T0), Ok(()));
    }
    assert_eq!(f.open(FORWARD, 100, 3000, T0), Err(StreamRefusal::TooMany));
    f.closed(1, false);
    assert_eq!(f.open(FORWARD, 101, 3000, T0), Ok(()));

    assert!(!f.start(FORWARD, space(), shop()), "the number is taken");
    for id in 100..100 + FORWARDS_MAX as u64 - 1 {
        assert!(f.start(RequestId(id), space(), shop()));
    }
    assert!(!f.start(RequestId(99), space(), shop()));
}

#[test]
fn stopping_a_forward_closes_its_streams_and_no_others() {
    let mut f = forwards();
    let other = RequestId(9);
    assert!(f.start(other, space(), shop()));
    f.open(FORWARD, 1, 4000, T0).unwrap();
    f.open(other, 2, 3000, T0).unwrap();
    assert_eq!(f.stop(FORWARD), [1]);
    assert_eq!(
        f.take(T0),
        [StreamOut::Closed {
            stream: 1,
            refused: false
        }]
    );
    assert!(f.has(2) && f.get(FORWARD).is_none());
    assert_eq!(f.open(FORWARD, 3, 3000, T0), Err(StreamRefusal::NotNamed));
}

#[test]
fn what_is_under_way_is_bounded_and_more_tightly_beside_a_terminal() {
    let mut f = forwards();
    for stream in [1, 2, 3] {
        f.open(FORWARD, stream, 3000, T0).unwrap();
        f.from_program(stream, vec![0; STREAM_WINDOW as usize], T0);
    }
    let first = f.take(T0);
    assert_eq!(sum(&first), 256 * 1024);
    // Each in turn, a chunk at a time.
    let turns: Vec<_> = data(&first).iter().take(4).copied().collect();
    let chunk = STREAM_CHUNK;
    assert_eq!(turns, [(1, chunk), (2, chunk), (3, chunk), (1, chunk)]);
    assert!(!f.pending(T0));
    assert_eq!(f.take(T0), []);
    f.arrived(10);
    assert_eq!(sum(&f.take(T0)), 10);

    // A terminal is used: nothing goes before all but 64 KiB arrived.
    f.terminal_used(T0);
    f.arrived(192 * 1024);
    assert!(!f.pending(T0));
    assert_eq!(sum(&f.take(T0)), 0);
    f.arrived(16 * 1024);
    assert_eq!(sum(&f.take(T0)), 16 * 1024);
    // And a moment later it is as before.
    let later = Millis(T0.0 + 1_000);
    assert_eq!(sum(&f.take(later)), 192 * 1024);
}

#[test]
fn an_app_that_sends_more_than_it_has_room_for_loses_the_stream() {
    let mut f = forwards();
    f.open(FORWARD, 1, 3000, T0).unwrap();
    assert!(f.from_app(1, STREAM_WINDOW as usize, T0));
    f.taken(1, 100, T0);
    assert!(f.from_app(1, 100, T0));
    assert!(!f.from_app(1, 1, T0));
    let total = STREAM_WINDOW + 101;
    let closed = StreamOut::Closed {
        stream: 1,
        refused: false,
    };
    // What the program took of a stream that is gone since does no harm; the count of what
    // arrived is whole, since the app waits for it.
    assert_eq!(
        f.take(T0),
        [StreamOut::Arrived(total), StreamOut::Room(1, 100), closed]
    );
    assert!(f.from_app(1, 50, T0), "bytes that crossed the close");
    assert_eq!(f.take(T0), [StreamOut::Arrived(50)]);
}

#[test]
fn an_end_follows_the_last_byte() {
    let mut f = forwards();
    f.open(FORWARD, 1, 3000, T0).unwrap();
    f.opened(1);
    f.from_program(1, b"one".to_vec(), T0);
    f.from_program(1, b"two".to_vec(), T0);
    f.program_ended(1);
    assert!(!f.delivered(1));
    let whole = [
        StreamOut::Opened(1),
        StreamOut::Data(1, b"onetwo".to_vec()),
        StreamOut::End(1),
    ];
    assert_eq!(f.take(T0), whole);
    assert!(f.delivered(1));
    assert_eq!(f.take(T0), []);
}

#[test]
fn a_silent_stream_goes_after_hours_and_one_that_is_ending_sooner() {
    let mut f = forwards();
    f.open(FORWARD, 1, 3000, T0).unwrap();
    f.open(FORWARD, 2, 3000, T0).unwrap();
    let minute = 60_000;
    let at = |minutes: u64| Millis(T0.0 + minutes * minute);
    // Its two minutes begin with the end, however long it was silent before.
    assert!(f.app_ended(2, at(50)));
    assert!(!f.app_ended(2, at(51)), "an end is said once");
    assert!(f.idle(at(51)).is_empty());
    assert_eq!(f.idle(at(52)), [2]);
    f.closed(2, false);
    f.from_program(1, vec![1], at(60));
    assert!(f.idle(at(121)).is_empty());
    assert_eq!(f.idle(at(180)), [1]);
    f.program_ended(1);
    f.take(at(170));
    assert!(f.idle(at(171)).is_empty());
    assert_eq!(f.idle(at(172)), [1]);
}

#[test]
fn an_app_makes_room_only_for_what_it_was_sent() {
    let mut f = forwards();
    f.open(FORWARD, 1, 3000, T0).unwrap();
    f.from_program(1, vec![1; 100], T0);
    assert_eq!(f.app_took(1, 100), 0, "it waits here still");
    f.take(T0);
    assert_eq!(f.app_took(1, 60), 60);
    assert_eq!(f.app_took(1, 60), 40);
    assert_eq!(f.app_took(1, 60), 0);
    assert_eq!(f.app_took(2, 60), 0, "no such stream");
}

#[test]
fn a_connection_that_broke_hands_over_what_it_said_and_no_end() {
    let mut f = forwards();
    f.open(FORWARD, u64::MAX, 3000, T0).unwrap();
    f.from_program(u64::MAX, b"half".to_vec(), T0);
    assert!(!f.delivered(u64::MAX));
    assert_eq!(f.take(T0), [StreamOut::Data(u64::MAX, b"half".to_vec())]);
    assert!(f.delivered(u64::MAX));
}
