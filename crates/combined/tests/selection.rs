//! Selection turns driven by panel lane and scheduler outcomes, without a daemon.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{Renderer, SkippedPanel, MAX_FRAME_LEN};
use combined::core::{
    panels_message, resolve, resolve_panel_kinds, AutomaticClear, ClearReason, ConnectionId,
    CreateLanding, IdSource, KindIndex, LockInput, NonNullSelectionValue, NotLoaded, PanelCreate,
    PanelEffect, PanelFolder, PanelRead, PanelStore, PanelTiming, PanelUpdate, ProblemCode,
    RecordType, RecordTypeRegistry, RefKey, SaveEnd, SaveReport, SaveTicket, Scheduler,
    SchedulerSettings, SelectedEvent, SelectionOperation, SelectionOutcome, SelectionRefusal,
    SelectionStore, SelectionTurn, SelectionView, SelectionViewError, MAX_PANELS, PANEL_FILE,
    TRIMMED_REASON,
};
use combined::model::{
    parse_plugin_lock, parse_plugin_manifest, parse_trust_file, ApprovedPlugin, ContentHash,
    EventSource, Lifetime, Millis, PanelBody, PluginInstall, PluginPanelFile, PluginRef,
    Provenance, Release, Scope, SpaceFile, SpaceId, TrustFile,
};
use combined::ports::{
    DirListing, EntryKind, HostTrustSnapshot, ListedEntry, LoadedPlugin, ScratchListing,
    StoreError, StoreRevision, StoredFile, TrustState,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const NOW: Millis = Millis(0);
const CLIENT: ConnectionId = ConnectionId(2);

#[derive(Default)]
struct Counter(u64);

impl IdSource for Counter {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn hash_of(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

fn found(value: Value) -> PanelRead {
    found_bytes(value.to_string().as_bytes())
}

fn found_bytes(bytes: &[u8]) -> PanelRead {
    PanelRead::Found {
        hash: hash_of(bytes),
        bytes: bytes.to_vec(),
    }
}

fn snapshot(plugins: Vec<LoadedPlugin>) -> HostTrustSnapshot {
    let file = plugins.iter().fold(TrustFile::empty(), |file, plugin| {
        file.with_install(plugin.install.clone()).unwrap()
    });
    HostTrustSnapshot {
        generation: 1,
        state: TrustState::Loaded,
        file: Arc::new(file),
        plugins: Arc::new(plugins),
    }
}

fn installed(name: &str, hash: char, kinds: &[(&str, Value)], panels: Value) -> LoadedPlugin {
    let manifest = parse_plugin_manifest(
        json!({
            "version": 1, "name": name, "release": "1.0.0",
            "panels": panels, "kinds": kinds.iter().map(|(kind, _)| kind).collect::<Vec<_>>()
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let hash = hash.to_string().repeat(64);
    LoadedPlugin {
        install: PluginInstall {
            name: name.to_owned(),
            release: manifest.release,
            hash: hash.clone(),
            scope: Scope::Host,
            at_ms: 1,
        },
        approved: Ok(Arc::new(ApprovedPlugin {
            manifest,
            hash,
            loaders: BTreeMap::from([("l.js".to_owned(), Arc::from("export default 1;"))]),
            page_files: BTreeMap::new(),
            kinds: kinds
                .iter()
                .map(|(kind, definition)| {
                    (
                        (*kind).to_owned(),
                        Arc::from(definition.to_string().into_bytes()),
                    )
                })
                .collect(),
        })),
    }
}

fn kind(record: &str, selection: Value) -> Value {
    json!({"version": 1, "title": "Kind", "record": record, "selection": selection, "view": {}})
}

fn setter(key: &str, schema: Value) -> Value {
    kind(
        "combine/log@1",
        json!({"sets": key, "value": "/message", "schema": schema}),
    )
}

fn panel(fill: &str) -> Value {
    json!({"title": "Panel", "loader": "l.js", "kind": fill})
}

fn single(schema: Value) -> LoadedPlugin {
    installed(
        "example",
        'a',
        &[("list", setter("picked", schema))],
        json!({"list": panel("example@1/list")}),
    )
}

fn panel_json(reference: &str) -> Value {
    json!({"version": 1, "plugin": reference})
}

fn non_null(value: Value) -> NonNullSelectionValue {
    NonNullSelectionValue::from_json(value).unwrap()
}

fn gesture(value: Value) -> SelectionOperation {
    SelectionOperation::Gesture(NonNullSelectionValue::from_json(value))
}

fn cleared(value: Value) -> SelectionOperation {
    SelectionOperation::Cleared {
        expected: non_null(value),
    }
}

fn restore(value: Value) -> SelectionOperation {
    SelectionOperation::Restore(non_null(value))
}

fn unavailable(mut plugin: LoadedPlugin) -> LoadedPlugin {
    plugin.approved = Err("files unreadable".to_owned());
    plugin
}

fn stored(bytes: &[u8]) -> StoredFile {
    StoredFile {
        bytes: bytes.to_vec(),
        revision: StoreRevision(1),
        hash: hash_of(bytes),
        read_only: false,
    }
}

fn invalid_trust() -> HostTrustSnapshot {
    HostTrustSnapshot {
        state: TrustState::Invalid(parse_trust_file(b"{").unwrap_err()),
        ..HostTrustSnapshot::missing()
    }
}

fn applied(value_changed: bool) -> SelectionOutcome {
    SelectionOutcome::Applied {
        value_changed,
        selected: None,
    }
}

fn no_setter() -> SelectionOutcome {
    SelectionOutcome::Refused(SelectionRefusal::NoSetter)
}

struct Rig {
    space: SpaceId,
    panels: PanelStore,
    scheduler: Scheduler,
    selection: SelectionStore,
    ids: Counter,
    now: Millis,
}

impl Rig {
    fn new() -> Self {
        let space = SpaceId("/work/project".to_owned());
        let mut panels = PanelStore::new(PanelTiming::default());
        panels.start(NOW);
        panels.add_space(&space, NOW);
        let mut scheduler =
            Scheduler::new_selection_aware(SchedulerSettings::production(), Default::default());
        scheduler.add_space(&space);
        Self {
            space,
            panels,
            scheduler,
            selection: SelectionStore::new().unwrap(),
            ids: Counter::default(),
            now: NOW,
        }
    }

    fn ready(plugins: Vec<LoadedPlugin>, entries: &[(&str, &str)]) -> Self {
        let mut rig = Self::new();
        rig.scheduler
            .apply_space_file(&rig.space, SpaceFile::Lock, Ok(None), NOW, 0);
        rig.trust(plugins);
        let dirs = entries
            .iter()
            .map(|(id, _)| (*id, EntryKind::Directory))
            .collect::<Vec<_>>();
        rig.listing(&dirs, false);
        for (id, reference) in entries {
            rig.workspace_read(id, PANEL_FILE, found(panel_json(reference)));
        }
        rig.panels.take_effects();
        rig
    }

    fn trust(&mut self, plugins: Vec<LoadedPlugin>) {
        self.scheduler.trust_changed(snapshot(plugins), self.now, 0);
    }

    fn lock(&mut self, reply: Result<Option<StoredFile>, StoreError>) {
        self.scheduler
            .apply_space_file(&self.space, SpaceFile::Lock, reply, self.now, 0);
    }

    fn listing(&mut self, entries: &[(&str, EntryKind)], truncated: bool) {
        self.panels.apply_listing(
            &self.space,
            Ok(Some(DirListing {
                entries: entries
                    .iter()
                    .map(|(id, kind)| ListedEntry {
                        name: (*id).to_owned(),
                        kind: *kind,
                    })
                    .collect(),
                truncated,
            })),
            self.now,
        );
    }

    fn workspace_read(&mut self, id: &str, file: &str, read: PanelRead) {
        let at = PanelFolder::Workspace {
            space: self.space.clone(),
            panel: id.to_owned(),
        };
        self.panels
            .apply_read(&at, file, read, self.now, &mut self.ids);
    }

    fn workspace_reads(&mut self, id: &str) -> Vec<&'static str> {
        self.panels
            .take_effects()
            .into_iter()
            .filter_map(|effect| match effect {
                PanelEffect::Read {
                    at: PanelFolder::Workspace { panel, .. },
                    file,
                } if panel == id => Some(file),
                _ => None,
            })
            .collect()
    }

    fn request_read(&mut self, id: &str) {
        self.panels
            .apply_change(&self.space, &format!("panels/{id}/{PANEL_FILE}"), self.now);
        self.now = self
            .now
            .saturating_add(Millis(PanelTiming::default().debounce_ms));
        self.panels.tick(self.now, self.now.0);
        assert!(self.panels.take_effects().iter().any(|effect| matches!(
            effect, PanelEffect::Read { at: PanelFolder::Workspace { panel, .. }, file: PANEL_FILE }
                if panel == id
        )));
    }

    fn scratch_ready(&mut self) {
        self.panels.apply_scratch_listing(
            Ok(ScratchListing {
                dirs: Vec::new(),
                truncated: false,
            }),
            self.now,
        );
    }

    fn create(
        &mut self,
        id: &str,
        lifetime: Lifetime,
        body: PanelBody,
    ) -> (u64, SaveTicket, SaveReport) {
        let view = self
            .panels
            .create(
                &self.space,
                PanelCreate {
                    id: Some(id.to_owned()),
                    lifetime,
                    body,
                    title: None,
                    placement: None,
                    idempotency_key: None,
                    created_by: None,
                    content: String::new(),
                },
                self.now,
                self.now.0,
                &mut self.ids,
            )
            .unwrap();
        let (ticket, written) = self
            .panels
            .take_effects()
            .into_iter()
            .find_map(|effect| {
                if let PanelEffect::Save { ticket, files, .. } = effect {
                    Some((
                        ticket,
                        files
                            .into_iter()
                            .map(|file| (file.file, hash_of(&file.bytes)))
                            .collect(),
                    ))
                } else {
                    None
                }
            })
            .expect("create requests a save");
        (
            view.revision,
            ticket,
            SaveReport {
                end: SaveEnd::Done,
                written,
            },
        )
    }

    fn remove(&mut self, id: &str) -> SaveTicket {
        self.panels.remove(&self.space, id, self.now).unwrap();
        self.panels
            .take_effects()
            .into_iter()
            .find_map(|effect| {
                if let PanelEffect::Delete { ticket, .. } = effect {
                    Some(ticket)
                } else {
                    None
                }
            })
            .expect("remove requests a delete")
    }

    fn revision(&self, id: &str) -> u64 {
        self.panels.get(&self.space, id).unwrap().0.revision
    }

    fn reconcile(&mut self) -> (Vec<AutomaticClear>, SelectionTurn<'_>) {
        let (reports, turn) = self
            .selection
            .reconcile(&self.space, &self.panels, &self.scheduler);
        (reports, turn.unwrap())
    }

    fn turn(&mut self) -> SelectionTurn<'_> {
        let (reports, turn) = self.reconcile();
        assert!(reports.is_empty(), "unexpected clears: {reports:?}");
        turn
    }
}

#[test]
fn s1_workspace_typed_exclusion() {
    let plugin = single(json!({"type": "string"}));
    let reference = "example@1/list";
    let mut rig = Rig::ready(vec![plugin.clone()], &[("list", reference)]);
    let revision = rig.revision("list");
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
        applied(true)
    );

    rig.listing(&[("list", EntryKind::Symlink)], true);
    assert!(rig.panels.plugin_panels(&rig.space).is_empty());
    let (reports, mut turn) = rig.reconcile();
    assert_eq!(
        reports
            .iter()
            .map(|report| report.reason)
            .collect::<Vec<_>>(),
        [ClearReason::LastSetterLost],
        "a typed symlink drops a workspace panel even in a partial listing"
    );
    assert_eq!(reports[0].previous_value, non_null(json!("held")));
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.turn();

    rig.trust(vec![unavailable(plugin.clone())]);
    rig.listing(&[("list", EntryKind::Directory)], false);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    assert!(rig.panels.take_effects().iter().any(|effect| matches!(
        effect, PanelEffect::Read { at: PanelFolder::Workspace { panel, .. }, file: PANEL_FILE }
            if panel == "list"
    )));
    rig.workspace_read("list", PANEL_FILE, found(panel_json(reference)));
    assert!(rig.revision("list") > revision, "the panel is read afresh");
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.trust(vec![plugin]);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        applied(false)
    );

    // An older workspace read can reset the ordinary shadow flag. It cannot erase typed
    // selection evidence, and releasing the scratch holder does not itself admit a plugin.
    let mut rig = Rig::ready(vec![single(json!({"type": "string"}))], &[]);
    rig.scratch_ready();
    rig.listing(&[("shadow", EntryKind::Directory)], false);
    rig.workspace_read("shadow", PANEL_FILE, PanelRead::Missing);
    rig.request_read("shadow");
    let (_, ticket, saved) = rig.create(
        "shadow",
        Lifetime::Scratch,
        PanelBody::Static(Renderer::Markdown),
    );
    rig.panels.apply_saved(ticket, saved, rig.now);
    rig.listing(&[("shadow", EntryKind::Symlink)], false);
    rig.workspace_read("shadow", PANEL_FILE, found(panel_json(reference)));
    rig.panels.close(&rig.space, "shadow", rig.now).unwrap();
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    assert_eq!(rig.workspace_reads("shadow"), [PANEL_FILE]);
    rig.workspace_read("shadow", PANEL_FILE, PanelRead::Missing);
    assert!(rig.panels.plugin_panels(&rig.space).is_empty());
    rig.request_read("shadow");
    rig.listing(&[], true); // no directory evidence, even after Missing without record removal
    rig.workspace_read("shadow", PANEL_FILE, found(panel_json(reference)));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.listing(&[("shadow", EntryKind::Directory)], true);
    assert_eq!(rig.workspace_reads("shadow"), [PANEL_FILE]);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.workspace_read("shadow", PANEL_FILE, found(panel_json(reference)));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        applied(false)
    );
}

#[test]
fn s1_initial_load() {
    let mut rig = Rig::new();
    let assert_unloaded = |rig: &mut Rig| {
        let (reports, turn) = rig
            .selection
            .reconcile(&rig.space, &rig.panels, &rig.scheduler);
        assert!(reports.is_empty());
        assert!(matches!(turn, Err(NotLoaded)));
    };
    assert_unloaded(&mut rig);
    rig.scheduler.trust_changed(invalid_trust(), NOW, 0);
    rig.lock(Ok(None));
    assert_unloaded(&mut rig); // listing has not run
    rig.panels
        .apply_listing(&rig.space, Err(StoreError::InvalidPath), NOW);
    assert_unloaded(&mut rig);
    rig.listing(&[("pending", EntryKind::Directory)], true);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );

    let mut rig = Rig::new();
    rig.listing(&[], true);
    rig.scheduler.trust_changed(invalid_trust(), NOW, 0);
    assert_unloaded(&mut rig); // lock is unread
    rig.scheduler
        .space_file_changed(&rig.space, SpaceFile::Lock);
    rig.lock(Ok(None)); // superseded
    assert_unloaded(&mut rig);
    rig.lock(Err(StoreError::InvalidPath)); // unusable, but accepted
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );

    let mut rig = Rig::new();
    rig.panels.apply_listing(&rig.space, Ok(None), NOW);
    rig.lock(Ok(None));
    assert_unloaded(&mut rig); // the startup trust placeholder isn't an outcome
    rig.scheduler
        .trust_changed(HostTrustSnapshot::missing(), NOW, 0);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
}

fn parsed(text: &str) -> NonNullSelectionValue {
    non_null(serde_json::from_str(text).unwrap())
}

#[test]
fn s1_canonical_values() {
    let first = parsed(r#"{ "y": [{"z": 1, "x": 2}, 3], "a": 4 }"#);
    let second = parsed(r#"{"a":4,"y":[{"x":2,"z":1},3]}"#);
    assert_eq!(first, second);
    assert_eq!(first.canonical(), r#"{"a":4,"y":[{"x":2,"z":1},3]}"#);
    assert_ne!(first, parsed(r#"{"a":4,"y":[3,{"x":2,"z":1}]}"#));
    assert_eq!(parsed("1.00"), parsed("1e0"));
    assert_eq!(parsed("1e0").canonical(), "1.0");
    assert_ne!(parsed("1e0"), parsed("1"));
    assert_eq!(parsed("-0"), parsed("-0.0"));
    assert_eq!(parsed("-0").canonical(), "-0.0");
    assert_ne!(parsed("-0"), parsed("0"));
    assert_ne!(parsed("-0"), parsed("0.0"));
    assert_eq!(
        parsed("18446744073709551615").json().as_u64(),
        Some(u64::MAX)
    );
    assert_eq!(
        parsed("-9223372036854775808").json().as_i64(),
        Some(i64::MIN)
    );
    assert_eq!(
        parsed("18446744073709551616"),
        parsed("18446744073709551617")
    );
    assert_eq!(parsed("1e-999"), parsed("0.0"));
    assert!(serde_json::from_str::<Value>("1e999").is_err());

    let mut rig = Rig::ready(
        vec![single(json!({"type": "object"}))],
        &[("p", "example@1/list")],
    );
    let mut turn = rig.turn();
    assert_eq!(
        turn.apply(CLIENT, "picked", SelectionOperation::Gesture(Some(first))),
        applied(true)
    );
    assert_eq!(
        turn.apply(
            CLIENT,
            "picked",
            SelectionOperation::Cleared { expected: second }
        ),
        applied(true)
    );
}

fn pair_plugin(schema: Value) -> LoadedPlugin {
    pair_plugin_at('b', schema)
}

fn pair_plugin_at(hash: char, schema: Value) -> LoadedPlugin {
    installed(
        "pair",
        hash,
        &[
            ("issue", setter("selected_issue", schema)),
            ("pr", setter("selected_pr", json!({"type": "number"}))),
            (
                "lens",
                kind("combine/log@1", json!({"reads": "unfollowed"})),
            ),
        ],
        json!({
            "issue": panel("pair@1/issue"),
            "pr": panel("pair@1/pr"),
            "lens": { "title": "Lens", "loader": "l.js", "kind": "pair@1/lens",
                "reads": ["pair@1/pr", "pair@1/issue"] }
        }),
    )
}

fn pair_rig(schema: Value) -> Rig {
    Rig::ready(
        vec![pair_plugin(schema)],
        &[
            ("issue", "pair@1/issue"),
            ("pr", "pair@1/pr"),
            ("lens", "pair@1/lens"),
        ],
    )
}

#[test]
fn s1_validate_arrivals() {
    let mut rig = pair_rig(json!({"type": "string", "pattern": "^a"}));
    let revision = rig.revision("lens");
    let mut turn = rig.turn();
    for (at, (fits, too_big)) in [
        (
            format!("a{}", "x".repeat(4093)),
            format!("a{}", "x".repeat(4094)),
        ),
        (
            format!("ax{}", "é".repeat(2046)),
            format!("axy{}", "é".repeat(2046)),
        ),
        (
            format!("ax{}", "\n".repeat(2046)),
            format!("axy{}", "\n".repeat(2046)),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            turn.apply(CLIENT, "selected_issue", gesture(json!(fits))),
            applied(true)
        );
        assert_eq!(
            turn.apply(CLIENT, "selected_pr", gesture(json!(1.0))),
            applied(at == 0)
        );
        let before = turn.view(CLIENT, "lens", revision).unwrap();
        assert_eq!(before.last.as_deref(), Some("selected_pr"));
        assert_eq!(before.values["selected_issue"].canonical().len(), 4096);
        assert_eq!(
            turn.apply(CLIENT, "selected_issue", gesture(json!(too_big))),
            SelectionOutcome::Refused(SelectionRefusal::TooLarge {
                bytes: 4097,
                limit: 4096
            })
        );
        for value in [json!(7), json!("wrong pattern")] {
            assert!(matches!(
                turn.apply(CLIENT, "selected_issue", gesture(value)),
                SelectionOutcome::Refused(SelectionRefusal::InvalidSchema(_))
            ));
        }
        assert_eq!(turn.view(CLIENT, "lens", revision).unwrap(), before);
    }

    let mut rig = pair_rig(json!({"type": "array"}));
    let revision = rig.revision("lens");
    let mut turn = rig.turn();
    let padding = "x".repeat(4088);
    let raw = format!(r#" [ 1.000e0 , "{padding}" ] "#);
    assert!(raw.len() > 4096);
    let fits = parsed(&raw);
    assert_eq!(fits.canonical(), format!(r#"[1.0,"{padding}"]"#));
    assert_eq!(
        turn.apply(
            CLIENT,
            "selected_issue",
            SelectionOperation::Gesture(Some(fits))
        ),
        applied(true)
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", gesture(json!(1))),
        applied(true)
    );
    let before = turn.view(CLIENT, "lens", revision).unwrap();
    let too_big = parsed(&format!(r#" [ -0 , "{padding}" ] "#));
    assert_eq!(
        turn.apply(
            CLIENT,
            "selected_issue",
            SelectionOperation::Gesture(Some(too_big))
        ),
        SelectionOutcome::Refused(SelectionRefusal::TooLarge {
            bytes: 4097,
            limit: 4096
        })
    );
    assert_eq!(turn.view(CLIENT, "lens", revision).unwrap(), before);
}

#[test]
fn s1_gestures_and_clears() {
    let mut rig = pair_rig(json!({"type": "string"}));
    let revision = rig.revision("lens");
    let mut turn = rig.turn();
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", restore(json!("one"))),
        applied(true)
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", restore(json!(1))),
        applied(true)
    );
    let view = turn.view(CLIENT, "lens", revision).unwrap();
    assert_eq!(view.follows, ["selected_pr", "selected_issue"]);
    assert_eq!(view.values.len(), 2);
    assert_eq!(view.last, None);
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", restore(json!("two"))),
        SelectionOutcome::IgnoredOccupied
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", gesture(json!("one"))),
        applied(false)
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", gesture(json!(1))),
        applied(false)
    );
    assert_eq!(
        turn.view(CLIENT, "lens", revision).unwrap().last.as_deref(),
        Some("selected_pr")
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", gesture(json!("one"))),
        applied(false)
    );
    assert_eq!(
        turn.view(CLIENT, "lens", revision).unwrap().last.as_deref(),
        Some("selected_issue")
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", gesture(json!(1.0))),
        applied(true)
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", cleared(json!(1))),
        SelectionOutcome::IgnoredStale
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", gesture(Value::Null)),
        applied(true)
    );
    let view = turn.view(CLIENT, "lens", revision).unwrap();
    assert_eq!(view.last.as_deref(), Some("selected_issue"));
    assert!(!view.values.contains_key("selected_pr"));
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", cleared(json!(1.0))),
        SelectionOutcome::IgnoredEmpty
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_pr", gesture(Value::Null)),
        applied(false)
    );
    assert_eq!(
        turn.apply(CLIENT, "unfollowed", gesture(Value::Null)),
        no_setter()
    );
}

#[test]
fn s1_live_bindings() {
    let plugin = installed(
        "example",
        'a',
        &[(
            "list",
            kind(
                "combine/log@1",
                json!({
                    "sets": "picked", "value": "/message", "schema": {"type": "string"}, "reads": "picked"
                }),
            ),
        )],
        json!({
            "list": panel("example@1/list"),
            "event": { "title": "Event", "loader": "l.js", "kind": "example@1/list",
                "refresh": {"on_event": [{"topic": "terminal.*"}]} },
            "legacy": { "title": "Legacy", "loader": "l.js", "produces": "combine/log@1" }
        }),
    );
    let mut rig = Rig::ready(
        vec![plugin],
        &[
            ("list", "example@1/list"),
            ("event", "example@1/event"),
            ("legacy", "example@1/legacy"),
            ("events", "combine@1/events"),
        ],
    );
    rig.scheduler
        .apply_space_file(&rig.space, SpaceFile::Settings, Ok(None), NOW, 0);
    let entries = rig.panels.plugin_panels(&rig.space);
    rig.scheduler.set_panels(&rig.space, entries, NOW, 0);
    let statuses = rig.scheduler.statuses(&rig.space, NOW);
    assert!(
        !statuses
            .iter()
            .find(|status| status.panel == "list")
            .unwrap()
            .trust
            .as_ref()
            .unwrap()
            .approved
    );
    assert!(rig
        .panels
        .get(&rig.space, "list")
        .unwrap()
        .0
        .file
        .placement
        .is_none());
    let list = rig.revision("list");
    let event = rig.revision("event");
    let legacy = rig.revision("legacy");
    let events = rig.revision("events");
    let mut turn = rig.turn();
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(json!("live"))),
        applied(true)
    );
    assert_eq!(turn.view(CLIENT, "list", list).unwrap().follows, ["picked"]);
    for (id, revision) in [("event", event), ("legacy", legacy), ("events", events)] {
        assert_eq!(
            turn.view(CLIENT, id, revision),
            Ok(SelectionView::default())
        );
    }
    rig.panels.close(&rig.space, "list", NOW).unwrap();
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "picked", gesture(json!("OnEvent still sets"))),
        applied(true)
    );
}

#[test]
fn s1_space_agreement() {
    let schema = json!({"type": "object", "properties": {"x": {"type": "string"}}});
    let first = single(schema.clone());
    let second = installed(
        "second",
        'b',
        &[("list", setter("picked", schema))],
        json!({"list": panel("second@1/list")}),
    );
    let third = installed(
        "third",
        'c',
        &[
            ("other", setter("picked", json!({"type": "string"}))),
            ("lens", kind("combine/log@1", json!({}))),
        ],
        json!({"lens": { "title": "Lens", "loader": "l.js", "kind": "third@1/lens",
        "reads": ["second@1/list", "third@1/other"] }}),
    );
    let mut rig = Rig::ready(
        vec![first, second, third],
        &[("first", "example@1/list"), ("second", "second@1/list")],
    );
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "picked", gesture(json!({"x": "keep"}))),
        applied(true)
    );
    rig.panels.close(&rig.space, "first", NOW).unwrap();
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "picked", gesture(json!({"x": "keep"}))),
        applied(false)
    );

    rig.listing(
        &[
            ("first", EntryKind::Directory),
            ("second", EntryKind::Directory),
            ("lens", EntryKind::Directory),
        ],
        false,
    );
    rig.workspace_read("lens", PANEL_FILE, found(panel_json("third@1/lens")));
    let lens = rig.revision("lens");
    let (reports, mut turn) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].reason, ClearReason::AgreementLost);
    assert_eq!(turn.view(CLIENT, "lens", lens).unwrap().follows, ["picked"]);
    let refusal = SelectionRefusal::Disagrees {
        key: "picked".to_owned(),
    };
    assert_eq!(
        refusal.to_string(),
        "the space already has a kind that sets picked with another schema"
    );
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(json!({}))),
        SelectionOutcome::Refused(refusal)
    );
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(Value::Null)),
        applied(false)
    );
    assert_eq!(
        turn.apply(CLIENT, "picked", cleared(json!({"x": "keep"}))),
        SelectionOutcome::IgnoredEmpty
    );

    rig.panels.close(&rig.space, "second", NOW).unwrap();
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.panels.reopen(&rig.space, "second", NOW).unwrap();
    rig.workspace_read("second", PANEL_FILE, found(panel_json("second@1/list")));
    assert!(matches!(
        rig.turn().apply(CLIENT, "picked", gesture(json!({}))),
        SelectionOutcome::Refused(SelectionRefusal::Disagrees { .. })
    ));
    rig.panels.close(&rig.space, "lens", NOW).unwrap();
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!({}))),
        applied(true)
    );
}

#[test]
fn s1_automatic_clears() {
    let other = ConnectionId(8);
    let conflict = installed(
        "conflict",
        'd',
        &[
            (
                "number",
                setter("selected_issue", json!({"type": "number"})),
            ),
            ("lens", kind("combine/log@1", json!({}))),
        ],
        json!({"lens": { "title": "Lens", "loader": "l.js", "kind": "conflict@1/lens",
            "reads": ["conflict@1/number"] }}),
    );
    for reason in [
        ClearReason::LastSetterLost,
        ClearReason::AgreementLost,
        ClearReason::AgreedSchemaChanged,
    ] {
        let mut rig = pair_rig(json!({"type": "string"}));
        if reason == ClearReason::AgreementLost {
            rig.trust(vec![
                pair_plugin(json!({"type": "string"})),
                conflict.clone(),
            ]);
        }
        let lens = rig.revision("lens");
        let mut turn = rig.turn();
        for (connection, key, value) in [
            (other, "selected_issue", json!("other")),
            (CLIENT, "selected_pr", json!(2)),
            (other, "selected_pr", json!(8)),
            (CLIENT, "selected_issue", json!("first")),
        ] {
            assert_eq!(turn.apply(connection, key, gesture(value)), applied(true));
        }
        assert_eq!(
            turn.view(CLIENT, "lens", lens).unwrap().last.as_deref(),
            Some("selected_issue")
        );
        assert_eq!(
            turn.view(other, "lens", lens).unwrap().last.as_deref(),
            Some("selected_pr")
        );

        match reason {
            ClearReason::LastSetterLost => {
                rig.panels.close(&rig.space, "issue", NOW).unwrap();
            }
            ClearReason::AgreementLost => {
                rig.listing(&[("clash", EntryKind::Directory)], true);
                assert_eq!(rig.workspace_reads("clash"), [PANEL_FILE]);
                rig.workspace_read("clash", PANEL_FILE, found(panel_json("conflict@1/lens")));
            }
            ClearReason::AgreedSchemaChanged => {
                rig.trust(vec![pair_plugin_at('e', json!({"type": "boolean"}))])
            }
        }
        let (reports, turn) = rig.reconcile();
        assert_eq!(
            reports,
            [
                AutomaticClear {
                    connection: CLIENT,
                    space: SpaceId("/work/project".to_owned()),
                    key: "selected_issue".to_owned(),
                    previous_value: non_null(json!("first")),
                    previous_ref_key: None,
                    reason,
                },
                AutomaticClear {
                    connection: other,
                    space: SpaceId("/work/project".to_owned()),
                    key: "selected_issue".to_owned(),
                    previous_value: non_null(json!("other")),
                    previous_ref_key: None,
                    reason,
                },
            ]
        );
        for (connection, pr) in [(CLIENT, 2), (other, 8)] {
            let view = turn.view(connection, "lens", lens).unwrap();
            assert_eq!(view.last.as_deref(), Some("selected_pr"));
            assert_eq!(
                view.values,
                BTreeMap::from([("selected_pr".to_owned(), non_null(json!(pr)))])
            );
        }
        rig.turn(); // no duplicate reports
    }
}

#[test]
fn s1_inventory_authority() {
    let mut rig = Rig::ready(
        vec![single(json!({"type": "string"}))],
        &[("list", "example@1/list")],
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(true)
    );
    rig.panels
        .apply_listing(&rig.space, Err(StoreError::InvalidPath), NOW);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(false)
    );
    rig.listing(&[], true);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(false)
    );
    rig.workspace_read(
        "list",
        PANEL_FILE,
        PanelRead::Failed("not readable".to_owned()),
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(false)
    );

    let names: Vec<_> = (0..=MAX_PANELS)
        .map(|at| format!("folder-{at:03}"))
        .collect();
    let dirs: Vec<_> = names
        .iter()
        .map(|id| (id.as_str(), EntryKind::Directory))
        .collect();
    rig.listing(&dirs, false);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(false)
    );
    rig.panels.apply_listing(&rig.space, Ok(None), NOW);
    assert_eq!(rig.panels.plugin_panels(&rig.space).len(), 1);
    let (reports, mut turn) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.turn();
}

#[test]
fn s1_directory_return_after_omission() {
    let plugin = single(json!({"type": "string"}));
    let reference = "example@1/list";
    for saw_symlink in [false, true] {
        let mut rig = Rig::ready(vec![plugin.clone()], &[("list", reference)]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
            applied(true)
        );
        if saw_symlink {
            rig.listing(&[("list", EntryKind::Symlink)], true);
            assert_eq!(rig.reconcile().0[0].reason, ClearReason::LastSetterLost);
        }
        rig.listing(&[], false);
        let (reports, _) = rig.reconcile();
        assert_eq!(reports.len(), usize::from(!saw_symlink));
        if saw_symlink {
            // The symlink dropped the record, so there is nothing to read again.
            assert!(rig.workspace_reads("list").is_empty());
        } else {
            assert_eq!(rig.workspace_reads("list"), [PANEL_FILE]);
            rig.workspace_read("list", PANEL_FILE, PanelRead::TooLarge { size: 70_000 });
            assert_eq!(rig.panels.plugin_panels(&rig.space).len(), 1);
        }

        rig.trust(vec![unavailable(plugin.clone())]);
        rig.listing(&[("list", EntryKind::Directory)], false);
        assert_eq!(
            rig.workspace_reads("list"),
            [PANEL_FILE],
            "a directory back after its panel left selection needs a new panel.json read"
        );
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
            no_setter()
        );
        rig.workspace_read("list", PANEL_FILE, found(panel_json(reference)));
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
            no_setter()
        );
        rig.trust(vec![plugin.clone()]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
            applied(false)
        );
    }
}

#[test]
fn s1_directory_return_with_content_read_pending() {
    let reference = "example@1/list";
    let mut rig = Rig::ready(
        vec![single(json!({"type": "string"}))],
        &[("list", reference)],
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("old"))),
        applied(true)
    );
    rig.listing(&[], false);
    assert_eq!(rig.reconcile().0[0].reason, ClearReason::LastSetterLost);
    assert_eq!(rig.workspace_reads("list"), [PANEL_FILE]);
    rig.workspace_read(
        "list",
        PANEL_FILE,
        found(json!({"version": 1, "renderer": "markdown"})),
    );
    assert_eq!(rig.workspace_reads("list"), ["content.md"]);

    rig.listing(&[("list", EntryKind::Directory)], false);
    assert_eq!(rig.workspace_reads("list"), [PANEL_FILE]);
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.workspace_read("list", "content.md", found_bytes(b"static"));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.workspace_read("list", PANEL_FILE, found(panel_json(reference)));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        applied(false)
    );
}

#[test]
fn s1_wire_trim_is_not_inventory_loss() {
    let mut rig = Rig::ready(
        vec![single(json!({"type": "string"}))],
        &[("list", "example@1/list")],
    );
    let revision = rig.revision("list");
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
        applied(true)
    );
    rig.scratch_ready();
    let mut list = rig.panels.list(&rig.space).unwrap();
    // Put frame pressure on the projection without introducing unrelated inventory changes.
    list.skipped = (0..256)
        .map(|at| SkippedPanel {
            panel: format!("z{at:03}"),
            reason: "\u{1}".repeat(MAX_FRAME_LEN as usize / (6 * 256) + 1),
        })
        .collect();
    let projected = panels_message(None, &rig.space, list, &BTreeMap::new());
    assert!(
        projected.panels.is_empty(),
        "the wire projection should have trimmed the setter"
    );
    assert!(projected
        .skipped
        .iter()
        .any(|skipped| skipped.panel == "list" && skipped.reason == TRIMMED_REASON));
    let mut turn = rig.turn();
    assert_eq!(
        turn.view(CLIENT, "list", revision),
        Ok(SelectionView::default())
    );
    assert_eq!(
        turn.apply(CLIENT, "picked", gesture(json!("held"))),
        applied(false)
    );
}

fn plugin_body(reference: &str) -> PanelBody {
    PanelBody::Plugin(PluginPanelFile {
        reference: PluginRef::parse(reference).unwrap(),
        params: BTreeMap::new(),
    })
}

#[test]
fn s1_inventory_read_outcomes() {
    let reference = "example@1/list";
    let mut rig = Rig::ready(vec![single(json!({"type": "string"}))], &[]);
    rig.scratch_ready();
    let (revision, ticket, saved) =
        rig.create("list", Lifetime::Persistent, plugin_body(reference));
    assert_eq!(
        rig.panels.create_landing(&rig.space, "list", revision),
        CreateLanding::Writing
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.panels.apply_saved(ticket, saved, NOW);
    assert_eq!(
        rig.panels.create_landing(&rig.space, "list", revision),
        CreateLanding::Landed
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
        applied(true)
    );

    for reply in [
        PanelRead::Failed("disk".to_owned()),
        found_bytes(b"{"),
        PanelRead::TooLarge { size: 70_000 },
    ] {
        rig.request_read("list");
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
            applied(false)
        );
        rig.workspace_read("list", PANEL_FILE, reply);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
            applied(false)
        );
    }
    rig.request_read("list");
    rig.workspace_read(
        "list",
        PANEL_FILE,
        found(json!({"version":1, "renderer":"markdown"})),
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
        applied(false)
    );
    rig.workspace_read("list", "content.md", found_bytes(b"static"));
    assert_eq!(rig.reconcile().0[0].reason, ClearReason::LastSetterLost);
    rig.request_read("list");
    rig.workspace_read("list", PANEL_FILE, found(panel_json(reference)));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
        applied(true)
    );
    rig.request_read("list");
    rig.workspace_read("list", PANEL_FILE, PanelRead::Missing);
    assert_eq!(rig.reconcile().0[0].reason, ClearReason::LastSetterLost);

    let (revision, ticket, _) = rig.create("other", Lifetime::Persistent, plugin_body(reference));
    rig.panels.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: PANEL_FILE },
        },
        rig.now,
    );
    assert_eq!(
        rig.panels.create_landing(&rig.space, "other", revision),
        CreateLanding::Lost
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        no_setter()
    );
    rig.workspace_read("other", PANEL_FILE, found(panel_json(reference)));
    assert_eq!(
        rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
        applied(false)
    );
}

#[test]
fn s1_delete_outcomes() {
    let plugin = single(json!({"type": "string"}));
    let reference = "example@1/list";
    for saw_symlink in [false, true] {
        for end in [
            SaveEnd::Done,
            SaveEnd::Failed {
                file: PANEL_FILE,
                error: StoreError::InvalidPath,
            },
        ] {
            let mut rig = Rig::ready(vec![plugin.clone()], &[("list", reference)]);
            let revision = rig.revision("list");
            let holders = [(CLIENT, "first"), (ConnectionId(3), "second")];
            for (connection, value) in holders {
                assert_eq!(
                    rig.turn()
                        .apply(connection, "picked", gesture(json!(value))),
                    applied(true)
                );
            }
            let ticket = rig.remove("list");
            if saw_symlink {
                rig.listing(&[("list", EntryKind::Symlink)], true);
            } else {
                rig.listing(&[], false);
            }
            let mut turn = rig.turn(); // a provisional remove doesn't clear either holder
            assert_eq!(
                turn.view(CLIENT, "list", revision),
                Err(SelectionViewError::NotVisible)
            );
            for (connection, value) in holders {
                assert_eq!(
                    turn.apply(connection, "picked", gesture(json!(value))),
                    applied(false)
                );
            }
            rig.panels.apply_deleted(
                ticket,
                SaveReport {
                    end,
                    written: Vec::new(),
                },
                NOW,
            );
            let (reports, mut turn) = rig.reconcile();
            assert_eq!(reports.len(), holders.len());
            for (report, (connection, value)) in reports.iter().zip(holders) {
                assert_eq!(report.connection, connection);
                assert_eq!(report.previous_value, non_null(json!(value)));
                assert_eq!(report.reason, ClearReason::LastSetterLost);
            }
            assert_eq!(
                turn.apply(CLIENT, "picked", gesture(Value::Null)),
                no_setter()
            );
            rig.turn();
        }
    }

    for symlink_during_delete in [false, true] {
        let mut rig = Rig::ready(vec![plugin.clone()], &[("list", reference)]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
            applied(true)
        );
        let ticket = rig.remove("list");
        if symlink_during_delete {
            rig.listing(&[("list", EntryKind::Symlink)], true);
            assert_eq!(
                rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
                applied(false)
            );
            rig.listing(&[("list", EntryKind::Directory)], true);
        } else {
            rig.listing(&[], false);
        }
        rig.trust(vec![unavailable(plugin.clone())]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
            applied(false)
        );
        rig.panels.apply_deleted(
            ticket,
            SaveReport {
                end: SaveEnd::Conflict { file: PANEL_FILE },
                written: Vec::new(),
            },
            NOW,
        );
        let (reports, mut turn) = rig.reconcile();
        if symlink_during_delete {
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
            assert_eq!(
                turn.apply(CLIENT, "picked", gesture(Value::Null)),
                no_setter()
            );
            rig.workspace_read("list", PANEL_FILE, found(panel_json(reference)));
            assert_eq!(
                rig.turn().apply(CLIENT, "picked", gesture(Value::Null)),
                no_setter()
            );
            rig.trust(vec![plugin.clone()]);
            assert_eq!(
                rig.turn().apply(CLIENT, "picked", gesture(json!("held"))),
                applied(true)
            );
        } else {
            assert!(reports.is_empty());
            assert_eq!(
                turn.apply(CLIENT, "picked", gesture(json!("held"))),
                applied(false)
            );
            rig.workspace_read("list", PANEL_FILE, PanelRead::Missing);
            assert_eq!(rig.reconcile().0[0].reason, ClearReason::LastSetterLost);
        }
    }
}

#[test]
fn s1_fact_ownership() {
    let strings = json!({"type": "string"});
    let dep = installed(
        "dep",
        'a',
        &[
            ("fill", setter("filled", strings.clone())),
            ("a", setter("a", strings.clone())),
            ("b", setter("b", strings)),
        ],
        json!({"list": panel("dep@1/fill")}),
    );
    let reader = |hash, fill: &str, reads: &[&str]| {
        installed(
            "reader",
            hash,
            &[],
            json!({"lens": {"title": "Lens", "loader": "l.js", "kind": fill, "reads": reads}}),
        )
    };
    let before = reader('b', "dep@1/fill", &["dep@1/a", "dep@1/b"]);
    let after = reader('c', "dep@1/new", &["dep@1/b", "missing@1/kind", "dep@1/a"]);
    let mut rig = Rig::ready(vec![dep.clone(), before], &[("lens", "reader@1/lens")]);
    let revision = rig.revision("lens");
    let mut turn = rig.turn();
    assert_eq!(
        turn.view(CLIENT, "lens", revision).unwrap().follows,
        ["a", "b"]
    );
    assert_eq!(
        turn.apply(CLIENT, "filled", gesture(json!("old"))),
        applied(true)
    );
    rig.trust(vec![unavailable(dep.clone()), after.clone()]);
    let (reports, turn) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].key, "filled");
    assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
    assert_eq!(
        turn.view(CLIENT, "lens", revision).unwrap().follows,
        ["b", "a"]
    );

    let replaced = reader('d', "dep@1/new", &["dep@1/new", "dep@1/a"]);
    rig.trust(vec![unavailable(dep.clone()), replaced.clone()]);
    assert_eq!(
        rig.turn().view(CLIENT, "lens", revision).unwrap().follows,
        ["a"]
    );
    rig.trust(vec![dep, unavailable(replaced)]);
    rig.request_read("lens");
    let view = rig
        .panels
        .update(
            &rig.space,
            "lens",
            PanelUpdate {
                title: Some(Some("Retitled".to_owned())),
                content: None,
            },
            rig.now,
            0,
            &mut rig.ids,
        )
        .unwrap();
    let updated = view.revision;
    let turn = rig.turn();
    assert_eq!(
        turn.view(CLIENT, "lens", revision),
        Err(SelectionViewError::StaleRevision { current: updated })
    );
    assert_eq!(turn.view(CLIENT, "lens", updated).unwrap().follows, ["a"]);
    rig.workspace_read("lens", PANEL_FILE, found(panel_json("other@1/lens"))); // stale reply
    assert_eq!(
        rig.turn().view(CLIENT, "lens", updated).unwrap().follows,
        ["a"]
    );
    let (ticket, written) = rig
        .panels
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
            PanelEffect::Save { ticket, files, .. } => Some((
                ticket,
                files
                    .into_iter()
                    .map(|file| (file.file, hash_of(&file.bytes)))
                    .collect(),
            )),
            _ => None,
        })
        .unwrap();
    rig.panels.apply_saved(
        ticket,
        SaveReport {
            written,
            end: SaveEnd::Done,
        },
        rig.now,
    );
    rig.workspace_read("lens", PANEL_FILE, found(panel_json("other@1/lens"))); // replacement
    let revision = rig.revision("lens");
    assert_eq!(
        rig.turn().view(CLIENT, "lens", revision),
        Ok(SelectionView::default())
    );
}

#[test]
fn s1_current_panel_view() {
    let mut rig = pair_rig(json!({"type": "string"}));
    let revision = rig.revision("lens");
    let pr = rig.revision("pr");
    {
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "selected_issue", gesture(json!("one"))),
            applied(true)
        );
        assert_eq!(
            turn.apply(CLIENT, "selected_pr", gesture(json!(1))),
            applied(true)
        );
        assert_eq!(turn.view(CLIENT, "pr", pr), Ok(SelectionView::default()));
    }
    rig.request_read("lens");
    let before = rig.turn().view(CLIENT, "lens", revision).unwrap();
    rig.workspace_read("lens", PANEL_FILE, PanelRead::Failed("failed".to_owned()));
    assert_eq!(rig.turn().view(CLIENT, "lens", revision), Ok(before));
    rig.panels.close(&rig.space, "pr", NOW).unwrap();
    let (reports, turn) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    let view = turn.view(CLIENT, "lens", revision).unwrap();
    assert_eq!(view.follows, ["selected_pr", "selected_issue"]);
    assert_eq!(view.last.as_deref(), Some("selected_issue"));
}

#[test]
fn s1_resolver_last_good() {
    let loaded = pair_plugin(json!({"type": "string"}));
    let mut rig = pair_rig(json!({"type": "string"}));
    let revision = rig.revision("lens");
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(json!("old"))),
        applied(true)
    );
    let restored = ConnectionId(3);
    for (at, reply) in [
        Err(StoreError::Unavailable("disk".to_owned())),
        Ok(Some(stored(b"{"))),
        Err(StoreError::TooLarge {
            size: 70_000,
            read_only: false,
        }),
    ]
    .into_iter()
    .enumerate()
    {
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(None)); // superseded
        assert_eq!(
            rig.turn()
                .apply(CLIENT, "selected_issue", gesture(json!("old"))),
            applied(false)
        );
        rig.lock(reply);
        let mut turn = rig.turn();
        let restore_outcome = if at == 0 {
            applied(true)
        } else {
            SelectionOutcome::IgnoredOccupied
        };
        assert_eq!(
            turn.apply(restored, "selected_issue", restore(json!("restored"))),
            restore_outcome
        );
        assert_eq!(turn.view(restored, "lens", revision).unwrap().last, None);
        assert_eq!(
            turn.view(CLIENT, "lens", revision).unwrap().values["selected_issue"],
            non_null(json!("old"))
        );
    }
    rig.lock(Ok(None));
    rig.scheduler.trust_changed(invalid_trust(), NOW, 0);
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(json!("old"))),
        applied(false)
    );
    rig.trust(vec![unavailable(loaded.clone())]);
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(json!("old"))),
        applied(false)
    );
    let mut unindexed = loaded;
    let approved = Arc::make_mut(unindexed.approved.as_mut().unwrap());
    approved
        .kinds
        .insert("issue".to_owned(), Arc::from(&b"{"[..]));
    unindexed.install.hash = "c".repeat(64);
    approved.hash.clone_from(&unindexed.install.hash);
    rig.trust(vec![unindexed]);
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(json!("old"))),
        applied(false)
    );
    rig.scheduler
        .trust_changed(HostTrustSnapshot::missing(), NOW, 0);
    let (reports, mut turn) = rig.reconcile();
    assert_eq!(reports.len(), 2);
    assert!(reports
        .iter()
        .all(|report| report.reason == ClearReason::LastSetterLost));
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", gesture(Value::Null)),
        no_setter()
    );
}

#[test]
fn s1_independent_exclusions_without_usable_lock() {
    let text = json!({"type": "string"});
    let dep = installed(
        "dep",
        'a',
        &[
            ("owner", setter("owned", text.clone())),
            ("steady", setter("kept", text.clone())),
            (
                "fill",
                kind(
                    "combine/log@1",
                    json!({
                        "sets": "filled", "value": "/message", "schema": text, "reads": "shared"
                    }),
                ),
            ),
            ("read", setter("shared", text.clone())),
        ],
        json!({
            "owner": { "title": "Owner", "loader": "l.js", "kind": "dep@1/owner",
                "reads": ["other@1/steady"] },
            "steady": panel("dep@1/steady"),
        }),
    );
    let other = installed(
        "other",
        'b',
        &[
            ("shared", setter("shared", text)),
            ("steady", setter("steady", json!({"type":"number"}))),
        ],
        json!({
            "default": panel("dep@1/fill"),
            "shared": panel("other@1/shared"),
            "reader": { "title": "Reader", "loader": "l.js", "kind": "other@1/steady",
                "reads": ["dep@1/read", "other@1/steady"] },
        }),
    );
    let edited = |hash: char, edit: fn(&mut ApprovedPlugin)| {
        let mut plugin = dep.clone();
        plugin.install.hash = hash.to_string().repeat(64);
        let approved = Arc::make_mut(plugin.approved.as_mut().unwrap());
        approved.hash.clone_from(&plugin.install.hash);
        edit(approved);
        plugin
    };
    let unindexed = edited('c', |p| {
        for kind in ["fill", "read"] {
            p.kinds.insert(kind.to_owned(), Arc::from(&b"{"[..]));
        }
    });
    let omitted = edited('e', |p| {
        p.manifest.panels.remove("owner");
        p.manifest
            .kinds
            .retain(|kind| !matches!(kind.as_str(), "fill" | "read"));
        p.kinds.remove("fill");
        p.kinds.remove("read");
    });
    let pin = json!({"version": 1, "plugins": {
        "dep": {"release": "1.0.0", "hash": dep.install.hash}
    }});

    for unusable in [false, true] {
        let mut rig = Rig::ready(
            vec![dep.clone(), other.clone()],
            &[
                ("owner", "dep@1/owner"),
                ("kept", "dep@1/steady"),
                ("default", "other@1/default"),
                ("reader", "other@1/reader"),
                ("shared", "other@1/shared"),
            ],
        );
        let owner = rig.revision("owner");
        let default = rig.revision("default");
        let reader = rig.revision("reader");
        for key in ["owned", "filled", "kept", "shared"] {
            assert_eq!(
                rig.turn().apply(CLIENT, key, gesture(json!(key))),
                applied(true)
            );
        }
        rig.trust(vec![unindexed.clone(), other.clone()]);
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "filled", gesture(json!("filled"))),
            applied(false)
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["shared", "steady"]
        );

        rig.trust(vec![dep.clone(), other.clone()]);
        rig.turn();
        rig.lock(Ok(Some(stored(pin.to_string().as_bytes()))));
        rig.turn();
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        if unusable {
            rig.lock(Err(StoreError::InvalidPath));
        }
        rig.trust(vec![unavailable(dep.clone()), other.clone()]);
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "owned", gesture(json!("owned"))),
            applied(false)
        );
        assert_eq!(
            turn.view(CLIENT, "owner", owner).unwrap().follows,
            ["steady"]
        );
        assert_eq!(
            turn.view(CLIENT, "default", default).unwrap().follows,
            ["shared"]
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["shared", "steady"]
        );

        // The owner type and two external kinds are absent from accepted declarations.
        // The old pin neither rules out the remaining declared setter nor authorizes new facts.
        rig.trust(vec![omitted.clone(), other.clone()]);
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(
            reports
                .iter()
                .map(|report| report.key.as_str())
                .collect::<Vec<_>>(),
            ["filled", "owned"]
        );
        assert!(reports
            .iter()
            .all(|report| report.reason == ClearReason::LastSetterLost
                && report.previous_value.json().as_str() == Some(report.key.as_str())));
        assert_eq!(
            turn.view(CLIENT, "owner", owner),
            Ok(SelectionView::default())
        );
        assert_eq!(
            turn.view(CLIENT, "default", default),
            Ok(SelectionView::default())
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["steady"]
        );
        for key in ["kept", "shared"] {
            assert_eq!(turn.apply(CLIENT, key, gesture(json!(key))), applied(false));
        }

        rig.trust(vec![other.clone()]); // now there is no chosen install at all
        let (reports, _) = rig.reconcile();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].key, "kept");
        assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
        assert_eq!(reports[0].previous_value, non_null(json!("kept")));

        rig.trust(vec![dep.clone(), other.clone()]); // recovery while the lock is still unsettled
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "owned", gesture(json!("new"))),
            no_setter()
        );
        assert_eq!(
            turn.apply(CLIENT, "filled", gesture(json!("new"))),
            no_setter()
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["steady"]
        );
        rig.lock(Ok(None));
        let mut turn = rig.turn();
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["shared", "steady"]
        );
        assert_eq!(
            turn.view(CLIENT, "default", default).unwrap().values["shared"],
            non_null(json!("shared"))
        );
        for key in ["owned", "filled", "kept"] {
            assert_eq!(
                turn.apply(CLIENT, key, gesture(Value::Null)),
                applied(false)
            );
        }
    }
}

#[test]
fn s1_new_default_requires_usable_lock() {
    let setter = single(json!({"type": "string"}));
    let dep = installed(
        "dep",
        'd',
        &[(
            "lens",
            kind(
                "combine/log@1",
                json!({
                    "sets": "fill_key", "value": "/message", "schema": {"type": "string"},
                    "reads": "picked"
                }),
            ),
        )],
        json!({"lens": panel("dep@1/lens")}),
    );
    let lens = |hash, declaration| installed("reader", hash, &[], json!({"lens": declaration}));
    let implicit = panel("dep@1/lens");
    let mismatch = json!({"version": 1, "plugins": {
        "dep": {"release": "1.0.0", "hash": "f".repeat(64)}
    }})
    .to_string();
    for on_event in [false, true] {
        let mut original = implicit.clone();
        if on_event {
            original["refresh"] = json!({"on_event": [{"topic": "terminal.*"}]});
        } else {
            original["reads"] = json!(["dep@1/lens"]);
        }
        let mut rig = Rig::ready(
            vec![setter.clone(), dep.clone(), lens('c', original)],
            &[("setter", "example@1/list"), ("lens", "reader@1/lens")],
        );
        let revision = rig.revision("lens");
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "picked", gesture(json!("held"))),
            applied(true)
        );
        let original = turn.view(CLIENT, "lens", revision).unwrap();
        assert_eq!(
            original.follows,
            if on_event { vec![] } else { vec!["fill_key"] }
        );
        assert!(original.values.is_empty());
        assert_eq!(original.last, None);

        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.trust(vec![
            setter.clone(),
            dep.clone(),
            lens('e', implicit.clone()),
        ]);
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "fill_key", gesture(Value::Null)),
            applied(false)
        );
        assert_eq!(
            turn.view(CLIENT, "lens", revision),
            Ok(SelectionView::default()),
            "a held fill must not expose its default key, value or last while the lock is pending"
        );
        rig.lock(Err(StoreError::InvalidPath));
        assert_eq!(
            rig.turn().view(CLIENT, "lens", revision),
            Ok(SelectionView::default())
        );

        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(Some(stored(mismatch.as_bytes()))));
        let mut turn = rig.turn();
        assert_eq!(
            turn.view(CLIENT, "lens", revision),
            Ok(SelectionView::default())
        );
        assert_eq!(
            turn.apply(CLIENT, "fill_key", gesture(Value::Null)),
            no_setter()
        );

        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(None));
        let accepted = SelectionView {
            follows: vec!["picked".to_owned()],
            values: BTreeMap::from([("picked".to_owned(), non_null(json!("held")))]),
            last: Some("picked".to_owned()),
        };
        assert_eq!(
            rig.turn().view(CLIENT, "lens", revision),
            Ok(accepted.clone())
        );
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        assert_eq!(rig.turn().view(CLIENT, "lens", revision), Ok(accepted));
    }
}

#[test]
fn s1_same_revision_authority() {
    let mut rig = pair_rig(json!({"type": "string"}));
    let lens = rig.revision("lens");
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(json!("old"))),
        applied(true)
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "selected_pr", gesture(json!(7))),
        applied(true)
    );
    rig.request_read("issue"); // a pending panel read doesn't block an accepted resolver change
    rig.trust(vec![pair_plugin_at('c', json!({"type": "boolean"}))]);
    assert_eq!(rig.revision("lens"), lens);
    let (reports, mut turn) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].reason, ClearReason::AgreedSchemaChanged);
    assert_eq!(reports[0].previous_value, non_null(json!("old")));
    assert_eq!(
        turn.view(CLIENT, "lens", lens).unwrap().last.as_deref(),
        Some("selected_pr")
    );
    assert!(matches!(
        turn.apply(CLIENT, "selected_issue", gesture(json!("old"))),
        SelectionOutcome::Refused(SelectionRefusal::InvalidSchema(_))
    ));
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", gesture(json!(true))),
        applied(true)
    );
    rig.turn();
}

#[test]
fn s1_accepted_pin_exclusion() {
    for (release, pin_hash) in [("1.1.0", 'a'), ("1.0.0", 'e')] {
        let strings = json!({"type": "string"});
        let mut target = installed(
            "target",
            'a',
            &[
                ("owner", setter("owned", strings.clone())),
                (
                    "fill",
                    kind(
                        "combine/log@1",
                        json!({"sets": "filled", "value": "/message", "schema": strings, "reads": "shared"}),
                    ),
                ),
                ("shared", setter("shared", strings.clone())),
            ],
            json!({"owner": {"title": "Owner", "loader": "l.js", "kind": "target@1/owner",
                "reads": ["other@1/side"]}}),
        );
        let mut host = target.clone();
        host.install.release = Release::parse(release).unwrap();
        host.install.hash = pin_hash.to_string().repeat(64);
        let approved = Arc::make_mut(host.approved.as_mut().unwrap());
        approved.hash.clone_from(&host.install.hash);
        approved.manifest.release = host.install.release;
        target.install.scope = Scope::Project("/work/project".to_owned());
        let independent = |hash, schema| {
            installed(
                "other",
                hash,
                &[
                    ("shared", setter("shared", schema)),
                    ("side", setter("side", json!({"type":"number"}))),
                ],
                json!({
                    "shared": panel("other@1/shared"),
                    "mixed": { "title": "Mixed", "loader": "l.js", "kind": "target@1/fill",
                        "reads": ["other@1/side"] },
                    "default": panel("target@1/fill"),
                    "reader": { "title": "Reader", "loader": "l.js", "kind": "other@1/side",
                        "reads": ["target@1/shared", "other@1/side"] }
                }),
            )
        };
        let other = independent('b', strings);
        let mut rig = Rig::ready(
            vec![host.clone(), target.clone(), other.clone()],
            &[
                ("owner", "target@1/owner"),
                ("mixed", "other@1/mixed"),
                ("default", "other@1/default"),
                ("reader", "other@1/reader"),
                ("shared", "other@1/shared"),
            ],
        );
        let mixed = rig.revision("mixed");
        let owner = rig.revision("owner");
        let default = rig.revision("default");
        let reader = rig.revision("reader");
        for key in ["owned", "filled", "shared"] {
            assert_eq!(
                rig.turn().apply(CLIENT, key, gesture(json!("held"))),
                applied(true)
            );
        }
        let plugin_bytes = |release: &str, hash: char| {
            json!({
            "version": 1, "plugins": {"target": {"release": release, "hash": hash.to_string().repeat(64)}}
        }).to_string()
        };
        let target = unavailable(target);
        let plugins = vec![host.clone(), target.clone(), other];
        rig.trust(plugins.clone());
        rig.lock(Ok(Some(stored(plugin_bytes("1.0.0", 'a').as_bytes())))); // matching accepted pin
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "owned", gesture(json!("held"))),
            applied(false)
        );
        assert_eq!(
            turn.view(CLIENT, "default", default).unwrap().follows,
            ["shared"]
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["shared", "side"]
        );
        assert_eq!(turn.view(CLIENT, "owner", owner).unwrap().follows, ["side"]);

        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        assert_eq!(
            rig.turn().apply(CLIENT, "filled", gesture(json!("held"))),
            applied(false)
        );
        let mismatch = plugin_bytes(release, pin_hash);
        rig.lock(Ok(Some(stored(mismatch.as_bytes()))));
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(
            reports
                .iter()
                .map(|report| report.key.as_str())
                .collect::<Vec<_>>(),
            ["filled", "owned"]
        );
        assert!(reports
            .iter()
            .all(|report| report.reason == ClearReason::LastSetterLost));
        assert_eq!(
            turn.apply(CLIENT, "owned", gesture(Value::Null)),
            no_setter()
        );
        assert_eq!(
            turn.apply(CLIENT, "filled", gesture(Value::Null)),
            no_setter()
        );
        assert_eq!(
            turn.apply(CLIENT, "shared", gesture(json!("held"))),
            applied(false)
        );
        assert_eq!(
            turn.view(CLIENT, "default", default).unwrap().follows,
            Vec::<String>::new()
        );
        assert_eq!(turn.view(CLIENT, "mixed", mixed).unwrap().follows, ["side"]);
        assert_eq!(
            turn.view(CLIENT, "owner", owner),
            Ok(SelectionView::default())
        );
        assert_eq!(
            turn.view(CLIENT, "reader", reader).unwrap().follows,
            ["side"]
        );
        rig.turn();

        let lock = parse_plugin_lock(mismatch.as_bytes()).unwrap();
        let lock = LockInput::Loaded(&lock);
        let mut index = KindIndex::new();
        index.refresh(&plugins);
        let problem = resolve(
            &PluginRef::parse("target@1/owner").unwrap(),
            &rig.space.0,
            &plugins,
            &lock,
        )
        .unwrap_err()
        .1;
        assert_eq!(problem.code, ProblemCode::PluginUnavailable);
        let mixed = resolve(
            &PluginRef::parse("other@1/mixed").unwrap(),
            &rig.space.0,
            &plugins,
            &lock,
        )
        .unwrap();
        let problem =
            resolve_panel_kinds(&mixed, &rig.space.0, &plugins, &lock, &index).unwrap_err();
        assert_eq!(problem.code, ProblemCode::KindMissing);
        assert!(problem.message.contains("files unreadable"));

        rig.trust(vec![
            host,
            target,
            independent('c', json!({"type":"number"})),
        ]);
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].key, "shared");
        assert_eq!(reports[0].reason, ClearReason::AgreedSchemaChanged);
        assert_eq!(
            turn.apply(CLIENT, "shared", gesture(json!(7))),
            applied(true)
        );
    }
}

fn ref_schema() -> Value {
    RecordTypeRegistry::shipped()
        .unwrap()
        .schema(RecordType::Issue)
        .json()
        .pointer("/properties/ref")
        .unwrap()
        .clone()
}

fn ref_kind(record: &str, key: &str) -> Value {
    kind(
        record,
        json!({"sets": key, "value": "/ref", "schema": ref_schema(), "reads": key}),
    )
}

fn issue_ref(id: &str) -> Value {
    json!({"backend": "forge", "site": "code.example", "scope": "org/repo", "id": id})
}

fn event(outcome: SelectionOutcome) -> SelectedEvent {
    let SelectionOutcome::Applied {
        value_changed: true,
        selected: Some(event),
    } = outcome
    else {
        panic!("expected a selected event, got {outcome:?}");
    };
    event
}

fn assert_event(
    event: SelectedEvent,
    topic: &str,
    connection: ConnectionId,
    provenance: Provenance,
    payload: Value,
) {
    assert_eq!(event.topic, topic);
    assert_eq!(event.space.0, "/work/project");
    assert_eq!(
        event.source,
        EventSource::Client {
            connection: connection.0
        }
    );
    assert_eq!(event.provenance, provenance);
    assert_eq!(event.cause, None);
    assert_eq!(event.v, 1);
    assert_eq!(event.payload, payload);
}

#[test]
fn s1_ref_keys_and_selected_events() {
    let mut own = ref_kind("combine/issue@1", "chosen");
    own["record"] = json!({"type": "object"});
    let plugin = installed(
        "forge",
        'f',
        &[
            ("issue", ref_kind("combine/issue@1", "chosen")),
            // Classification comes from the setter, not from the key spelling.
            ("pr", ref_kind("combine/pull_request@1", "selected_issue")),
            ("mixed", ref_kind("combine/pull_request@1", "chosen")),
            (
                "different",
                kind(
                    "combine/issue@1",
                    json!({
                        "sets": "chosen", "value": "/not-ref", "schema": ref_schema()
                    }),
                ),
            ),
            ("own", own),
        ],
        json!({
            "issue": panel("forge@1/issue"), "pr": panel("forge@1/pr"),
            "mixed": panel("forge@1/mixed"), "different": panel("forge@1/different"),
            "own": panel("forge@1/own")
        }),
    );
    let mut rig = Rig::ready(
        vec![plugin],
        &[("issue", "forge@1/issue"), ("pr", "forge@1/pr")],
    );
    let first = issue_ref("1");
    let second = issue_ref("2");
    let mut turn = rig.turn();
    assert_event(
        event(turn.apply(CLIENT, "chosen", gesture(first.clone()))),
        "issue.selected",
        CLIENT,
        Provenance::Gesture,
        json!({"key": "chosen", "value": first}),
    );
    assert_event(
        event(turn.apply(CLIENT, "selected_issue", gesture(second.clone()))),
        "pull_request.selected",
        CLIENT,
        Provenance::Gesture,
        json!({"key": "selected_issue", "value": second}),
    );
    assert_eq!(
        turn.apply(CLIENT, "chosen", gesture(first.clone())),
        applied(false)
    );
    assert_eq!(
        turn.apply(ConnectionId(3), "chosen", restore(first.clone())),
        applied(true)
    );

    for (id, reference) in [
        ("mixed", "forge@1/mixed"),
        ("different", "forge@1/different"),
        ("own", "forge@1/own"),
    ] {
        rig.listing(
            &[
                ("issue", EntryKind::Directory),
                ("pr", EntryKind::Directory),
                (id, EntryKind::Directory),
            ],
            false,
        );
        rig.workspace_read(id, PANEL_FILE, found(panel_json(reference)));
        let mut turn = rig.turn(); // schema agrees despite loss of Ref classification
        assert_eq!(
            turn.apply(CLIENT, "chosen", gesture(Value::Null)),
            applied(true)
        );
        assert_eq!(
            turn.apply(CLIENT, "chosen", restore(first.clone())),
            applied(true)
        );
        rig.panels.close(&rig.space, id, NOW).unwrap();
        assert_event(
            event(rig.turn().apply(CLIENT, "chosen", cleared(first.clone()))),
            "issue.selected",
            CLIENT,
            Provenance::Automatic,
            json!({"key": "chosen", "value": null}),
        );
        assert_eq!(
            rig.turn().apply(CLIENT, "chosen", restore(first.clone())),
            applied(true)
        );
    }
    rig.panels.close(&rig.space, "pr", NOW).unwrap();
    let (reports, _) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].previous_ref_key, Some(RefKey::PullRequest));
    assert_eq!(reports[0].previous_value, non_null(second));
    assert_event(
        reports[0].selected_event().unwrap(),
        "pull_request.selected",
        CLIENT,
        Provenance::Automatic,
        json!({"key": "selected_issue", "value": null}),
    );
    rig.panels.close(&rig.space, "issue", NOW).unwrap();
    let (reports, _) = rig.reconcile();
    assert_eq!(reports.len(), 2);
    for report in reports {
        assert_eq!(report.previous_ref_key, Some(RefKey::Issue));
        assert_eq!(report.previous_value, non_null(first.clone()));
        assert_event(
            report.selected_event().unwrap(),
            "issue.selected",
            report.connection,
            Provenance::Automatic,
            json!({"key": "chosen", "value": null}),
        );
    }
}

#[test]
fn s1_registry_ref_pointer_with_a_different_schema_emits_nothing() {
    let plugin = installed(
        "forge",
        'f',
        &[(
            "issue",
            kind(
                "combine/issue@1",
                json!({
                    "sets": "selected_issue", "value": "/ref", "schema": {"type": "object"}
                }),
            ),
        )],
        json!({"issue": panel("forge@1/issue")}),
    );
    let mut rig = Rig::ready(vec![plugin], &[("issue", "forge@1/issue")]);
    let value = issue_ref("9");
    assert_eq!(
        rig.turn()
            .apply(CLIENT, "selected_issue", gesture(value.clone())),
        applied(true)
    );
    rig.panels.close(&rig.space, "issue", NOW).unwrap();
    let (reports, _) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].previous_value, non_null(value));
    assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
    assert_eq!(reports[0].previous_ref_key, None);
    assert!(reports[0].selected_event().is_none());
}

#[test]
fn s1_clear_from_last_good() {
    let plugin = installed(
        "forge",
        'f',
        &[("issue", ref_kind("combine/issue@1", "chosen"))],
        json!({"issue": panel("forge@1/issue")}),
    );
    let mut rig = Rig::ready(vec![plugin.clone()], &[("issue", "forge@1/issue")]);
    let reference = issue_ref("42");
    let connections = [CLIENT, ConnectionId(3), ConnectionId(4), ConnectionId(5)];
    for connection in connections {
        event(
            rig.turn()
                .apply(connection, "chosen", gesture(reference.clone())),
        );
    }
    rig.scheduler
        .space_file_changed(&rig.space, SpaceFile::Lock);
    rig.panels
        .apply_listing(&rig.space, Err(StoreError::InvalidPath), NOW);
    let mut turn = rig.turn();
    assert_eq!(
        turn.apply(CLIENT, "chosen", cleared(issue_ref("older"))),
        SelectionOutcome::IgnoredStale
    );
    for (connection, op, provenance) in [
        (CLIENT, gesture(Value::Null), Provenance::Gesture),
        (
            ConnectionId(3),
            cleared(reference.clone()),
            Provenance::Automatic,
        ),
    ] {
        assert_event(
            event(turn.apply(connection, "chosen", op)),
            "issue.selected",
            connection,
            provenance,
            json!({"key": "chosen", "value": null}),
        );
    }
    rig.lock(Err(StoreError::InvalidPath));
    rig.scheduler.trust_changed(invalid_trust(), NOW, 0);
    rig.listing(&[], true);
    for (connection, op, provenance) in [
        (ConnectionId(4), gesture(Value::Null), Provenance::Gesture),
        (
            ConnectionId(5),
            cleared(reference.clone()),
            Provenance::Automatic,
        ),
    ] {
        assert_event(
            event(rig.turn().apply(connection, "chosen", op)),
            "issue.selected",
            connection,
            provenance,
            json!({"key": "chosen", "value": null}),
        );
    }
    rig.trust(vec![plugin]);
    rig.lock(Ok(None));
    assert_eq!(
        rig.turn().apply(CLIENT, "chosen", gesture(Value::Null)),
        applied(false)
    );
    assert_eq!(
        rig.turn().apply(CLIENT, "chosen", cleared(reference)),
        SelectionOutcome::IgnoredEmpty
    );
}

#[test]
fn s1_disconnect_isolation() {
    let mut rig = pair_rig(json!({"type": "string"}));
    let other = SpaceId("/work/other".to_owned());
    rig.panels.add_space(&other, NOW);
    rig.scheduler.add_space(&other);
    rig.scheduler
        .apply_space_file(&other, SpaceFile::Lock, Ok(None), NOW, 0);
    rig.panels.apply_listing(
        &other,
        Ok(Some(DirListing {
            entries: vec![ListedEntry {
                name: "issue".to_owned(),
                kind: EntryKind::Directory,
            }],
            truncated: false,
        })),
        NOW,
    );
    rig.panels.apply_read(
        &PanelFolder::Workspace {
            space: other.clone(),
            panel: "issue".to_owned(),
        },
        PANEL_FILE,
        found(panel_json("pair@1/issue")),
        NOW,
        &mut rig.ids,
    );
    for space in [&rig.space, &other] {
        let (reports, turn) = rig.selection.reconcile(space, &rig.panels, &rig.scheduler);
        assert!(reports.is_empty());
        let mut turn = turn.unwrap();
        for connection in [CLIENT, ConnectionId(3)] {
            assert_eq!(
                turn.apply(connection, "selected_issue", gesture(json!("held"))),
                applied(true)
            );
        }
    }
    rig.selection.disconnect(CLIENT);
    rig.panels.close(&rig.space, "issue", NOW).unwrap();
    let (reports, _) = rig.reconcile();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].connection, ConnectionId(3));
    assert_eq!(reports[0].space, rig.space);
    let (reports, turn) = rig.selection.reconcile(&other, &rig.panels, &rig.scheduler);
    assert!(reports.is_empty());
    let mut turn = turn.unwrap();
    assert_eq!(
        turn.apply(ConnectionId(3), "selected_issue", gesture(json!("held"))),
        applied(false)
    );
    assert_eq!(
        turn.apply(CLIENT, "selected_issue", restore(json!("held"))),
        applied(true)
    );
}

/// Pages, which a build without `test-support` can't use yet.
#[cfg(feature = "test-support")]
mod pages {
    use super::*;

    /// A plugin whose page selects and follows these keys, with these kinds of its own.
    fn page_plugin(name: &str, hash: char, kinds: &[(&str, Value)], keys: Value) -> LoadedPlugin {
        let mut page = json!({"title": "Map", "loader": "l.js", "page": "pages/map"});
        combined::core::allow_page_types();
        page.as_object_mut()
            .unwrap()
            .extend(keys.as_object().unwrap().clone());
        installed(name, hash, kinds, json!({"map": page}))
    }

    fn refused_by_schema(outcome: SelectionOutcome) -> bool {
        matches!(
            outcome,
            SelectionOutcome::Refused(SelectionRefusal::InvalidSchema(_))
        )
    }

    #[test]
    fn a_key_only_the_page_follows_runs_nothing() {
        let keys = json!({
            "selects": ["layer"], "follows": ["file", "layer"], "loads_for": ["file"]
        });
        let mut rig = Rig::ready(
            vec![page_plugin("maps", 'm', &[], keys)],
            &[("map", "maps@1/map")],
        );
        let revision = rig.revision("map");
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "layer", gesture(json!("core"))),
            applied(true)
        );
        let view = turn.view(CLIENT, "map", revision).unwrap();
        assert_eq!(
            view.follows,
            ["file"],
            "its loader gets the keys of loads_for"
        );
        assert!(view.values.is_empty() && view.last.is_none());
        assert_eq!(
            turn.apply(CLIENT, "file", gesture(json!("a.rs"))),
            no_setter(),
            "following a key doesn't set it"
        );
    }

    #[test]
    fn a_page_never_puts_out_a_key() {
        let text = json!({"type": "string", "pattern": "(?s)^.{1,1024}$"});
        let number = json!({"type": "number"});
        let selects = json!({"selects": ["picked"]});
        let page = page_plugin("maps", 'm', &[], selects.clone());
        let own_number = page_plugin("own", 'o', &[("n", setter("picked", number.clone()))], {
            selects.clone()
        });

        // No kind: a text of 1 to 1,024 characters.
        let mut rig = Rig::ready(vec![page.clone()], &[("map", "maps@1/map")]);
        let mut turn = rig.turn();
        for wrong in [
            json!(""),
            json!("é".repeat(1_025)),
            json!(1),
            json!({"a": 1}),
        ] {
            assert!(refused_by_schema(turn.apply(
                CLIENT,
                "picked",
                gesture(wrong)
            )));
        }
        let long = json!(format!("{}\n", "é".repeat(1_023)));
        assert_eq!(turn.apply(CLIENT, "picked", gesture(long)), applied(true));

        // The plugin's own kind, which no panel fills. Between two pages the first ID counts.
        let both = vec![page.clone(), own_number.clone()];
        let mut rig = Rig::ready(both.clone(), &[("a", "own@1/map"), ("b", "maps@1/map")]);
        let mut turn = rig.turn();
        assert!(refused_by_schema(turn.apply(
            CLIENT,
            "picked",
            gesture(json!("x"))
        )));
        assert_eq!(
            turn.apply(CLIENT, "picked", gesture(json!(1))),
            applied(true)
        );
        // The first page goes: the other one takes over with its own schema, which clears the value.
        rig.panels.close(&rig.space, "a", NOW).unwrap();
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].reason, ClearReason::AgreedSchemaChanged);
        assert_eq!(
            turn.apply(CLIENT, "picked", gesture(json!("x"))),
            applied(true)
        );
        let mut rig = Rig::ready(both, &[("a", "maps@1/map"), ("b", "own@1/map")]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("x"))),
            applied(true)
        );

        // Another plugin's kind: the page takes its schema, and one that differs changes nothing.
        let list = single(json!({"type": "boolean"}));
        for other in ["maps@1/map", "own@1/map"] {
            let plugins = vec![page.clone(), own_number.clone(), list.clone()];
            let mut rig = Rig::ready(plugins, &[("a", other), ("list", "example@1/list")]);
            let mut turn = rig.turn();
            assert_eq!(
                turn.apply(CLIENT, "picked", gesture(json!(true))),
                applied(true)
            );
            for wrong in [json!("x"), json!(1)] {
                assert!(refused_by_schema(turn.apply(
                    CLIENT,
                    "picked",
                    gesture(wrong)
                )));
            }
            // The kind goes. What is left is the page's own schema.
            rig.panels.close(&rig.space, "list", NOW).unwrap();
            let (reports, _) = rig.reconcile();
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].reason, ClearReason::AgreedSchemaChanged);
        }

        // The same schema: the value stays when the kind goes, and goes with the last setter.
        let mut rig = Rig::ready(
            vec![page.clone(), single(text)],
            &[("list", "example@1/list"), ("map", "maps@1/map")],
        );
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("x"))),
            applied(true)
        );
        rig.panels.close(&rig.space, "list", NOW).unwrap();
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", restore(json!("y"))),
            SelectionOutcome::IgnoredOccupied
        );
        rig.panels.close(&rig.space, "map", NOW).unwrap();
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
        assert_eq!(
            turn.apply(CLIENT, "picked", gesture(json!("x"))),
            no_setter()
        );
    }

    #[test]
    fn a_page_sets_a_followed_key_only_as_its_kind_has_it() {
        let boolean = json!({"type": "boolean"});
        let detail = kind("combine/log@1", json!({"reads": "unfollowed"}));
        let reader = |name: &str, hash, reads: Value| {
            installed(
                name,
                hash,
                &[("detail", detail.clone())],
                json!({"lens": {
                    "title": "Lens", "loader": "l.js", "kind": format!("{name}@1/detail"), "reads": reads
                }}),
            )
        };
        let list = single(boolean.clone());
        let other = installed(
            "other",
            'c',
            &[("list", setter("picked", json!({"type": "integer"})))],
            json!({"list": panel("other@1/list")}),
        );
        let selects = json!({"selects": ["picked"]});
        let plugins = vec![
            list,
            other,
            reader("one", 'd', json!(["example@1/list"])),
            reader("two", 'e', json!(["other@1/list"])),
            page_plugin("maps", 'm', &[], selects.clone()),
            page_plugin(
                "own",
                'f',
                &[("n", setter("picked", json!({"type": "number"})))],
                selects,
            ),
        ];

        // Only a panel that follows the kind is here: the page sets the key by that kind's schema.
        let mut rig = Rig::ready(plugins.clone(), &[("a", "maps@1/map"), ("b", "one@1/lens")]);
        let mut turn = rig.turn();
        assert_eq!(
            turn.apply(CLIENT, "picked", gesture(json!(true))),
            applied(true)
        );
        assert!(refused_by_schema(turn.apply(
            CLIENT,
            "picked",
            gesture(json!("x"))
        )));
        // A page whose own kind differs from it can't, and leaves the place to one that can.
        let mut rig = Rig::ready(plugins.clone(), &[("a", "own@1/map"), ("b", "one@1/lens")]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(1))),
            no_setter()
        );
        let entries = [("a", "own@1/map"), ("b", "one@1/lens"), ("c", "maps@1/map")];
        let mut rig = Rig::ready(plugins.clone(), &entries);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(true))),
            applied(true)
        );
        // Kinds that disagree stay so, with and without a kind that sets the key.
        let entries = [
            ("a", "maps@1/map"),
            ("b", "one@1/lens"),
            ("c", "two@1/lens"),
        ];
        let mut rig = Rig::ready(plugins.clone(), &entries);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(true))),
            no_setter()
        );
        let entries = [
            ("a", "maps@1/map"),
            ("b", "example@1/list"),
            ("c", "two@1/lens"),
        ];
        let mut rig = Rig::ready(plugins, &entries);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(true))),
            SelectionOutcome::Refused(SelectionRefusal::Disagrees {
                key: "picked".to_owned()
            })
        );
    }

    #[test]
    fn a_page_keeps_its_keys_while_the_lockfile_cant_be_used() {
        let keys = json!({"selects": ["picked"], "follows": ["picked"], "loads_for": ["picked"]});
        let own = [("n", setter("picked", json!({"type": "number"})))];
        let page = page_plugin("maps", 'm', &own, keys.clone());
        let mut rig = Rig::ready(vec![page.clone()], &[("map", "maps@1/map")]);
        let revision = rig.revision("map");
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(1))),
            applied(true)
        );
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(Some(stored(b"{"))));
        let turn = rig.turn();
        let view = turn.view(CLIENT, "map", revision).unwrap();
        assert_eq!(view.follows, ["picked"]);
        assert_eq!(view.values["picked"], non_null(json!(1)));
        rig.trust(vec![unavailable(page)]);
        rig.turn();
        // Another copy still declares the kind, but which one counts isn't known: the schema stays.
        let text = [("n", setter("picked", json!({"type": "string"})))];
        rig.trust(vec![page_plugin("maps", 'o', &text, keys.clone())]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(2))),
            applied(true)
        );
        // The type has no such keys any more, which also an unusable lockfile doesn't hide.
        rig.trust(vec![page_plugin("maps", 'n', &own, json!({}))]);
        let (reports, turn) = rig.reconcile();
        assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
        assert!(turn
            .view(CLIENT, "map", revision)
            .unwrap()
            .follows
            .is_empty());
    }

    #[test]
    fn a_page_loses_a_key_with_its_kind_while_the_lockfile_cant_be_used() {
        let keys = json!({"selects": ["picked"]});
        let own = [("n", setter("picked", json!({"type": "number"})))];
        let page = page_plugin("maps", 'm', &own, keys.clone());
        let mut rig = Rig::ready(vec![page], &[("map", "maps@1/map")]);
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!(1))),
            applied(true)
        );
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(Some(stored(b"{"))));
        rig.turn();
        // The plugin still selects the key, but has no kind for it any more.
        rig.trust(vec![page_plugin("maps", 'n', &[], keys)]);
        let (reports, mut turn) = rig.reconcile();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].reason, ClearReason::LastSetterLost);
        assert_eq!(reports[0].previous_value, non_null(json!(1)));
        for value in [json!(1), json!("x")] {
            assert_eq!(turn.apply(CLIENT, "picked", gesture(value)), no_setter());
        }
        // Once the lockfile can be used, the key takes a text.
        rig.scheduler
            .space_file_changed(&rig.space, SpaceFile::Lock);
        rig.lock(Ok(None));
        assert_eq!(
            rig.turn().apply(CLIENT, "picked", gesture(json!("x"))),
            applied(true)
        );
    }
}
