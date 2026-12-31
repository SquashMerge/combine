#![cfg(feature = "test-support")]
//! Records panels: a static panel drawn by the `records` renderer holds `records.json`, a loader
//! result with its descriptor, checked as a loader's result is. The store and the `panel` reply.

use std::collections::BTreeMap;

use combine_protocol::{PanelState, Renderer, RequestId, ResultDescriptor, MAX_FRAME_LEN};
use combined::core::{
    check_records_file, descriptor_canonical, panel_reply, records_file, records_parts,
    result_descriptor, Descriptor, DescriptorSpec, FileWrite, IdSource, PanelApiError, PanelCreate,
    PanelEffect, PanelFolder, PanelRead, PanelStore, PanelTiming, PanelUpdate, PanelView,
    RecordTypeRegistry, SaveEnd, SaveReport, RECORDS_FILE, RECORDS_PANEL_AS_OF_BOUND_MS,
};
use combined::model::{ContentHash, Lifetime, Millis, PanelBody, SpaceId};
use combined::ports::{ScratchDir, ScratchListing};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

struct Counter(u64);

impl IdSource for Counter {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn space() -> SpaceId {
    SpaceId("/work/app".to_owned())
}

fn registry() -> &'static RecordTypeRegistry {
    RecordTypeRegistry::shipped().unwrap()
}

fn log_descriptor() -> Descriptor {
    Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        y_axis: None,
        plugin: None,
    })
    .unwrap()
}

fn log_result(lines: usize) -> String {
    let records: Vec<String> = (0..lines)
        .map(|n| {
            format!(
                r#"{{"at":"2026-12-01T09:00:00.000Z","text":"line {n:04} {}"}}"#,
                "x".repeat(80)
            )
        })
        .collect();
    format!(
        r#"{{"type":"combine/log@1","records":[{}],"as_of":"2026-12-01T09:00:00.000Z"}}"#,
        records.join(",")
    )
}

fn file_text(lines: usize) -> String {
    records_file(registry(), &log_descriptor(), &log_result(lines)).unwrap()
}

fn hash_of(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

fn found(bytes: &[u8]) -> PanelRead {
    PanelRead::Found {
        bytes: bytes.to_vec(),
        hash: hash_of(bytes),
    }
}

fn done(files: &[FileWrite]) -> SaveReport {
    SaveReport {
        written: files
            .iter()
            .map(|file| (file.file, hash_of(&file.bytes)))
            .collect(),
        end: SaveEnd::Done,
    }
}

struct Rig {
    store: PanelStore,
    ids: Counter,
    now: u64,
}

impl Rig {
    fn new() -> Rig {
        let mut rig = Rig {
            store: PanelStore::new(PanelTiming::default()),
            ids: Counter(1_000),
            now: 10_000,
        };
        rig.store.start(rig.t());
        rig.store.add_space(&space(), rig.t());
        rig.store.apply_scratch_listing(
            Ok(ScratchListing {
                dirs: Vec::new(),
                truncated: false,
            }),
            rig.t(),
        );
        rig.store.apply_listing(&space(), Ok(None), rig.t());
        rig.fx();
        rig.store.take_events();
        rig
    }

    fn t(&self) -> Millis {
        Millis(self.now)
    }

    fn fx(&mut self) -> Vec<PanelEffect> {
        self.store.take_effects()
    }

    fn create(&mut self, lifetime: Lifetime, content: &str) -> Result<PanelView, PanelApiError> {
        let create = PanelCreate {
            id: Some("log".to_owned()),
            lifetime,
            body: PanelBody::Static(Renderer::Records),
            title: Some("Build log".to_owned()),
            idempotency_key: None,
            created_by: None,
            placement: None,
            content: content.to_owned(),
        };
        self.store
            .create(&space(), create, self.t(), 5_000, &mut self.ids)
    }

    fn scratch(&mut self, content: &str) -> Result<PanelView, PanelApiError> {
        self.create(Lifetime::Scratch, content)
    }

    /// The one save of the effects, applied as done.
    fn finish_save(&mut self) -> (PanelFolder, Vec<FileWrite>) {
        let (ticket, at, files) = self
            .fx()
            .into_iter()
            .find_map(|effect| match effect {
                PanelEffect::Save { ticket, at, files } => Some((ticket, at, files)),
                _ => None,
            })
            .expect("a save");
        self.store.apply_saved(ticket, done(&files), self.t());
        (at, files)
    }

    fn get(&self) -> (PanelView, String) {
        let (view, source) = self.store.get(&space(), "log").unwrap();
        (view, source.to_owned())
    }

    /// A workspace folder `log` whose `panel.json` names the records renderer and whose
    /// `records.json` reads as `records`.
    fn disk(&mut self, records: PanelRead) -> Rig {
        let mut rig = Rig::new();
        rig.store.apply_listing(
            &space(),
            Ok(Some(combined::ports::DirListing {
                entries: vec![combined::ports::ListedEntry {
                    name: "log".to_owned(),
                    kind: combined::ports::EntryKind::Directory,
                }],
                truncated: false,
            })),
            rig.t(),
        );
        rig.fx();
        let folder = PanelFolder::Workspace {
            space: space(),
            panel: "log".to_owned(),
        };
        let json = br#"{"version":1,"renderer":"records"}"#;
        rig.store
            .apply_read(&folder, "panel.json", found(json), rig.t(), &mut rig.ids);
        let asked: Vec<&'static str> = rig
            .fx()
            .iter()
            .filter_map(|effect| match effect {
                PanelEffect::Read { file, .. } => Some(*file),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [RECORDS_FILE]);
        rig.store
            .apply_read(&folder, RECORDS_FILE, records, rig.t(), &mut rig.ids);
        rig
    }
}

fn scratch_dir() -> ScratchDir {
    ScratchDir {
        key: space().sha256_hex(),
        panel: "log".to_owned(),
    }
}

#[test]
fn a_scratch_records_panel_is_validated_without_a_check() {
    let mut rig = Rig::new();
    let text = file_text(3);
    let view = rig.scratch(&text).unwrap();
    assert_eq!(
        (view.lifetime, view.state),
        (Lifetime::Scratch, PanelState::Validated)
    );
    let effects = rig.fx();
    assert!(effects
        .iter()
        .all(|effect| !matches!(effect, PanelEffect::Check { .. })));
    let saved = effects
        .into_iter()
        .find_map(|effect| match effect {
            PanelEffect::Save { at, files, .. } => Some((at, files)),
            _ => None,
        })
        .unwrap();
    assert_eq!(saved.0, PanelFolder::Scratch(scratch_dir()));
    let names: Vec<&str> = saved.1.iter().map(|file| file.file).collect();
    assert_eq!(names, ["scratch.json", "records.json", "panel.json"]);
    assert_eq!(saved.1[1].bytes, text.as_bytes());
}

#[test]
fn get_panel_serves_the_raw_descriptor_and_result() {
    let mut rig = Rig::new();
    let text = file_text(3);
    rig.scratch(&text).unwrap();
    rig.finish_save();
    let (view, source) = rig.get();
    assert_eq!(source, text);
    let reply = panel_reply(RequestId(9), &view, &source).unwrap();
    assert_eq!(
        (reply.renderer, reply.source.as_str()),
        (Renderer::Records, "")
    );
    assert_eq!(reply.state, PanelState::Validated);
    assert_eq!(
        reply.descriptor.as_deref(),
        Some(&result_descriptor(&log_descriptor()))
    );
    assert_eq!(reply.result.unwrap().as_str(), log_result(3));
}

#[test]
fn a_large_static_detail_round_trips_but_an_empty_detail_with_errors_is_refused() {
    let descriptor = r#"{"record_type":"combine/issue_detail@1","columns":null,"x_axis":null}"#;
    let result = format!(
        r#"{{ "type": "combine/issue_detail@1", "records": [{{ "issue": {{"ref":{{"backend":"github","site":"github.com","scope":"o/r","id":"1"}},"title":"\u0041","state":"Open","native_state":"open","url":"https://github.com/o/r/issues/1","assignees":[],"labels":[],"updated_at":"2026-01-01T00:00:00Z"}}, "body_markdown":"{}", "comments":[] }}] }}"#,
        "a".repeat(9_000),
    );
    let file = format!(r#"{{"descriptor":{descriptor},"result":{result}}}"#);
    let mut rig = Rig::new();
    assert_eq!(rig.scratch(&file).unwrap().state, PanelState::Validated);
    rig.finish_save();
    let (view, source) = rig.get();
    assert_eq!(source, file);
    let reply = panel_reply(RequestId(9), &view, &source).unwrap();
    assert_eq!(
        *reply.descriptor.unwrap(),
        combine_protocol::ResultDescriptor {
            record_type: "combine/issue_detail@1".to_owned(),
            columns: None,
            x_axis: None,
            y_axis: None,
        }
    );
    assert_eq!(reply.result.unwrap().as_str(), result);

    let empty = r#"{"type":"combine/issue_detail@1","records":[],"errors":[{"source":"issue","code":"not_found","message":"Missing"}]}"#;
    let refused = check_records_file(
        registry(),
        &format!(r#"{{"descriptor":{descriptor},"result":{empty}}}"#),
    )
    .unwrap_err();
    assert_eq!(refused.code, "invalid_output");
    assert_eq!(
        refused.message,
        "/records: the value at the pointer cannot be empty: a static detail result cannot contain errors without a record"
    );
}

#[test]
fn static_detail_count_and_error_policy_apply_on_create_and_reload() {
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (ty, items) in fixture {
        let descriptor = ResultDescriptor {
            record_type: ty.clone(),
            columns: None,
            x_axis: None,
            y_axis: None,
        };
        let file_of = |result: &str| {
            let descriptor = serde_json::to_string(&descriptor).unwrap();
            format!(r#"{{"descriptor":{descriptor},"result":{result}}}"#)
        };
        for count in 0..=1 {
            let result = json!({"type": ty, "records": items[..count]}).to_string();
            let file = file_of(&result);
            let mut rig = Rig::new();
            assert_eq!(rig.scratch(&file).unwrap().state, PanelState::Validated);
            let (at, files) = rig.finish_save();
            assert_eq!(at, PanelFolder::Scratch(scratch_dir()));
            let saved = files.iter().find(|f| f.file == RECORDS_FILE).unwrap();
            assert_eq!(saved.bytes, file.as_bytes());
            let reloaded = rig.disk(found(&saved.bytes));
            for store in [&rig, &reloaded] {
                let (view, source) = store.get();
                assert_eq!(view.state, PanelState::Validated);
                assert!(view.error.is_none());
                assert_eq!(source, file);
                let reply = panel_reply(RequestId(1), &view, &source).unwrap();
                assert_eq!(reply.descriptor.as_deref(), Some(&descriptor));
                assert_eq!(reply.result.unwrap().as_str(), result);
            }
        }
        for (result, diagnostic) in [
            (
                json!({"type": ty, "records": items}),
                "/records: the value at the pointer holds 2 records; a detail result holds at most one record",
            ),
            (
                json!({"type": ty, "records": [], "errors": [
                    {"source": "detail", "code": "not_found", "message": "Missing"}
                ]}),
                "/records: the value at the pointer cannot be empty: a static detail result cannot contain errors without a record",
            ),
        ] {
            let assert_failed = |view: &PanelView| {
                assert_eq!(view.state, PanelState::Failed, "{ty}: {result}");
                let error = view.error.as_ref().unwrap();
                assert_eq!(error.code, "invalid_output");
                assert_eq!(error.message, diagnostic);
            };
            let file = file_of(&result.to_string());
            let mut rig = Rig::new();
            assert_failed(&rig.scratch(&file).unwrap());
            let reloaded = rig.disk(found(file.as_bytes()));
            for store in [rig, reloaded] {
                let (view, source) = store.get();
                assert_failed(&view);
                assert!(source.is_empty());
                let reply = panel_reply(RequestId(1), &view, &source).unwrap();
                assert!(reply.result.is_none());
            }
        }
    }
}

#[test]
fn a_records_file_past_the_source_cap_is_validated() {
    let mut rig = Rig::new();
    let text = file_text(2_000);
    assert!(text.len() > 204_800 && text.len() < MAX_FRAME_LEN as usize - 20_000);
    let view = rig.scratch(&text).unwrap();
    assert_eq!(view.state, PanelState::Validated);
    assert_eq!(view.error, None);
}

#[test]
fn a_result_over_the_cap_is_refused_so_no_records_file_outgrows_one_reply() {
    // A result at RESULT_MAX_BYTES with its descriptor and the reply's envelope fits one frame
    // (SPEC, Sizes), so the result cap is what refuses a file that would not.
    let text = log_result(8_000);
    assert!(text.len() > 983_040);
    let refused = records_file(registry(), &log_descriptor(), &text).unwrap_err();
    assert_eq!(
        refused.summary,
        format!(
            "the result is {} bytes of JSON; the limit is 983040",
            text.len()
        )
    );
    let file = format!(
        r#"{{"descriptor":{{"record_type":"combine/log@1","columns":null,"x_axis":null}},"result":{text}}}"#
    );
    assert!(file.len() > MAX_FRAME_LEN as usize);
    let error = check_records_file(registry(), &file).unwrap_err();
    assert_eq!(error.code, "invalid_output");
}

#[test]
fn a_scratch_records_panel_can_be_pinned_and_closed() {
    let mut rig = Rig::new();
    let text = file_text(2);
    rig.scratch(&text).unwrap();
    rig.finish_save();
    rig.store.pin(&space(), "log", rig.t()).unwrap();
    let (at, files) = rig.finish_save();
    assert!(matches!(at, PanelFolder::Workspace { .. }));
    let names: Vec<&str> = files.iter().map(|file| file.file).collect();
    assert_eq!(names, ["records.json", "panel.json"]);
    assert_eq!(rig.get().0.lifetime, Lifetime::Persistent);
    assert_eq!(rig.get().0.state, PanelState::Validated);

    let mut closing = Rig::new();
    closing.scratch(&text).unwrap();
    closing.finish_save();
    closing.store.close(&space(), "log", closing.t()).unwrap();
    let deleted = closing.fx().into_iter().any(|effect| {
        matches!(
            effect,
            PanelEffect::Delete { at: PanelFolder::Scratch(dir), .. } if dir == scratch_dir()
        )
    });
    assert!(deleted);
    assert_eq!(closing.get().0.state, PanelState::Removed);
}

#[test]
fn a_persistent_records_panel_is_refused() {
    let mut rig = Rig::new();
    let error = rig.create(Lifetime::Persistent, &file_text(1)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "lifetime a records panel is a scratch panel; the user pins it to keep it"
    );
    assert!(matches!(
        error,
        PanelApiError::InvalidField {
            field: "lifetime",
            ..
        }
    ));
    assert!(rig.fx().is_empty());
}

#[test]
fn a_records_panels_records_cant_be_updated_but_its_title_can() {
    let mut rig = Rig::new();
    rig.scratch(&file_text(1)).unwrap();
    rig.finish_save();
    let error = rig
        .store
        .update(
            &space(),
            "log",
            PanelUpdate {
                content: Some(file_text(2)),
                title: None,
            },
            rig.t(),
            6_000,
            &mut rig.ids,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "content a records panel's records can't be changed; create a new panel"
    );
    let renamed = rig
        .store
        .update(
            &space(),
            "log",
            PanelUpdate {
                content: None,
                title: Some(Some("Renamed".to_owned())),
            },
            rig.t(),
            6_000,
            &mut rig.ids,
        )
        .unwrap();
    assert_eq!(renamed.state, PanelState::Validated);
    assert_eq!(renamed.file.title.as_deref(), Some("Renamed"));
}

#[test]
fn an_invalid_records_file_is_failed_with_invalid_output() {
    let bad = [
        (
            r#"{"descriptor":{"record_type":"combine/log@1","columns":null,"x_axis":null},"result":{"type":"combine/log@1","records":[{"at":"2026-12-01T09:00:00.000Z"}]}}"#,
            "record 0 at ",
        ),
        (
            r#"{"descriptor":{"record_type":"combine/log@1","columns":null,"x_axis":null},"result":{"type":"combine/issue@1","records":[]}}"#,
            "/type: ",
        ),
        (
            r#"{"descriptor":{"record_type":"combine/nope@1","columns":null,"x_axis":null},"result":[]}"#,
            "descriptor: type must be one of ",
        ),
        (
            r#"{"descriptor":{"record_type":"combine/log@1","other":1},"result":[]}"#,
            "records.json isn't ",
        ),
        (r#"{"result":[]}"#, "records.json isn't "),
        (r#"[]"#, "records.json isn't "),
        (
            r#"{"descriptor":{"record_type":"combine/log@1","columns":null,"x_axis":null},"result":[],"extra":1}"#,
            "records.json isn't ",
        ),
    ];
    for (text, start) in bad {
        let mut rig = Rig::new();
        let view = rig.scratch(text).unwrap();
        assert_eq!(view.state, PanelState::Failed, "{text}");
        let error = view.error.unwrap();
        assert_eq!(error.code, "invalid_output", "{text}");
        assert!(
            error.message.starts_with(start),
            "{text}: {}",
            error.message
        );
        let (view, source) = rig.get();
        assert_eq!(source, "", "{text}");
        assert_eq!(
            panel_reply(RequestId(1), &view, &source).unwrap().result,
            None
        );
    }
}

#[test]
fn an_empty_records_file_fails_the_records_check() {
    for text in ["", "  \n"] {
        let error = check_records_file(registry(), text).unwrap_err();
        assert_eq!(error.code, "invalid_output");
        assert!(
            error.message.starts_with("records.json is empty"),
            "{error:?}"
        );
        let mut rig = Rig::new();
        let view = rig.scratch(text).unwrap();
        assert_eq!(view.state, PanelState::Failed);
    }
}

#[test]
fn a_records_file_read_from_disk_is_checked() {
    let text = file_text(2);
    let rig = Rig::new().disk(found(text.as_bytes()));
    let (view, source) = rig.get();
    assert_eq!((view.state, source), (PanelState::Validated, text));

    let rig = Rig::new().disk(found(b"{"));
    let (view, source) = rig.get();
    assert_eq!(view.state, PanelState::Failed);
    assert_eq!(view.error.unwrap().code, "invalid_output");
    assert_eq!(source, "");
}

#[test]
fn a_missing_or_empty_records_file_on_disk_is_never_validated() {
    for read in [PanelRead::Missing, found(b"")] {
        let rig = Rig::new().disk(read);
        let (view, source) = rig.get();
        assert_eq!(view.state, PanelState::Failed);
        assert_eq!(view.error.unwrap().code, "invalid_output");
        assert_eq!(source, "");
    }
}

#[test]
fn a_records_file_past_one_mebibyte_on_disk_fails_with_its_own_limit() {
    let rig = Rig::new().disk(PanelRead::TooLarge { size: 2_000_000 });
    let error = rig.get().0.error.unwrap();
    assert_eq!(error.code, "too_large");
    assert_eq!(
        error.message,
        "the records file is 2000000 bytes; the limit is 1048576"
    );
}

#[test]
fn records_file_checks_the_result_and_writes_the_descriptor_first() {
    let descriptor = log_descriptor();
    let text = records_file(registry(), &descriptor, &log_result(1)).unwrap();
    assert!(text.starts_with(
        r#"{"descriptor":{"record_type":"combine/log@1","columns":null,"x_axis":null},"result":{"#
    ));
    let (wire, result) = check_records_file(registry(), &text).unwrap();
    assert_eq!(wire, result_descriptor(&descriptor));
    assert_eq!(result, log_result(1));

    let refused = records_file(
        registry(),
        &descriptor,
        r#"{"type":"combine/log@1","records":[{}]}"#,
    )
    .unwrap_err();
    assert_eq!(refused.index, Some(0));
}

#[test]
fn a_records_panels_as_of_is_bounded_only_by_the_calendar() {
    assert_eq!(RECORDS_PANEL_AS_OF_BOUND_MS, 253_402_300_799_999);
    let far = r#"{"type":"combine/log@1","records":[],"as_of":"9999-12-31T23:59:59.999Z"}"#;
    assert!(records_file(registry(), &log_descriptor(), far).is_ok());
}

#[test]
fn a_refusal_is_cut_to_1024_bytes() {
    let long = "é".repeat(3_000);
    let text = format!(
        r#"{{"descriptor":{{"record_type":"{long}","columns":null,"x_axis":null}},"result":[]}}"#
    );
    let error = check_records_file(registry(), &text).unwrap_err();
    assert!(error.message.len() <= 1_024, "{}", error.message.len());
    assert!(error.message.starts_with("descriptor: "));
}

#[test]
fn a_row_descriptor_carries_its_columns_to_the_reply() {
    let text = r#"{"descriptor":{"record_type":"combine/row@1","columns":[{"id":"name","label":"Name","type":"text"}],"x_axis":null},"result":[{"key":"a","cells":{"name":"x"}}]}"#;
    let (descriptor, result) = check_records_file(registry(), text).unwrap();
    assert_eq!(descriptor.columns.as_ref().unwrap()[0].id, "name");
    assert_eq!(result, r#"[{"key":"a","cells":{"name":"x"}}]"#);
    let series = r#"{"descriptor":{"record_type":"combine/series@1","columns":null,"x_axis":"category"},"result":[]}"#;
    let (descriptor, _) = check_records_file(registry(), series).unwrap();
    assert_eq!(descriptor.x_axis, Some(combine_protocol::XAxis::Category));
}

#[test]
fn a_descriptor_may_leave_out_columns_and_x_axis() {
    let text = r#"{"descriptor":{"record_type":"combine/log@1"},"result":[]}"#;
    let mut rig = Rig::new();
    let view = rig.scratch(text).unwrap();
    assert_eq!(view.state, PanelState::Validated);
    rig.finish_save();
    let (view, source) = rig.get();
    let reply = panel_reply(RequestId(2), &view, &source).unwrap();
    let descriptor = reply.descriptor.unwrap();
    assert_eq!(
        (
            descriptor.record_type.as_str(),
            descriptor.columns,
            descriptor.x_axis
        ),
        ("combine/log@1", None, None)
    );
    assert_eq!(reply.result.unwrap().as_str(), "[]");
}

/// A declared range reaches the reply in its one spelling, and only a declared one is in the
/// descriptor's canonical text, so every older descriptor keeps its hash.
#[test]
fn a_series_descriptor_carries_its_declared_range() {
    let result = r#"{"type":"combine/series@1","records":[]}"#;
    let file = |range: &str| {
        format!(
            r#"{{"descriptor":{{"record_type":"combine/series@1","x_axis":"time"{range}}},"result":{result}}}"#
        )
    };
    let without = check_records_file(registry(), &file("")).unwrap().0;
    assert_eq!(without.y_axis, None);
    assert_eq!(
        serde_json::to_string(&without).unwrap(),
        r#"{"record_type":"combine/series@1","columns":null,"x_axis":"time"}"#
    );
    let text = file(r#","y_axis":{"min":0.0,"max":100}"#);
    let with = check_records_file(registry(), &text).unwrap().0;
    assert_eq!(
        with.y_axis,
        combine_protocol::YAxis::new(0.0, 100.0).map(Box::new)
    );
    assert_eq!(records_parts(&text).unwrap().0, with);

    for bad in [
        r#"{"min":100,"max":0}"#,
        r#"{"min":0,"max":100,"step":5}"#,
        r#"{"min":0}"#,
    ] {
        let text = file(&format!(r#","y_axis":{bad}"#));
        let refused = check_records_file(registry(), &text);
        assert_eq!(refused.unwrap_err().code, "invalid_output", "{bad}");
    }

    let checked = |y_axis| {
        Descriptor::check(&DescriptorSpec {
            record_type: "combine/series@1",
            paging: None,
            columns: None,
            x_axis: Some("time"),
            y_axis,
            plugin: None,
        })
        .unwrap()
    };
    assert_eq!(
        descriptor_canonical(&checked(None)),
        r#"{"columns":null,"record_type":"combine/series@1","x_axis":"time"}"#
    );
    assert_eq!(
        descriptor_canonical(&checked(Some((-0.5, 100.0)))),
        r#"{"columns":null,"record_type":"combine/series@1","x_axis":"time","y_axis":{"max":100,"min":-0.5}}"#
    );
}

/// Only a column whose changes are marked has the field, on the wire and in the canonical text.
#[test]
fn a_row_descriptor_carries_the_columns_to_mark() {
    let checked = |highlight| {
        Descriptor::check(&DescriptorSpec {
            record_type: "combine/row@1",
            paging: None,
            columns: Some(vec![combined::core::ColumnSpec {
                id: "a",
                label: "A",
                column_type: "state",
                highlight,
            }]),
            x_axis: None,
            y_axis: None,
            plugin: None,
        })
        .unwrap()
    };
    let wire = |highlight| serde_json::to_string(&result_descriptor(&checked(highlight))).unwrap();
    assert_eq!(
        wire(false),
        r#"{"record_type":"combine/row@1","columns":[{"id":"a","label":"A","type":"state"}],"x_axis":null}"#
    );
    assert_eq!(
        wire(true),
        r#"{"record_type":"combine/row@1","columns":[{"id":"a","label":"A","type":"state","highlight":true}],"x_axis":null}"#
    );
    assert_eq!(
        descriptor_canonical(&checked(false)),
        r#"{"columns":[{"id":"a","label":"A","type":"state"}],"record_type":"combine/row@1","x_axis":null}"#
    );
    assert_eq!(
        descriptor_canonical(&checked(true)),
        r#"{"columns":[{"highlight":true,"id":"a","label":"A","type":"state"}],"record_type":"combine/row@1","x_axis":null}"#
    );
    // Records in a file never change, so what a file says of it counts for nothing.
    let text = format!(
        r#"{{"descriptor":{},"result":{{"type":"combine/row@1","records":[]}}}}"#,
        wire(true)
    );
    let read = check_records_file(registry(), &text).unwrap().0;
    assert_eq!(read, result_descriptor(&checked(false)));
    assert_eq!(records_parts(&text).unwrap().0, read);
}

#[test]
fn an_unknown_descriptor_key_is_refused_by_name() {
    let text = r#"{"descriptor":{"record_type":"combine/log@1","other":1},"result":[]}"#;
    let error = check_records_file(registry(), text).unwrap_err();
    assert_eq!(error.code, "invalid_output");
    assert!(
        error.message.contains("unknown field `other`"),
        "{}",
        error.message
    );
}

#[test]
fn a_pinned_then_closed_records_panel_reopens_validated() {
    let text = file_text(2);
    let mut rig = Rig::new();
    rig.scratch(&text).unwrap();
    rig.finish_save();
    rig.store.pin(&space(), "log", rig.t()).unwrap();
    rig.finish_save();
    rig.fx();
    let closed = rig.store.close(&space(), "log", rig.t()).unwrap().revision;
    rig.fx();

    rig.store.reopen(&space(), "log", rig.t()).unwrap();
    rig.fx();
    let folder = PanelFolder::Workspace {
        space: space(),
        panel: "log".to_owned(),
    };
    rig.store.apply_read(
        &folder,
        "panel.json",
        found(br#"{"version":1,"renderer":"records"}"#),
        rig.t(),
        &mut rig.ids,
    );
    let asked: Vec<&'static str> = rig
        .fx()
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Read { file, .. } => Some(*file),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [RECORDS_FILE]);
    rig.store.apply_read(
        &folder,
        RECORDS_FILE,
        found(text.as_bytes()),
        rig.t(),
        &mut rig.ids,
    );
    let view = rig.store.reopen_outcome(&space(), "log").unwrap();
    assert_eq!(view.state, PanelState::Validated);
    assert!(view.revision > closed);
    assert_eq!(rig.get().1, text);
}
