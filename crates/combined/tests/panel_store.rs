//! The panel store's Workspace (Persistent) paths. Machine tests: an explicit clock, an explicit
//! ID counter, and no sleeping.

use std::collections::{BTreeMap, VecDeque};

use combine_protocol::{PanelState, Renderer};
use combined::core::PanelRead;
use combined::core::{
    encode_scratch_meta, panel_reply_len, BuiltIn, Core, CoreConfig, FileWrite, IdSource,
    PanelApiError, PanelCreate, PanelEffect, PanelEvent, PanelFolder, PanelStore, PanelTiming,
    PanelUpdate, PanelView, PluginPanelEntry, ReopenRefusal, SaveEnd, SaveReport, SaveTicket,
    PANELS_ENTRIES, SCRATCH_ID_OPEN, SCRATCH_TTL_MS,
};
use combined::model::{
    ContentHash, Lifetime, Millis, PanelBody, PanelPresence, PluginPanelFile, PluginRef, SpaceId,
};
use combined::ports::{
    Capabilities, DiagramCheckError, DiagramFailure, DiagramVerdict, DirListing, EntryKind,
    FailureCode, FileMark, ListedEntry, ScratchDir, ScratchListing, StoreError,
};
use sha2::{Digest, Sha256};

struct Counter(u64);

impl IdSource for Counter {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// A store that has asked for its scratch listing and been told it is empty, as the server
/// starts it. No space is added.
fn started_store(timing: PanelTiming) -> PanelStore {
    let mut store = PanelStore::new(timing);
    store.start(Millis(0));
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: Vec::new(),
            truncated: false,
        }),
        Millis(0),
    );
    store.take_effects();
    store
}

fn space() -> SpaceId {
    SpaceId("/work/app".to_owned())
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

fn fallback(bytes: &[u8]) -> PanelRead {
    PanelRead::FallbackFound {
        bytes: bytes.to_vec(),
        hash: hash_of(bytes),
    }
}

fn md_json() -> &'static [u8] {
    br#"{"version":1,"renderer":"markdown"}"#
}

fn mm_json() -> &'static [u8] {
    br#"{"version":1,"renderer":"mermaid"}"#
}

fn entry(name: &str, kind: EntryKind) -> ListedEntry {
    ListedEntry {
        name: name.to_owned(),
        kind,
    }
}

fn listing(names: &[&str]) -> Result<Option<DirListing>, StoreError> {
    Ok(Some(DirListing {
        entries: names
            .iter()
            .map(|name| entry(name, EntryKind::Directory))
            .collect(),
        truncated: false,
    }))
}

fn at(id: &str) -> PanelFolder {
    PanelFolder::Workspace {
        space: space(),
        panel: id.to_owned(),
    }
}

fn saves(effects: &[PanelEffect]) -> Vec<(SaveTicket, Vec<FileWrite>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Save { ticket, files, .. } => Some((*ticket, files.clone())),
            _ => None,
        })
        .collect()
}

fn checks(effects: &[PanelEffect]) -> Vec<(String, u64, String)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Check {
                panel,
                revision,
                source,
                ..
            } => Some((panel.clone(), *revision, source.clone())),
            _ => None,
        })
        .collect()
}

fn reads(effects: &[PanelEffect]) -> Vec<(String, &'static str)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Read {
                at: PanelFolder::Workspace { panel, .. },
                file,
            } => Some((panel.clone(), *file)),
            _ => None,
        })
        .collect()
}

fn deletes(effects: &[PanelEffect]) -> Vec<(SaveTicket, Vec<(&'static str, FileMark)>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Delete { ticket, files, .. } => Some((*ticket, files.clone())),
            _ => None,
        })
        .collect()
}

fn lists(effects: &[PanelEffect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, PanelEffect::ListWorkspace { .. }))
        .count()
}

fn logs(effects: &[PanelEffect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Log { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_space_without_an_absolute_root_is_refused_and_logged_once() {
    let mut store = started_store(PanelTiming::default());
    for _ in 0..3 {
        store.add_space(&SpaceId(String::new()), Millis(0));
        store.add_space(&SpaceId("relative/dir".to_owned()), Millis(0));
    }
    let effects = store.take_effects();
    assert_eq!(
        logs(&effects),
        [
            "the space  is not an absolute folder; its panels are ignored",
            "the space relative/dir is not an absolute folder; its panels are ignored",
        ]
    );
    assert_eq!(effects.len(), 2, "{effects:?}");
}

fn changed(events: &[PanelEvent]) -> Vec<(String, u64, PanelState)> {
    events
        .iter()
        .filter_map(|event| match event {
            PanelEvent::Changed {
                panel,
                revision,
                state,
                ..
            } => Some((panel.clone(), *revision, *state)),
            PanelEvent::Listing { .. } | PanelEvent::PluginChanged { .. } => None,
        })
        .collect()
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

fn create_of(id: &str, renderer: Renderer, content: &str) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_owned()),
        lifetime: Lifetime::Persistent,
        body: PanelBody::Static(renderer),
        title: None,
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: content.to_owned(),
    }
}

fn content_update(content: &str) -> PanelUpdate {
    PanelUpdate {
        content: Some(content.to_owned()),
        title: None,
    }
}

fn title_update(title: Option<&str>) -> PanelUpdate {
    PanelUpdate {
        content: None,
        title: Some(title.map(str::to_owned)),
    }
}

fn failure(code: FailureCode) -> DiagramFailure {
    DiagramFailure {
        code,
        message: "bad".to_owned(),
        line: Some(3),
        column: Some(4),
        snippet: Some("  a -> b".to_owned()),
    }
}

struct Rig {
    store: PanelStore,
    ids: Counter,
    now: u64,
    timing: PanelTiming,
}

impl Rig {
    /// A loaded space with no panel folders.
    fn new() -> Rig {
        Rig::with_folders(&[])
    }

    /// A loaded space holding Markdown panels `(name, content)` on disk.
    fn with_folders(folders: &[(&str, &str)]) -> Rig {
        let timing = PanelTiming::default();
        let mut rig = Rig {
            store: PanelStore::new(timing),
            ids: Counter(1_000),
            now: 10_000,
            timing,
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
        if folders.is_empty() {
            rig.store.apply_listing(&space(), Ok(None), rig.t());
        } else {
            let names: Vec<&str> = folders.iter().map(|(name, _)| *name).collect();
            rig.store.apply_listing(&space(), listing(&names), rig.t());
            for (name, content) in folders {
                rig.pair(name, found(md_json()), found(content.as_bytes()));
            }
        }
        rig.store.take_effects();
        rig.store.take_events();
        rig
    }

    fn t(&self) -> Millis {
        Millis(self.now)
    }

    fn set(&mut self, now: u64) {
        self.now = now;
    }

    fn tick(&mut self, after_ms: u64) {
        self.now += after_ms;
        self.store.tick(self.t(), 0);
    }

    fn fx(&mut self) -> Vec<PanelEffect> {
        self.store.take_effects()
    }

    fn ev(&mut self) -> Vec<PanelEvent> {
        self.store.take_events()
    }

    fn create(
        &mut self,
        id: &str,
        renderer: Renderer,
        content: &str,
    ) -> Result<PanelView, PanelApiError> {
        self.store.create(
            &space(),
            create_of(id, renderer, content),
            self.t(),
            0,
            &mut self.ids,
        )
    }

    fn md(&mut self, id: &str, content: &str) -> PanelView {
        self.create(id, Renderer::Markdown, content).unwrap()
    }

    fn mm(&mut self, id: &str, content: &str) -> PanelView {
        self.create(id, Renderer::Mermaid, content).unwrap()
    }

    fn update(&mut self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError> {
        self.store
            .update(&space(), id, update, self.t(), 0, &mut self.ids)
    }

    fn get(&self, id: &str) -> (PanelView, String) {
        let (view, source) = self.store.get(&space(), id).unwrap();
        (view, source.to_owned())
    }

    /// Applies a read of `panel.json` and then of the content file.
    fn pair(&mut self, id: &str, json: PanelRead, content: PanelRead) {
        self.store
            .apply_read(&at(id), "panel.json", json, self.t(), &mut self.ids);
        let file = if reads(&self.store.take_effects())
            .iter()
            .any(|(_, file)| *file == "diagram.mmd")
        {
            "diagram.mmd"
        } else {
            "content.md"
        };
        self.store
            .apply_read(&at(id), file, content, self.t(), &mut self.ids);
    }

    /// Takes the effects, applies the one Save as done, and returns the other effects.
    fn finish_save(&mut self) -> Vec<FileWrite> {
        let fx = self.fx();
        let mut all = saves(&fx);
        assert_eq!(all.len(), 1, "{fx:?}");
        let (ticket, files) = all.remove(0);
        self.store.apply_saved(ticket, done(&files), self.t());
        files
    }

    /// Creates a Markdown panel and applies its Save.
    fn saved(&mut self, id: &str, content: &str) -> PanelView {
        let view = self.md(id, content);
        self.finish_save();
        self.fx();
        self.ev();
        view
    }

    /// A change to `path`, then a tick past the debounce.
    fn outside(&mut self, path: &str) -> Vec<PanelEffect> {
        self.store.apply_change(&space(), path, self.t());
        self.tick(self.timing.debounce_ms);
        self.fx()
    }

    fn verdict(
        &mut self,
        id: &str,
        revision: u64,
        result: Result<DiagramVerdict, DiagramCheckError>,
    ) {
        self.store
            .apply_check(&space(), id, revision, result, self.t());
    }
}

// ---- AC1

#[test]
fn create_markdown_goes_validating_then_validated() {
    let mut rig = Rig::new();
    let view = rig.md("p", "# hi");
    assert_eq!(view.state, PanelState::Validated);
    assert_eq!(view.lifetime, Lifetime::Persistent);
    let events = changed(&rig.ev());
    assert_eq!(
        events,
        [
            ("p".to_owned(), view.revision, PanelState::Validating),
            ("p".to_owned(), view.revision, PanelState::Validated),
        ]
    );
    assert!(checks(&rig.fx()).is_empty());
    assert_eq!(rig.get("p").1, "# hi");
}

#[test]
fn markdown_over_204800_bytes_fails_too_large() {
    let mut rig = Rig::new();
    let view = rig.md("p", &"a".repeat(204_801));
    assert_eq!(view.state, PanelState::Failed);
    let error = view.error.unwrap();
    assert_eq!(error.code, "too_large");
    assert_eq!(
        error.message,
        "the source is 204801 bytes; the limit is 204800"
    );
    assert_eq!(rig.get("p").1, "");
    let files = saves(&rig.fx());
    assert_eq!(files[0].1[0].bytes.len(), 204_801);
}

#[test]
fn markdown_with_invalid_utf8_on_disk_fails_invalid_utf8() {
    let mut rig = Rig::new();
    rig.store.apply_listing(&space(), listing(&["p"]), rig.t());
    rig.fx();
    rig.pair("p", found(md_json()), found(&[0x66, 0xff, 0xfe]));
    let (view, source) = rig.get("p");
    assert_eq!(view.state, PanelState::Failed);
    let error = view.error.unwrap();
    assert_eq!(error.code, "invalid_utf8");
    assert_eq!(error.message, "the content is not valid UTF-8");
    assert_eq!(source, "");
}

#[test]
fn create_mermaid_emits_one_check() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "graph TD\n a-->b");
    assert_eq!(view.state, PanelState::Validating);
    let fx = rig.fx();
    assert_eq!(
        checks(&fx),
        [("d".to_owned(), view.revision, "graph TD\n a-->b".to_owned())]
    );
    assert_eq!(rig.store.in_flight(), 1);
}

#[test]
fn create_writes_content_then_panel_json() {
    let mut rig = Rig::new();
    let mut create = create_of("p", Renderer::Markdown, "body");
    create.title = Some("Title".to_owned());
    rig.store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    let fx = rig.fx();
    let (_, files) = saves(&fx).remove(0);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].file, "content.md");
    assert_eq!(files[0].bytes, b"body");
    assert_eq!(files[0].expected, None);
    assert_eq!(files[1].file, "panel.json");
    assert_eq!(files[1].expected, Some(FileMark::Missing));
    let text = String::from_utf8(files[1].bytes.clone()).unwrap();
    assert!(text.contains("\"title\": \"Title\""));
    assert!(matches!(
        &fx[0],
        PanelEffect::Save { at: PanelFolder::Workspace { panel, .. }, .. } if panel == "p"
    ));
}

// ---- AC2

#[test]
fn failed_verdict_maps_each_code_with_position() {
    let mut rig = Rig::new();
    for (index, code) in FailureCode::ALL.into_iter().enumerate() {
        let id = format!("d{index}");
        let view = rig.mm(&id, "x");
        rig.fx();
        let mut failed = failure(code);
        failed.message = "m".repeat(2_000);
        rig.verdict(&id, view.revision, Ok(DiagramVerdict::Failed(failed)));
        let (view, _) = rig.get(&id);
        assert_eq!(view.state, PanelState::Failed);
        let error = view.error.unwrap();
        assert_eq!(error.code, code.as_str());
        assert_eq!(error.message.len(), 1_024);
        assert_eq!((error.line, error.column), (Some(3), Some(4)));
        assert_eq!(error.snippet.as_deref(), Some("  a -> b"));
    }
}

#[test]
fn parser_only_maps_to_validated_parser_only() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "x");
    rig.verdict("d", view.revision, Ok(DiagramVerdict::ValidatedParserOnly));
    let (view, _) = rig.get("d");
    assert_eq!(view.state, PanelState::ValidatedParserOnly);
    assert_eq!(view.error, None);
}

#[test]
fn no_verdict_fails_with_its_text_and_no_position() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "x");
    rig.verdict(
        "d",
        view.revision,
        Err(DiagramCheckError::NoVerdict("TypeError: boom".to_owned())),
    );
    let error = rig.get("d").0.error.unwrap();
    assert_eq!(error.code, "no_verdict");
    assert_eq!(error.message, "TypeError: boom");
    assert_eq!(
        (error.line, error.column, error.snippet),
        (None, None, None)
    );

    let view = rig.mm("e", "x");
    rig.verdict(
        "e",
        view.revision,
        Err(DiagramCheckError::NoVerdict(String::new())),
    );
    assert_eq!(
        rig.get("e").0.error.unwrap().message,
        "the diagram validator gave no verdict"
    );
}

fn unavailable() -> Result<DiagramVerdict, DiagramCheckError> {
    Err(DiagramCheckError::Unavailable("engine down".to_owned()))
}

/// Applies `Unavailable`, then checks the retried `Check` waits for exactly `delay_ms`: none just
/// before it, one at it. The store's `next_deadline` is not read.
fn retry_after(rig: &mut Rig, id: &str, revision: u64, delay_ms: u64) {
    rig.verdict(id, revision, unavailable());
    assert_eq!(rig.get(id).0.state, PanelState::Validating);
    assert_eq!(rig.get(id).0.error, None);
    rig.tick(delay_ms - 1);
    assert!(checks(&rig.fx()).is_empty());
    rig.tick(1);
    assert_eq!(checks(&rig.fx()).len(), 1);
}

#[test]
fn unavailable_retries_at_1_5_30_seconds_then_fails() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "x");
    rig.fx();
    retry_after(&mut rig, "d", view.revision, 1_000);
    retry_after(&mut rig, "d", view.revision, 5_000);
    retry_after(&mut rig, "d", view.revision, 30_000);
    rig.verdict("d", view.revision, unavailable());
    let (view, _) = rig.get("d");
    assert_eq!(view.state, PanelState::Failed);
    let error = view.error.unwrap();
    assert_eq!(error.code, "unavailable");
    assert_eq!(error.message, "validation is unavailable: engine down");
    assert_eq!(error.line, None);
}

#[test]
fn an_update_restarts_the_retry_cycle() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "x");
    rig.fx();
    retry_after(&mut rig, "d", view.revision, 1_000);
    retry_after(&mut rig, "d", view.revision, 5_000);
    let updated = rig.update("d", content_update("y")).unwrap();
    rig.fx();
    rig.verdict("d", view.revision, unavailable());
    assert_eq!(checks(&rig.fx()).len(), 1);
    assert_eq!(rig.store.in_flight(), 1);
    retry_after(&mut rig, "d", updated.revision, 1_000);
}

#[test]
fn an_outside_edit_restarts_the_retry_cycle() {
    let mut rig = Rig::new();
    let view = rig.mm("d", "x");
    rig.finish_save();
    rig.fx();
    retry_after(&mut rig, "d", view.revision, 1_000);
    retry_after(&mut rig, "d", view.revision, 5_000);
    rig.verdict("d", view.revision, unavailable());
    rig.store
        .apply_change(&space(), "panels/d/diagram.mmd", rig.t());
    rig.tick(500);
    rig.fx();
    rig.pair("d", found(mm_json()), found(b"outside"));
    let adopted = rig.get("d").0;
    assert!(adopted.revision > view.revision);
    let running = checks(&rig.fx());
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].1, adopted.revision);
    retry_after(&mut rig, "d", adopted.revision, 1_000);
    retry_after(&mut rig, "d", adopted.revision, 5_000);
    retry_after(&mut rig, "d", adopted.revision, 30_000);
    rig.verdict("d", adopted.revision, unavailable());
    assert_eq!(rig.get("d").0.state, PanelState::Failed);
}

// ---- AC3

#[test]
fn update_bumps_the_revision_from_the_counter() {
    let mut rig = Rig::new();
    let created = rig.saved("p", "one");
    rig.ids.0 = 5_000;
    let updated = rig.update("p", content_update("one")).unwrap();
    assert_eq!(updated.revision, 5_001);
    assert!(updated.revision > created.revision);
    assert_eq!(
        rig.update("p", content_update("one")).unwrap().revision,
        5_002
    );
}

#[test]
fn core_take_id_advances_high_water() {
    let mut core = Core::new(
        CoreConfig::default(),
        Capabilities {
            ordered_attach: true,
            byte_credit: false,
            initial_credit: 0,
            display_queries: true,
            automatic_replies: true,
            resync_signal: true,
            agent_state: false,
            prompt_delivery: false,
            submit_guard: false,
            file_put: false,
        },
    )
    .unwrap();
    let mut store = started_store(PanelTiming::default());
    store.add_space(&space(), Millis(0));
    store.apply_listing(&space(), Ok(None), Millis(0));
    let before = core.high_water();
    let created = store
        .create(
            &space(),
            create_of("p", Renderer::Markdown, "a"),
            Millis(0),
            0,
            &mut core,
        )
        .unwrap();
    assert!(created.revision > before);
    assert_eq!(core.high_water(), created.revision);
    let updated = store
        .update(&space(), "p", content_update("b"), Millis(0), 0, &mut core)
        .unwrap();
    assert_eq!(updated.revision, created.revision + 1);
    assert_eq!(core.high_water(), updated.revision);
}

// ---- AC4

#[test]
fn a_stale_result_never_overwrites_a_newer_revision() {
    let mut rig = Rig::new();
    let r1 = rig.mm("d", "s1").revision;
    assert_eq!(checks(&rig.fx()).len(), 1);
    let r2 = rig.update("d", content_update("s2")).unwrap().revision;
    let r3 = rig.update("d", content_update("s3")).unwrap().revision;
    assert!(checks(&rig.fx()).is_empty());

    rig.verdict("d", r1, Ok(DiagramVerdict::Validated));
    let (view, source) = rig.get("d");
    assert_eq!(
        (view.state, view.error, source.as_str()),
        (PanelState::Validating, None, "s3")
    );
    let next = checks(&rig.fx());
    assert_eq!(next, [("d".to_owned(), r3, "s3".to_owned())]);

    rig.verdict("d", r3, Ok(DiagramVerdict::ValidatedParserOnly));
    assert_eq!(rig.get("d").0.state, PanelState::ValidatedParserOnly);
    assert_eq!(rig.store.in_flight(), 0);

    let again = rig.update("d", content_update("s4")).unwrap().revision;
    assert_eq!(checks(&rig.fx()).len(), 1);
    assert_eq!(rig.store.in_flight(), 1);
    rig.verdict(
        "d",
        r2,
        Ok(DiagramVerdict::Failed(failure(FailureCode::Syntax))),
    );
    assert_eq!(rig.store.in_flight(), 1);
    let (view, source) = rig.get("d");
    assert_eq!(
        (view.state, view.revision, source.as_str()),
        (PanelState::Validating, again, "s4")
    );
}

#[test]
fn a_revived_panel_waits_for_the_running_check() {
    let mut rig = Rig::new();
    let r1 = rig.mm("d", "s1").revision;
    rig.finish_save();
    rig.fx();
    rig.store.close(&space(), "d", rig.t()).unwrap();
    rig.fx();
    rig.store
        .apply_change(&space(), "panels/d/diagram.mmd", rig.t());
    rig.tick(500);
    rig.fx();
    rig.pair("d", found(mm_json()), found(b"revived"));
    let (view, _) = rig.get("d");
    assert_eq!(view.state, PanelState::Validating);
    assert!(view.revision > r1);
    assert!(checks(&rig.fx()).is_empty());
    assert_eq!(rig.store.in_flight(), 1);

    rig.verdict("d", r1, Ok(DiagramVerdict::Validated));
    assert_eq!(rig.get("d").0.state, PanelState::Validating);
    let next = checks(&rig.fx());
    assert_eq!(
        next,
        [("d".to_owned(), view.revision, "revived".to_owned())]
    );
}

#[test]
fn a_result_for_another_revision_frees_no_slot() {
    let mut rig = Rig::new();
    let revision = rig.mm("d", "x").revision;
    rig.fx();
    rig.verdict("d", revision + 99, Ok(DiagramVerdict::Validated));
    assert_eq!(rig.store.in_flight(), 1);
    assert_eq!(rig.get("d").0.state, PanelState::Validating);
    rig.verdict("d", revision, Ok(DiagramVerdict::Validated));
    assert_eq!(rig.store.in_flight(), 0);
}

#[test]
fn at_most_two_in_flight_and_one_per_panel() {
    let mut rig = Rig::new();
    let mut revisions = Vec::new();
    for id in ["a", "b", "c", "d"] {
        revisions.push(rig.mm(id, id).revision);
    }
    let first = checks(&rig.fx());
    assert_eq!(
        first.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(rig.store.in_flight(), 2);

    let newer = rig.update("a", content_update("a2")).unwrap().revision;
    assert!(checks(&rig.fx()).is_empty());
    assert_eq!(rig.store.in_flight(), 2);

    rig.verdict("a", revisions[0], Ok(DiagramVerdict::Validated));
    let second = checks(&rig.fx());
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].0, "c");
    assert_eq!(rig.store.in_flight(), 2);
    rig.verdict("b", revisions[1], Ok(DiagramVerdict::Validated));
    rig.verdict("c", revisions[2], Ok(DiagramVerdict::Validated));
    let third: Vec<String> = checks(&rig.fx()).into_iter().map(|c| c.0).collect();
    assert_eq!(third, ["d", "a"]);
    assert!(rig.store.in_flight() <= 2);
    rig.verdict("a", newer, Ok(DiagramVerdict::Validated));
    assert_eq!(rig.get("a").0.state, PanelState::Validated);
}

// ---- AC5

#[test]
fn outside_edit_with_a_new_hash_pair_bumps_and_revalidates() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    let before = rig.get("p").0;
    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"two"));
    let (view, source) = rig.get("p");
    assert!(view.revision > before.revision);
    assert_eq!(
        (view.state, source.as_str()),
        (PanelState::Validated, "two")
    );
    let events = changed(&rig.ev());
    assert_eq!(events.last().unwrap().2, PanelState::Validated);
    assert!(rig
        .fx()
        .iter()
        .all(|e| !matches!(e, PanelEffect::Save { .. })));
}

#[test]
fn own_write_echo_is_ignored() {
    let mut rig = Rig::new();
    let revision = rig.md("p", "one").revision;
    let files = rig.finish_save();
    rig.fx();
    rig.ev();
    let fx = rig.outside("panels/p/panel.json");
    assert_eq!(reads(&fx), [("p".to_owned(), "panel.json")]);
    rig.pair("p", found(&files[1].bytes), found(&files[0].bytes));
    assert_eq!(rig.get("p").0.revision, revision);
    assert!(changed(&rig.ev()).is_empty());
    assert!(rig.fx().is_empty());
}

#[test]
fn identical_bytes_rewritten_outside_are_ignored() {
    let mut rig = Rig::with_folders(&[("p", "same")]);
    let revision = rig.get("p").0.revision;
    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"same"));
    assert_eq!(rig.get("p").0.revision, revision);
    assert!(changed(&rig.ev()).is_empty());
}

#[test]
fn changes_are_debounced_per_panel() {
    let mut rig = Rig::with_folders(&[("p", "1"), ("q", "1")]);
    let t0 = rig.now;
    rig.store
        .apply_change(&space(), "panels/p/content.md", Millis(t0));
    rig.store
        .apply_change(&space(), "panels/q/content.md", Millis(t0));
    rig.store
        .apply_change(&space(), "panels/p/content.md", Millis(t0 + 300));
    rig.set(t0 + 500);
    rig.store.tick(rig.t(), 0);
    assert_eq!(reads(&rig.fx()), [("q".to_owned(), "panel.json")]);
    rig.set(t0 + 799);
    rig.store.tick(rig.t(), 0);
    assert!(rig.fx().is_empty());
    rig.set(t0 + 800);
    rig.store.tick(rig.t(), 0);
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);

    for step in 0..6 {
        rig.store.apply_change(
            &space(),
            "panels/p/content.md",
            Millis(t0 + 1_000 + step * 400),
        );
    }
    rig.set(t0 + 2_999);
    rig.store.tick(rig.t(), 0);
    assert!(rig.fx().is_empty());
    rig.set(t0 + 3_000);
    rig.store.tick(rig.t(), 0);
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
}

#[test]
fn a_change_of_the_panels_entries_lists_again_and_reads_nothing() {
    let mut rig = Rig::with_folders(&[("p", "1")]);
    let fx = rig.outside(PANELS_ENTRIES);
    assert_eq!(lists(&fx), 1, "{fx:?}");
    assert!(reads(&fx).is_empty(), "{fx:?}");
}

#[test]
fn save_conflict_reads_the_outside_edit_and_marks_dropped() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    let r2 = rig.update("p", content_update("two")).unwrap().revision;
    let (ticket, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files.len(), 1);
    assert!(matches!(files[0].expected, Some(FileMark::Hash(_))));
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.pair("p", found(md_json()), found(b"theirs"));
    let (view, source) = rig.get("p");
    assert_eq!(source, "theirs");
    assert!(view.revision > r2);
    assert_eq!(view.dropped, Some(r2));
    rig.tick(10_000);
    assert!(saves(&rig.fx()).is_empty());
}

#[test]
fn a_conflict_whose_reread_is_ignored_retries_after_retry_ms() {
    let mut rig = Rig::new();
    let first = rig.md("p", "one");
    let written = rig.finish_save();
    rig.fx();
    rig.update("p", content_update("two")).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    rig.fx();
    let revision = rig.get("p").0.revision;
    rig.pair("p", found(&written[1].bytes), found(&written[0].bytes));
    assert_eq!(rig.get("p").0.revision, revision);
    assert!(revision > first.revision);
    rig.tick(rig.timing.retry_ms - 1);
    assert!(saves(&rig.fx()).is_empty());
    rig.tick(1);
    let (_, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files[0].bytes, b"two");
}

#[test]
fn a_panels_change_rereads_every_known_folder_and_relists() {
    let mut rig = Rig::with_folders(&[("a", "1"), ("b", "2"), ("c", "3")]);
    let revisions: Vec<u64> = ["a", "b", "c"]
        .iter()
        .map(|id| rig.get(id).0.revision)
        .collect();
    let fx = rig.outside("panels");
    assert_eq!(lists(&fx), 1);
    assert!(matches!(fx[0], PanelEffect::ListWorkspace { .. }));
    let mut read: Vec<String> = reads(&fx)
        .into_iter()
        .map(|(id, file)| {
            assert_eq!(file, "panel.json");
            id
        })
        .collect();
    read.sort();
    assert_eq!(read, ["a", "b", "c"]);
    for (id, content) in [("a", "1"), ("b", "2"), ("c", "3")] {
        rig.pair(id, found(md_json()), found(content.as_bytes()));
    }
    let after: Vec<u64> = ["a", "b", "c"]
        .iter()
        .map(|id| rig.get(id).0.revision)
        .collect();
    assert_eq!(after, revisions);
}

#[test]
fn a_rescan_finds_an_edit_inside_an_existing_folder() {
    let mut rig = Rig::with_folders(&[("a", "1"), ("b", "2")]);
    let before = rig.get("b").0.revision;
    rig.outside("panels");
    rig.pair("a", found(md_json()), found(b"1"));
    rig.pair("b", found(md_json()), found(b"changed"));
    assert_eq!(rig.get("b").1, "changed");
    assert!(rig.get("b").0.revision > before);
}

/// A saved panel `p` with "one", and the files its create wrote.
fn saved_with_files(rig: &mut Rig) -> Vec<FileWrite> {
    rig.md("p", "one");
    let files = rig.finish_save();
    rig.fx();
    rig.ev();
    files
}

#[test]
fn a_read_asked_before_a_delete_is_not_adopted_while_it_runs() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    let fx = rig.outside("panels/p/content.md");
    assert_eq!(reads(&fx), [("p".to_owned(), "panel.json")]);
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    let removed_at = rig.get("p").0.revision;
    rig.ev();
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(md_json()),
        rig.t(),
        &mut rig.ids,
    );
    assert!(reads(&rig.fx()).is_empty());
    rig.store.apply_read(
        &at("p"),
        "content.md",
        found(&[0x66, 0xff]),
        rig.t(),
        &mut rig.ids,
    );
    assert!(changed(&rig.ev()).is_empty());
    let (view, _) = rig.get("p");
    assert_eq!(view.state, PanelState::Removed);
    assert_eq!(view.revision, removed_at);
    rig.store.apply_deleted(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.pair("p", found(md_json()), found(&[0x66, 0xff]));
    let (view, source) = rig.get("p");
    assert_eq!(view.state, PanelState::Failed);
    assert_eq!(view.error.unwrap().code, "invalid_utf8");
    assert_eq!(source, "");
    assert!(view.revision > removed_at);
}

#[test]
fn a_content_read_taken_before_a_save_is_not_applied_after_it() {
    let mut rig = Rig::new();
    let files = saved_with_files(&mut rig);
    rig.outside("panels/p/content.md");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(&files[1].bytes),
        rig.t(),
        &mut rig.ids,
    );
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "content.md")]);
    let updated = rig.update("p", content_update("two")).unwrap().revision;
    let (ticket, written) = saves(&rig.fx()).remove(0);
    rig.store.apply_saved(ticket, done(&written), rig.t());
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.store
        .apply_read(&at("p"), "content.md", found(b"one"), rig.t(), &mut rig.ids);
    let (view, source) = rig.get("p");
    assert_eq!(source, "two");
    assert_eq!(view.revision, updated);
    assert_eq!(view.dropped, None);
    assert!(rig.fx().is_empty());
    rig.pair("p", found(&files[1].bytes), found(b"two"));
    let (view, source) = rig.get("p");
    assert_eq!((source.as_str(), view.revision), ("two", updated));
}

#[test]
fn no_content_read_is_asked_while_a_save_runs() {
    let mut rig = Rig::new();
    let files = saved_with_files(&mut rig);
    rig.outside("panels/p/content.md");
    rig.update("p", content_update("two")).unwrap();
    let (ticket, written) = saves(&rig.fx()).remove(0);
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(&files[1].bytes),
        rig.t(),
        &mut rig.ids,
    );
    assert!(reads(&rig.fx()).is_empty());
    rig.tick(rig.timing.debounce_ms);
    assert!(reads(&rig.fx()).is_empty());
    rig.store.apply_saved(ticket, done(&written), rig.t());
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    assert_eq!(rig.get("p").1, "two");
}

#[test]
fn a_remove_during_a_save_that_conflicts_stays_removed_and_deletes_with_its_own_marks() {
    let mut rig = Rig::new();
    let files = saved_with_files(&mut rig);
    rig.update("p", content_update("two")).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    assert!(deletes(&rig.fx()).is_empty());
    let last = changed(&rig.ev()).pop().unwrap();
    assert_eq!(last.2, PanelState::Removed);
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    let fx = rig.fx();
    assert!(reads(&fx).is_empty());
    let (delete, marks) = deletes(&fx).remove(0);
    assert_eq!(
        marks,
        [
            ("panel.json", FileMark::Hash(hash_of(&files[1].bytes))),
            ("content.md", FileMark::Hash(hash_of(b"one"))),
        ]
    );
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(&files[1].bytes),
        rig.t(),
        &mut rig.ids,
    );
    rig.store.apply_read(
        &at("p"),
        "content.md",
        found(b"theirs"),
        rig.t(),
        &mut rig.ids,
    );
    assert!(rig.fx().is_empty());
    assert!(changed(&rig.ev()).is_empty());
    let (view, _) = rig.get("p");
    assert_eq!(view.state, PanelState::Removed);
    assert_eq!(view.revision, last.1);
    rig.store.apply_deleted(delete, done(&[]), rig.t());
    assert_eq!(lists(&rig.fx()), 1);
    let (view, _) = rig.get("p");
    assert_eq!((view.state, view.revision), (PanelState::Removed, last.1));
}

// ---- AC6

#[test]
fn invalid_json_keeps_last_good_and_is_never_written() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    let before = rig.get("p").0;
    rig.outside("panels/p/panel.json");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(b"{not json"),
        rig.t(),
        &mut rig.ids,
    );
    let fx = rig.fx();
    assert!(reads(&fx).is_empty());
    let (view, source) = rig.get("p");
    assert_eq!(
        (view.revision, view.state, source.as_str()),
        (before.revision, PanelState::Validated, "one")
    );
    let note = view.file_error.unwrap();
    assert!(note.starts_with("panel.json can't be used: panel.json isn't valid JSON: "));
    assert!(note.ends_with(". Showing the last good spec."));
    assert_eq!(changed(&rig.ev()).len(), 1);
    rig.tick(60_000);
    assert!(saves(&rig.fx()).is_empty());
}

#[test]
fn unsupported_version_keeps_last_good() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    let revision = rig.get("p").0.revision;
    rig.outside("panels/p/panel.json");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(br#"{"version":2,"renderer":"markdown"}"#),
        rig.t(),
        &mut rig.ids,
    );
    let (view, source) = rig.get("p");
    assert_eq!((view.revision, source.as_str()), (revision, "one"));
    assert!(view
        .file_error
        .unwrap()
        .contains("unsupported version 2; this daemon reads version 1"));
}

fn make_invalid(rig: &mut Rig, id: &str) {
    rig.outside(&format!("panels/{id}/panel.json"));
    rig.store.apply_read(
        &at(id),
        "panel.json",
        found(b"{nope"),
        rig.t(),
        &mut rig.ids,
    );
    rig.fx();
    rig.ev();
}

#[test]
fn content_update_while_invalid_writes_only_the_content() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    make_invalid(&mut rig, "p");
    rig.update("p", content_update("two")).unwrap();
    let (_, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file, "content.md");
    assert_eq!(files[0].bytes, b"two");
    assert_eq!(files[0].expected, Some(FileMark::Hash(hash_of(b"one"))));
}

#[test]
fn title_update_while_invalid_is_refused() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    make_invalid(&mut rig, "p");
    let error = rig.update("p", title_update(Some("t"))).unwrap_err();
    let PanelApiError::PanelFileInvalid { reason } = &error else {
        panic!("{error:?}");
    };
    assert!(!reason.is_empty());
    let text = error.to_string();
    assert!(text.starts_with("panel.json can't be used ("), "{text}");
    assert!(
        text.ends_with("), so the daemon doesn't rewrite it"),
        "{text}"
    );
    assert!(rig.fx().is_empty());
}

#[test]
fn failed_read_blocks_writes_and_rereads_after_5s() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    let revision = rig.get("p").0.revision;
    rig.outside("panels/p/panel.json");
    let failed_at = rig.now;
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Failed("denied".to_owned()),
        rig.t(),
        &mut rig.ids,
    );
    let (view, source) = rig.get("p");
    assert_eq!((view.revision, source.as_str()), (revision, "one"));
    assert_eq!(
        view.file_error.as_deref(),
        Some("Couldn't read .workspace/panels/p/panel.json (denied). Showing the last good revision. Changes can't be saved until it can be read.")
    );
    let refusal = PanelApiError::Unreadable {
        path: ".workspace/panels/p/panel.json".to_owned(),
        detail: "denied".to_owned(),
    };
    assert_eq!(
        rig.update("p", content_update("x")).unwrap_err(),
        refusal.clone()
    );
    assert_eq!(
        rig.store.remove(&space(), "p", rig.t()).unwrap_err(),
        refusal.clone()
    );
    assert!(saves(&rig.fx()).is_empty() && deletes(&rig.fx()).is_empty());

    rig.set(failed_at + 4_999);
    rig.store.tick(rig.t(), 0);
    assert!(reads(&rig.fx()).is_empty());
    rig.set(failed_at + 5_000);
    rig.store.tick(rig.t(), 0);
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.pair("p", found(md_json()), found(b"one"));
    let (view, _) = rig.get("p");
    assert!(view.revision > revision);
    assert_eq!(view.file_error, None);
    assert!(rig.update("p", content_update("x")).is_ok());
}

fn fail_save(rig: &mut Rig, ticket: SaveTicket, file: &'static str) {
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Failed {
                file,
                error: StoreError::Unavailable("busy".to_owned()),
            },
        },
        rig.t(),
    );
}

#[test]
fn a_pending_title_retry_never_rewrites_an_invalid_panel_json() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    let r = rig.update("p", title_update(Some("t"))).unwrap().revision;
    let (ticket, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files[0].file, "panel.json");
    fail_save(&mut rig, ticket, "panel.json");
    assert_eq!(
        rig.get("p").0.file_error.as_deref(),
        Some("Couldn't save .workspace/panels/p/panel.json (busy); retrying.")
    );
    make_invalid(&mut rig, "p");
    rig.tick(rig.timing.retry_ms + 1);
    assert!(saves(&rig.fx()).is_empty());
    assert_eq!(rig.get("p").0.dropped, Some(r));
}

#[test]
fn an_adopted_outside_edit_cancels_pending_saves() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    rig.update("p", content_update("mine")).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"theirs"));
    rig.fx();
    rig.tick(rig.timing.retry_ms + 1);
    assert!(saves(&rig.fx()).is_empty());
    rig.update("p", content_update("next")).unwrap();
    let (_, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].expected, Some(FileMark::Hash(hash_of(b"theirs"))));
}

#[test]
fn no_save_runs_while_a_read_has_failed() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    rig.update("p", content_update("two")).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    rig.outside("panels/p/panel.json");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Failed("denied".to_owned()),
        rig.t(),
        &mut rig.ids,
    );
    rig.fx();
    rig.tick(rig.timing.retry_ms + 1);
    assert!(saves(&rig.fx()).is_empty());
}

// ---- AC7

#[test]
fn same_key_returns_the_same_panel_without_new_work() {
    let mut rig = Rig::new();
    let mut create = create_of("a", Renderer::Markdown, "one");
    create.idempotency_key = Some("k".to_owned());
    let first = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    rig.finish_save();
    rig.fx();
    rig.ev();
    let mut again = create_of("b", Renderer::Markdown, "other");
    again.idempotency_key = Some("k".to_owned());
    let second = rig
        .store
        .create(&space(), again, rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(second.id, "a");
    assert_eq!(second.revision, first.revision);
    assert!(rig.fx().is_empty());
    assert!(rig.ev().is_empty());
    assert!(rig.store.get(&space(), "b").is_err());
}

#[test]
fn create_with_outcome_reports_new_and_repeat() {
    let mut rig = Rig::new();
    let mut create = create_of("a", Renderer::Markdown, "one");
    create.idempotency_key = Some("k".to_owned());
    let first = rig
        .store
        .create_with_outcome(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert!(first.created);
    assert_eq!(first.view.id, "a");
    rig.finish_save();
    let mut again = create_of("b", Renderer::Markdown, "other");
    again.idempotency_key = Some("k".to_owned());
    let second = rig
        .store
        .create_with_outcome(&space(), again, rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert!(!second.created);
    assert_eq!(second.view.id, "a");
    let plain = rig
        .store
        .create_with_outcome(
            &space(),
            create_of("c", Renderer::Markdown, "three"),
            rig.t(),
            0,
            &mut rig.ids,
        )
        .unwrap();
    assert!(plain.created);
}

#[test]
fn same_key_in_another_space_creates_a_new_panel() {
    let mut rig = Rig::new();
    let other = SpaceId("/work/other".to_owned());
    rig.store.add_space(&other, rig.t());
    rig.store.apply_listing(&other, Ok(None), rig.t());
    let mut create = create_of("a", Renderer::Markdown, "one");
    create.idempotency_key = Some("k".to_owned());
    rig.store
        .create(&space(), create.clone(), rig.t(), 0, &mut rig.ids)
        .unwrap();
    rig.fx();
    let view = rig
        .store
        .create(&other, create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(view.space, other);
    assert_eq!(saves(&rig.fx()).len(), 1);
}

#[test]
fn duplicate_keys_return_the_panel_whose_id_sorts_first() {
    let json = br#"{"version":1,"renderer":"markdown","idempotency_key":"k"}"#;
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["b", "c"]), rig.t());
    rig.fx();
    rig.pair("b", found(json), found(b"b"));
    rig.pair("c", found(json), found(b"c"));
    rig.store.close(&space(), "b", rig.t()).unwrap();
    rig.store
        .apply_listing(&space(), listing(&["a", "b", "c"]), rig.t());
    rig.fx();
    rig.pair("a", found(json), found(b"a"));
    let mut create = create_of("z", Renderer::Markdown, "new");
    create.idempotency_key = Some("k".to_owned());
    let view = rig
        .store
        .create(&space(), create.clone(), rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(view.id, "a");
    rig.store.close(&space(), "a", rig.t()).unwrap();
    let view = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(view.id, "c");
}

// ---- AC8

fn fill(rig: &mut Rig, count: usize) {
    for index in 0..count {
        rig.md(&format!("p{index:02}"), "x");
    }
    for (ticket, files) in saves(&rig.fx()) {
        rig.store.apply_saved(ticket, done(&files), rig.t());
    }
    rig.fx();
    rig.ev();
}

#[test]
fn the_101st_panel_is_refused_with_panel_limit() {
    let mut rig = Rig::new();
    fill(&mut rig, 100);
    let error = rig.create("extra", Renderer::Markdown, "x").unwrap_err();
    assert_eq!(
        error,
        PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        }
    );
    assert_eq!(
        error.to_string(),
        "the space already has 100 panels; the limit is 100"
    );
    assert!(rig.fx().is_empty());
    assert!(rig.ev().is_empty());
}

#[test]
fn create_after_a_removal_works() {
    let mut rig = Rig::new();
    fill(&mut rig, 100);
    rig.store.remove(&space(), "p00", rig.t()).unwrap();
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(ticket, done(&[]), rig.t());
    assert!(rig.create("extra", Renderer::Markdown, "x").is_ok());
}

#[test]
fn a_folder_without_panel_json_does_not_count_or_take_its_id() {
    let mut rig = Rig::new();
    let names: Vec<String> = (0..100).map(|n| format!("d{n:03}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    rig.store.apply_listing(&space(), listing(&refs), rig.t());
    rig.fx();
    for name in &refs[..99] {
        rig.pair(name, found(md_json()), found(b"x"));
    }
    rig.store.apply_read(
        &at("d099"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    assert!(rig.create("d099", Renderer::Markdown, "x").is_ok());
    assert_eq!(
        rig.create("extra", Renderer::Markdown, "x").unwrap_err(),
        PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        }
    );
}

#[test]
fn remove_compares_both_files_then_deletes_panel_json_first() {
    let mut rig = Rig::new();
    rig.md("p", "one");
    let written = rig.finish_save();
    rig.fx();
    let view = rig.store.remove(&space(), "p", rig.t()).unwrap();
    assert_eq!(view.state, PanelState::Removed);
    let fx = rig.fx();
    let (_, files) = deletes(&fx).remove(0);
    assert_eq!(
        files,
        [
            ("panel.json", FileMark::Hash(hash_of(&written[1].bytes))),
            ("content.md", FileMark::Hash(hash_of(b"one"))),
        ]
    );
    assert!(matches!(
        &fx[0],
        PanelEffect::Delete {
            at: PanelFolder::Workspace { .. },
            ..
        }
    ));
    let (ticket, _) = deletes(&fx).remove(0);
    rig.store.apply_deleted(ticket, done(&[]), rig.t());
    assert_eq!(lists(&rig.fx()), 1);
    assert_eq!(rig.get("p").0.state, PanelState::Removed);
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
    assert!(rig.create("p", Renderer::Markdown, "again").is_ok());
}

#[test]
fn create_into_a_folder_with_a_leftover_content_file_works() {
    let mut rig = Rig::new();
    rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
    rig.fx();
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    rig.md("x", "new");
    let (_, files) = saves(&rig.fx()).remove(0);
    assert_eq!(files[0].expected, None);
    assert_eq!(files[1].expected, Some(FileMark::Missing));
}

#[test]
fn a_remove_conflict_restores_the_panel_and_forgets_the_removal() {
    let mut rig = Rig::new();
    let revision = rig.mm("d", "x").revision;
    rig.finish_save();
    rig.fx();
    rig.verdict(
        "d",
        revision,
        Ok(DiagramVerdict::Failed(failure(FailureCode::Syntax))),
    );
    let before = rig.get("d").0;
    rig.ev();
    rig.store.remove(&space(), "d", rig.t()).unwrap();
    assert_eq!(rig.get("d").0.state, PanelState::Removed);
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    let after = rig.get("d").0;
    assert_eq!((after.state, after.error), (before.state, before.error));
    assert_eq!(reads(&rig.fx()), [("d".to_owned(), "panel.json")]);
    assert_eq!(changed(&rig.ev()).last().unwrap().2, PanelState::Failed);
}

const SYMLINK_REASON: &str = "the panel folder is a symlink; Combine doesn't follow it";

fn apply_kind(rig: &mut Rig, id: &str, kind: EntryKind) {
    let listing = DirListing {
        entries: vec![entry(id, kind)],
        truncated: false,
    };
    rig.store
        .apply_listing(&space(), Ok(Some(listing)), rig.t());
}

fn write_failed() -> SaveReport {
    SaveReport {
        written: Vec::new(),
        end: SaveEnd::Failed {
            file: "panel.json",
            error: StoreError::InvalidPath,
        },
    }
}

// #302: the store kept a live panel after its folder became a symlink.
#[test]
fn a_live_plugin_panel_leaves_when_its_folder_becomes_a_symlink_and_a_fresh_read_brings_it_back() {
    let json = br#"{"version":1,"plugin":"example@1/list"}"#;
    let mut rig = Rig::new();
    apply_kind(&mut rig, "p", EntryKind::Directory);
    rig.store
        .apply_read(&at("p"), "panel.json", found(json), rig.t(), &mut rig.ids);
    let before = rig.store.plugin_panels(&space());
    assert_eq!(before.len(), 1);
    // A read asked for before the listing answers after it.
    rig.outside("panels");
    rig.fx();
    rig.ev();

    apply_kind(&mut rig, "p", EntryKind::Symlink);
    let left = |rig: &Rig| {
        assert!(rig.store.plugin_panels(&space()).is_empty());
        let list = rig.store.list(&space()).unwrap();
        assert!(list.panels.is_empty() && list.closed.is_empty());
        assert_eq!(
            skipped_of(rig),
            [("p".to_owned(), SYMLINK_REASON.to_owned())]
        );
    };
    left(&rig);
    assert!(rig
        .ev()
        .iter()
        .any(|event| matches!(event, PanelEvent::PluginChanged { panel, .. } if panel == "p")));
    for late in [PanelRead::Failed("a symlink".to_owned()), found(json)] {
        rig.store
            .apply_read(&at("p"), "panel.json", late, rig.t(), &mut rig.ids);
        left(&rig);
    }
    rig.tick(60_000);
    assert!(reads(&rig.fx()).is_empty(), "a symlink is never read");

    apply_kind(&mut rig, "p", EntryKind::Directory);
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    assert!(rig.store.plugin_panels(&space()).is_empty());
    rig.store
        .apply_read(&at("p"), "panel.json", found(json), rig.t(), &mut rig.ids);
    let after = rig.store.plugin_panels(&space());
    assert_eq!(after.len(), 1);
    assert!(after[0].revision > before[0].revision);
    assert!(skipped_of(&rig).is_empty());
}

#[test]
fn a_static_panel_whose_folder_becomes_a_symlink_is_noted_as_removed() {
    let mut rig = Rig::new();
    let revision = rig.saved("p", "one").revision;
    rig.store.take_events_and_notes();
    apply_kind(&mut rig, "p", EntryKind::Symlink);
    let (events, notes) = rig.store.take_events_and_notes();
    assert_eq!(
        changed(&events),
        [("p".to_owned(), revision, PanelState::Removed)]
    );
    assert_eq!(notes.len(), 1);
    assert!(
        matches!(&notes[0].event, BuiltIn::PanelRemoved { panel, .. } if panel == "p"),
        "{notes:?}"
    );
    apply_kind(&mut rig, "p", EntryKind::Directory);
    rig.pair("p", PanelRead::Missing, PanelRead::Missing);
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
}

#[test]
fn a_closed_panel_whose_folder_becomes_a_symlink_leaves_the_closed_list() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    rig.store.close(&space(), "p", rig.t()).unwrap();
    assert_eq!(rig.store.list(&space()).unwrap().closed.len(), 1);
    apply_kind(&mut rig, "p", EntryKind::Symlink);
    assert!(rig.store.list(&space()).unwrap().closed.is_empty());
}

#[test]
fn a_symlinked_folder_drops_its_panel_only_once_a_running_save_ends() {
    for returned in [false, true] {
        let mut rig = Rig::new();
        rig.saved("p", "one");
        rig.update("p", content_update("two")).unwrap();
        let (ticket, _) = saves(&rig.fx()).remove(0);
        apply_kind(&mut rig, "p", EntryKind::Symlink);
        assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 1);
        if returned {
            apply_kind(&mut rig, "p", EntryKind::Directory);
        }
        rig.fx();
        rig.store.apply_saved(ticket, write_failed(), rig.t());
        let panels = rig.store.list(&space()).unwrap().panels.len();
        assert_eq!(panels, usize::from(returned));
        assert_eq!(reads(&rig.fx()).len(), usize::from(returned));
        assert_eq!(skipped_of(&rig).is_empty(), returned);
    }
}

#[test]
fn a_symlink_made_and_deleted_during_a_failing_save_leaves_the_id_free() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    rig.update("p", content_update("two")).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    apply_kind(&mut rig, "p", EntryKind::Symlink);
    rig.store.apply_listing(&space(), listing(&[]), rig.t());
    rig.fx();
    rig.store.apply_saved(ticket, write_failed(), rig.t());
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
    assert!(skipped_of(&rig).is_empty());
    assert!(rig.create("p", Renderer::Markdown, "again").is_ok());
}

fn conflicted(rig: &mut Rig) -> u64 {
    let r = rig.md("x", "ours").revision;
    let (ticket, _) = saves(&rig.fx()).remove(0);
    rig.ev();
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    r
}

fn conflict_checks(rig: &mut Rig, r: u64) {
    let fx = rig.fx();
    let expected = String::from(
        "the panel x of /work/app isn't created: .workspace/panels/x already holds a panel's files; the folder is read instead"
    );
    assert_eq!(logs(&fx), [expected]);
    assert_eq!(reads(&fx), [("x".to_owned(), "panel.json")]);
    assert!(saves(&fx).is_empty() && deletes(&fx).is_empty() && lists(&fx) == 0);
    let events = rig.ev();
    assert!(changed(&events).contains(&("x".to_owned(), r, PanelState::Removed)));
    let (view, source) = rig.get("x");
    assert_eq!(
        (view.state, view.revision, source.as_str()),
        (PanelState::Removed, r, "")
    );
    assert_eq!(
        rig.create("x", Renderer::Markdown, "again").unwrap_err(),
        PanelApiError::IdTaken { id: "x".to_owned() }
    );
}

#[test]
fn a_create_save_that_finds_a_panel_json_drops_the_record_and_reads_the_folder() {
    // case a: a view panel is there
    let mut rig = Rig::new();
    let r = conflicted(&mut rig);
    conflict_checks(&mut rig, r);
    rig.fx();
    rig.pair("x", found(md_json()), found(b"theirs"));
    let (view, source) = rig.get("x");
    assert_eq!(view.lifetime, Lifetime::Persistent);
    assert_eq!(
        (view.state, source.as_str()),
        (PanelState::Validated, "theirs")
    );
    assert!(view.revision > r);
    assert!(saves(&rig.fx()).is_empty());
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 1);

    // case b: something that is not a view panel is there
    let mut rig = Rig::new();
    let r = conflicted(&mut rig);
    conflict_checks(&mut rig, r);
    rig.fx();
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        found(br#"{"version":1}"#),
        rig.t(),
        &mut rig.ids,
    );
    assert!(reads(&rig.fx()).is_empty());
    let list = rig.store.list(&space()).unwrap();
    assert_eq!(list.skipped.len(), 1);
    assert_eq!(
        (
            list.skipped[0].panel.as_str(),
            list.skipped[0].reason.as_str()
        ),
        ("x", "not a view panel")
    );
    let (view, _) = rig.get("x");
    assert_eq!((view.state, view.revision), (PanelState::Removed, r));
    assert_eq!(
        rig.create("x", Renderer::Markdown, "again").unwrap_err(),
        PanelApiError::IdTaken { id: "x".to_owned() }
    );
}

// ---- AC9 (Persistent half), AC11, AC12, fallback reads, loading

#[test]
fn close_of_a_persistent_panel_keeps_files_and_reports_removed() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    let view = rig.store.close(&space(), "p", rig.t()).unwrap();
    assert_eq!(view.state, PanelState::Removed);
    let fx = rig.fx();
    assert!(saves(&fx).is_empty() && deletes(&fx).is_empty());
    assert_eq!(changed(&rig.ev())[0].2, PanelState::Removed);
    let list = rig.store.list(&space()).unwrap();
    assert_eq!(list.panels.len(), 1);
    assert_eq!(list.panels[0].state, PanelState::Removed);
    assert_eq!(rig.get("p").1, "");
    assert_eq!(
        rig.store.close(&space(), "p", rig.t()).unwrap().state,
        PanelState::Removed
    );
    assert_eq!(
        rig.update("p", content_update("x")).unwrap_err(),
        PanelApiError::Removed { id: "p".to_owned() }
    );
}

#[test]
fn outside_edit_revives_a_closed_persistent_panel() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    rig.store.close(&space(), "p", rig.t()).unwrap();
    let closed = rig.get("p").0.revision;
    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"back"));
    let (view, source) = rig.get("p");
    assert_eq!(
        (view.state, source.as_str()),
        (PanelState::Validated, "back")
    );
    assert!(view.revision > closed);
    assert!(rig.store.list(&space()).unwrap().closed.is_empty());
}

#[test]
fn removed_ids_are_remembered_up_to_1000() {
    let mut rig = Rig::new();
    for index in 0..1_001 {
        let id = format!("p{index}");
        rig.md(&id, "x");
        rig.finish_save();
        rig.store.remove(&space(), &id, rig.t()).unwrap();
        let (ticket, _) = deletes(&rig.fx()).remove(0);
        rig.store.apply_deleted(ticket, done(&[]), rig.t());
        rig.fx();
    }
    assert_eq!(
        rig.store.get(&space(), "p0").unwrap_err(),
        PanelApiError::UnknownPanel {
            id: "p0".to_owned()
        }
    );
    for id in ["p1", "p1000"] {
        let (view, source) = rig.get(id);
        assert_eq!((view.state, source.as_str()), (PanelState::Removed, ""));
    }
}

#[test]
fn create_refuses_a_source_that_cannot_fit_one_frame() {
    let mut rig = Rig::new();
    let content = "\u{1}".repeat(204_800);
    let error = rig.create("p", Renderer::Markdown, &content).unwrap_err();
    let PanelApiError::TooLarge { encoded } = error else {
        panic!("{error:?}");
    };
    assert!(encoded > 1_048_576);
    assert_eq!(
        error.to_string(),
        format!("the source can't be sent in one frame: its panel reply would be {encoded} bytes; the limit is 1048576")
    );
    assert!(rig.fx().is_empty() && rig.ev().is_empty());
}

#[test]
fn outside_content_that_cannot_fit_fails_too_large_with_an_empty_source() {
    let mut rig = Rig::new();
    rig.store.apply_listing(&space(), listing(&["p"]), rig.t());
    rig.fx();
    rig.pair(
        "p",
        found(md_json()),
        found("\u{1}".repeat(204_800).as_bytes()),
    );
    let (view, source) = rig.get("p");
    assert_eq!(view.state, PanelState::Failed);
    let error = view.error.unwrap();
    assert_eq!(error.code, "too_large");
    assert!(error
        .message
        .starts_with("the source can't be sent in one frame: its panel reply would be "));
    assert!(error.message.ends_with(" bytes; the limit is 1048576"));
    assert_eq!(source, "");
    assert!(panel_reply_len(&space(), "p", Renderer::Markdown, "") <= 1_048_576);
}

#[test]
fn too_large_reads_fail_with_the_read_size() {
    let mut rig = Rig::new();
    rig.store.apply_listing(&space(), listing(&["p"]), rig.t());
    rig.fx();
    rig.pair(
        "p",
        found(md_json()),
        PanelRead::TooLarge { size: 2_000_000 },
    );
    let error = rig.get("p").0.error.unwrap();
    assert_eq!(
        error.message,
        "the source is 2000000 bytes; the limit is 204800"
    );
    assert_eq!(rig.get("p").1, "");
}

#[test]
fn a_fallback_read_makes_the_panel_read_only() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    rig.outside("panels/p/content.md");
    rig.pair("p", fallback(md_json()), fallback(b"copy"));
    let (view, source) = rig.get("p");
    assert!(view.read_only);
    assert_eq!(
        (view.state, source.as_str()),
        (PanelState::Validated, "copy")
    );
    rig.fx();
    assert_eq!(
        rig.update("p", content_update("x")).unwrap_err(),
        PanelApiError::ReadOnly
    );
    assert_eq!(
        rig.store.remove(&space(), "p", rig.t()).unwrap_err(),
        PanelApiError::ReadOnly
    );
    assert_eq!(
        rig.store.pin(&space(), "p", rig.t()).unwrap_err(),
        PanelApiError::ReadOnly
    );
    assert_eq!(
        PanelApiError::ReadOnly.to_string(),
        "the panel's folder is read-only; its files can't be changed"
    );
    assert!(rig.fx().is_empty());
    assert_eq!(
        rig.store.close(&space(), "p", rig.t()).unwrap().state,
        PanelState::Removed
    );
}

#[test]
fn a_project_read_clears_read_only() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    rig.outside("panels/p/content.md");
    rig.pair("p", fallback(md_json()), fallback(b"copy"));
    assert!(rig.get("p").0.read_only);
    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"copy"));
    assert!(!rig.get("p").0.read_only);
    assert!(rig.update("p", content_update("x")).is_ok());
}

#[test]
fn create_waits_for_every_first_read() {
    let mut rig = Rig::new();
    let mut fresh = started_store(rig.timing);
    fresh.add_space(&space(), rig.t());
    fresh.apply_listing(&space(), listing(&["x"]), rig.t());
    fresh.take_effects();
    let gate = |store: &mut PanelStore, ids: &mut Counter| {
        store
            .create(
                &space(),
                create_of("y", Renderer::Markdown, "a"),
                Millis(0),
                0,
                ids,
            )
            .unwrap_err()
    };
    assert_eq!(gate(&mut fresh, &mut rig.ids), PanelApiError::SpaceLoading);
    fresh.apply_read(
        &at("x"),
        "panel.json",
        found(md_json()),
        Millis(0),
        &mut rig.ids,
    );
    assert_eq!(
        reads(&fresh.take_effects()),
        [("x".to_owned(), "content.md")]
    );
    assert_eq!(gate(&mut fresh, &mut rig.ids), PanelApiError::SpaceLoading);
    fresh.apply_read(&at("x"), "content.md", found(b"c"), Millis(0), &mut rig.ids);
    assert!(fresh
        .create(
            &space(),
            create_of("y", Renderer::Markdown, "a"),
            Millis(0),
            0,
            &mut rig.ids
        )
        .is_ok());
}

#[test]
fn a_failed_listing_refuses_create_until_a_listing_succeeds() {
    let mut rig = Rig::new();
    let mut store = started_store(rig.timing);
    store.add_space(&space(), rig.t());
    store.take_effects();
    store.apply_listing(
        &space(),
        Err(StoreError::Unavailable("boom".to_owned())),
        rig.t(),
    );
    let error = store
        .create(
            &space(),
            create_of("p", Renderer::Markdown, "a"),
            rig.t(),
            0,
            &mut rig.ids,
        )
        .unwrap_err();
    assert_eq!(
        error,
        PanelApiError::ListingFailed {
            detail: "boom".to_owned()
        }
    );
    assert!(store.take_effects().is_empty());
    let list = store.list(&space()).unwrap();
    assert_eq!(
        list.error.as_deref(),
        Some("Couldn't list .workspace/panels (boom)")
    );
    assert!(store
        .next_deadline()
        .is_some_and(|d| d <= rig.t().saturating_add(Millis(rig.timing.retry_ms))));
    store.tick(Millis(rig.now + rig.timing.retry_ms - 1), 0);
    assert_eq!(lists(&store.take_effects()), 0);
    store.tick(Millis(rig.now + rig.timing.retry_ms), 0);
    assert_eq!(lists(&store.take_effects()), 1);
    store.apply_listing(&space(), Ok(None), rig.t());
    assert!(store
        .create(
            &space(),
            create_of("p", Renderer::Markdown, "a"),
            rig.t(),
            0,
            &mut rig.ids
        )
        .is_ok());
    assert_eq!(store.list(&space()).unwrap().error, None);
}

#[test]
fn unknown_ids_while_loading_are_space_loading() {
    let mut rig = Rig::new();
    let mut store = started_store(rig.timing);
    store.add_space(&space(), rig.t());
    store.apply_listing(&space(), listing(&["x"]), rig.t());
    assert_eq!(
        store.get(&space(), "zzz").unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(
        store
            .update(
                &space(),
                "zzz",
                content_update("a"),
                rig.t(),
                0,
                &mut rig.ids
            )
            .unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(
        store.close(&space(), "zzz", rig.t()).unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(
        store.pin(&space(), "zzz", rig.t()).unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(
        store.list(&space()).unwrap_err(),
        PanelApiError::SpaceLoading
    );

    assert_eq!(
        rig.store.get(&space(), "zzz").unwrap_err(),
        PanelApiError::UnknownPanel {
            id: "zzz".to_owned()
        }
    );
    let other = SpaceId("/nowhere".to_owned());
    assert_eq!(
        rig.store.get(&other, "p").unwrap_err(),
        PanelApiError::UnknownSpace
    );
}

#[test]
fn close_and_pin_on_a_space_that_failed_to_list_answer_the_listing_text() {
    let rig = Rig::new();
    let mut store = started_store(rig.timing);
    store.add_space(&space(), rig.t());
    store.take_effects();
    store.apply_listing(
        &space(),
        Err(StoreError::Unavailable("boom".to_owned())),
        rig.t(),
    );
    let expected = PanelApiError::ListingFailed {
        detail: "boom".to_owned(),
    };
    let close = store.close(&space(), "zzz", rig.t()).unwrap_err();
    let pin = store.pin(&space(), "zzz", rig.t()).unwrap_err();
    assert_eq!(close, expected);
    assert_eq!(pin, expected);
    assert_eq!(
        close.to_string(),
        "the space's panels couldn't be listed: boom"
    );
}

#[test]
fn pin_refuses_before_it_does_anything() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    assert_eq!(
        rig.store.pin(&space(), "p", rig.t()).unwrap_err(),
        PanelApiError::NotScratch { id: "p".to_owned() }
    );
    assert_eq!(
        PanelApiError::NotScratch { id: "p".to_owned() }.to_string(),
        "the panel p is already in .workspace/"
    );
    rig.store.close(&space(), "p", rig.t()).unwrap();
    assert_eq!(
        rig.store.pin(&space(), "p", rig.t()).unwrap_err(),
        PanelApiError::Removed { id: "p".to_owned() }
    );
    assert_eq!(
        rig.store.pin(&space(), "q", rig.t()).unwrap_err(),
        PanelApiError::UnknownPanel { id: "q".to_owned() }
    );
}

#[test]
fn listing_reads_the_first_100_and_notes_the_rest() {
    let mut rig = Rig::new();
    let mut store = started_store(rig.timing);
    store.add_space(&space(), rig.t());
    store.take_effects();
    let mut entries: Vec<ListedEntry> = (0..101)
        .map(|n| entry(&format!("d{n:03}"), EntryKind::Directory))
        .collect();
    entries.push(entry("link", EntryKind::Symlink));
    entries.push(entry(".hidden", EntryKind::Directory));
    entries.push(entry("a-file", EntryKind::File));
    store.apply_listing(
        &space(),
        Ok(Some(DirListing {
            entries,
            truncated: true,
        })),
        rig.t(),
    );
    let read = reads(&store.take_effects());
    assert_eq!(read.len(), 100);
    assert_eq!(read[0].0, "d000");
    let list = {
        for (name, _) in &read {
            store.apply_read(
                &at(name),
                "panel.json",
                PanelRead::Missing,
                rig.t(),
                &mut rig.ids,
            );
        }
        store.list(&space()).unwrap()
    };
    assert_eq!(
        list.error.as_deref(),
        Some(".workspace/panels has more than 256 entries; only some were read; .workspace/panels has more than 100 panel folders; only the first 100 by name were read")
    );
    assert!(list.skipped.iter().any(|s| s.panel == "link"));
    assert!(store
        .create(
            &space(),
            create_of("n", Renderer::Markdown, "x"),
            rig.t(),
            0,
            &mut rig.ids
        )
        .is_err());
    assert!(store
        .take_events()
        .iter()
        .any(|e| matches!(e, PanelEvent::Listing { .. })));
}

#[test]
fn api_errors_display_their_texts() {
    let cases = [
        (PanelApiError::UnknownSpace, "the host lists no such space"),
        (
            PanelApiError::SpaceLoading,
            "the space's panels are still being read; try again",
        ),
        (
            PanelApiError::UnknownPanel { id: "a".into() },
            "the space has no panel a",
        ),
        (
            PanelApiError::Removed { id: "a".into() },
            "the panel a was removed",
        ),
        (
            PanelApiError::InvalidId { why: "w".into() },
            "the panel ID isn't valid: w",
        ),
        (
            PanelApiError::IdTaken { id: "a".into() },
            "the space already has a panel folder a",
        ),
        (
            PanelApiError::InvalidField {
                field: "update",
                rule: "must change the content or the title, or a web panel's hosts".into(),
            },
            "update must change the content or the title, or a web panel's hosts",
        ),
        (
            PanelApiError::ReadOnly,
            "the panel's folder is read-only; its files can't be changed",
        ),
        (
            PanelApiError::PanelLimit {
                count: 100,
                limit: 100,
            },
            "the space already has 100 panels; the limit is 100",
        ),
        (
            PanelApiError::TooLarge { encoded: 9 },
            "the source can't be sent in one frame: its panel reply would be 9 bytes; the limit is 1048576",
        ),
        (
            PanelApiError::NotScratch { id: "a".into() },
            "the panel a is already in .workspace/",
        ),
        (
            PanelApiError::ListingFailed {
                detail: "boom".into(),
            },
            "the space's panels couldn't be listed: boom",
        ),
        (
            PanelApiError::ScratchListingFailed {
                detail: "gone".into(),
            },
            "the scratch panels couldn't be listed: gone",
        ),
        (
            PanelApiError::PanelFileInvalid {
                reason: "bad".into(),
            },
            "panel.json can't be used (bad), so the daemon doesn't rewrite it",
        ),
        (
            PanelApiError::Unreadable {
                path: ".workspace/panels/p/panel.json".into(),
                detail: "denied".into(),
            },
            "couldn't read .workspace/panels/p/panel.json (denied), so the panel isn't changed until it can be read",
        ),
        (
            PanelApiError::InvalidPluginField {
                field: "content",
                why: "a plugin panel has no content; its data comes from its loader".into(),
            },
            "a plugin panel has no content; its data comes from its loader",
        ),
        (PanelApiError::Stopped, "the server has stopped"),
    ];
    for (error, text) in cases {
        assert_eq!(error.to_string(), text);
    }
}

#[test]
fn field_rules_refuse_before_any_work() {
    let mut rig = Rig::new();
    let mut create = create_of("p", Renderer::Markdown, "x");
    create.title = Some(String::new());
    let error = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "title must be a string of 1 to 1024 bytes with no control characters"
    );
    assert_eq!(
        rig.update(
            "q",
            PanelUpdate {
                content: None,
                title: None
            }
        )
        .unwrap_err(),
        PanelApiError::UnknownPanel { id: "q".to_owned() }
    );
    rig.saved("p", "x");
    assert_eq!(
        rig.update(
            "p",
            PanelUpdate {
                content: None,
                title: None
            }
        )
        .unwrap_err()
        .to_string(),
        "update must change the content or the title, or a web panel's hosts"
    );
    assert!(rig.fx().is_empty());
}

#[test]
fn create_refuses_a_256_byte_id() {
    let mut rig = Rig::new();
    let create = create_of(&"a".repeat(256), Renderer::Markdown, "x");
    let error = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap_err();
    assert_eq!(
        error,
        PanelApiError::InvalidId {
            why: "a panel ID can be at most 255 bytes".to_owned()
        }
    );
    assert_eq!(
        error.to_string(),
        "the panel ID isn't valid: a panel ID can be at most 255 bytes"
    );
    assert!(rig.fx().is_empty());
    let create = create_of(&"a".repeat(255), Renderer::Markdown, "x");
    rig.store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
}

#[test]
fn create_refuses_an_invalid_placement_and_stores_a_valid_one() {
    let mut rig = Rig::new();
    let mut create = create_of("p", Renderer::Markdown, "x");
    create.placement = Some("a\nb".to_owned());
    let error = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "placement must be a tile ID of 1 to 256 bytes with no control characters"
    );
    assert!(rig.fx().is_empty());
    let mut create = create_of("p", Renderer::Markdown, "x");
    create.placement = Some("main".to_owned());
    rig.store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap();
    let (_, files) = saves(&rig.fx()).remove(0);
    let panel = files.iter().find(|file| file.file == "panel.json").unwrap();
    assert!(String::from_utf8_lossy(&panel.bytes).contains("\"placement\": \"main\""));
}

// ---- scratch panels (A2)

const EVERY: u64 = 3_600_000;
const DAY: u64 = 86_400_000;
const T: u64 = 1_000;

fn sdir(id: &str) -> ScratchDir {
    ScratchDir {
        key: space().sha256_hex(),
        panel: id.to_owned(),
    }
}

fn meta_json(changed_at_ms: u64) -> Vec<u8> {
    encode_scratch_meta(&space(), changed_at_ms)
}

fn scratch_of(id: &str, content: &str) -> PanelCreate {
    let mut create = create_of(id, Renderer::Markdown, content);
    create.lifetime = Lifetime::Scratch;
    create
}

fn scratch_saves(effects: &[PanelEffect]) -> Vec<(SaveTicket, ScratchDir, Vec<FileWrite>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Save {
                ticket,
                at: PanelFolder::Scratch(dir),
                files,
            } => Some((*ticket, dir.clone(), files.clone())),
            _ => None,
        })
        .collect()
}

fn scratch_deletes(effects: &[PanelEffect]) -> Vec<(SaveTicket, ScratchDir)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Delete {
                ticket,
                at: PanelFolder::Scratch(dir),
                files,
            } => {
                assert!(files.is_empty());
                Some((*ticket, dir.clone()))
            }
            _ => None,
        })
        .collect()
}

fn workspace_saves(effects: &[PanelEffect]) -> Vec<(SaveTicket, Vec<FileWrite>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Save {
                ticket,
                at: PanelFolder::Workspace { .. },
                files,
            } => Some((*ticket, files.clone())),
            _ => None,
        })
        .collect()
}

fn skipped_of(rig: &Rig) -> Vec<(String, String)> {
    rig.store
        .list(&space())
        .unwrap()
        .skipped
        .into_iter()
        .map(|skip| (skip.panel, skip.reason))
        .collect()
}

fn open_skip(id: &str) -> Vec<(String, String)> {
    vec![(id.to_owned(), SCRATCH_ID_OPEN.to_owned())]
}

fn has_listing(events: &[PanelEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, PanelEvent::Listing { .. }))
}

impl Rig {
    fn screate(&mut self, id: &str, content: &str, wall: u64) -> Result<PanelView, PanelApiError> {
        self.store.create(
            &space(),
            scratch_of(id, content),
            self.t(),
            wall,
            &mut self.ids,
        )
    }

    /// Creates a Scratch Markdown panel and applies its Save.
    fn ssaved(&mut self, id: &str, content: &str, wall: u64) -> PanelView {
        let view = self.screate(id, content, wall).unwrap();
        self.finish_save();
        self.fx();
        self.ev();
        view
    }

    fn supdate(
        &mut self,
        id: &str,
        update: PanelUpdate,
        wall: u64,
    ) -> Result<PanelView, PanelApiError> {
        self.store
            .update(&space(), id, update, self.t(), wall, &mut self.ids)
    }

    fn sweep(&mut self, now: u64, wall: u64) -> Vec<PanelEffect> {
        self.set(now);
        self.store.tick(self.t(), wall);
        self.fx()
    }

    /// A loaded space whose scratch folders `(id, changed_at_ms)` were read at start.
    fn from_scratch(items: &[(&str, u64)]) -> Rig {
        let timing = PanelTiming::default();
        let mut rig = Rig {
            store: PanelStore::new(timing),
            ids: Counter(1_000),
            now: 10_000,
            timing,
        };
        rig.store.start(rig.t());
        rig.store.add_space(&space(), rig.t());
        rig.store.apply_listing(&space(), Ok(None), rig.t());
        let dirs = items.iter().map(|(id, _)| sdir(id)).collect();
        rig.store.apply_scratch_listing(
            Ok(ScratchListing {
                dirs,
                truncated: false,
            }),
            rig.t(),
        );
        for (id, at) in items {
            let now = rig.t();
            let folder = PanelFolder::Scratch(sdir(id));
            rig.store.apply_read(
                &folder,
                "scratch.json",
                found(&meta_json(*at)),
                now,
                &mut rig.ids,
            );
            rig.store
                .apply_read(&folder, "panel.json", found(md_json()), now, &mut rig.ids);
            rig.store.apply_read(
                &folder,
                "content.md",
                found(id.as_bytes()),
                now,
                &mut rig.ids,
            );
        }
        rig.fx();
        rig.ev();
        rig
    }

    /// A scratch panel `x` open while the folder `panels/x` appeared outside. Returns every
    /// effect taken on the way.
    fn shadowed() -> (Rig, Vec<PanelEffect>) {
        let mut rig = Rig::new();
        rig.ssaved("x", "s1", T);
        rig.store
            .apply_change(&space(), "panels/x/panel.json", rig.t());
        rig.store.apply_change(&space(), "panels", rig.t());
        rig.tick(rig.timing.debounce_ms);
        let mut all = rig.fx();
        rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
        all.extend(rig.fx());
        (rig, all)
    }
}

fn no_workspace_read_of(effects: &[PanelEffect], id: &str) {
    assert!(
        reads(effects).iter().all(|(panel, _)| panel != id),
        "{effects:?}"
    );
}

#[test]
fn scratch_create_saves_scratch_json_first_under_the_space_key() {
    let mut rig = Rig::new();
    let view = rig.screate("x", "hello", 5_000).unwrap();
    assert_eq!(view.lifetime, Lifetime::Scratch);
    let fx = rig.fx();
    let mut all = scratch_saves(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    let (_, dir, files) = all.remove(0);
    assert_eq!(dir, sdir("x"));
    assert_eq!(dir.key, space().sha256_hex());
    let names: Vec<&str> = files.iter().map(|f| f.file).collect();
    assert_eq!(names, ["scratch.json", "content.md", "panel.json"]);
    assert!(files.iter().all(|f| f.expected.is_none()));
    assert_eq!(files[0].bytes, meta_json(5_000));
    assert!(workspace_saves(&fx).is_empty());
}

#[test]
fn scratch_panel_expires_7_days_after_its_last_change() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    assert!(scratch_deletes(&rig.sweep(20_000, T + SCRATCH_TTL_MS - 1)).is_empty());
    let fx = rig.sweep(20_000 + EVERY, T + SCRATCH_TTL_MS);
    assert_eq!(scratch_deletes(&fx).len(), 1);
    assert_eq!(scratch_deletes(&fx)[0].1, sdir("x"));
    assert_eq!(
        rig.ev()
            .iter()
            .filter(|e| matches!(
                e,
                PanelEvent::Changed {
                    state: PanelState::Removed,
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(rig.get("x").0.state, PanelState::Removed);
}

#[test]
fn a_scratch_panel_created_this_run_expires_without_a_restart() {
    let mut rig = Rig::new();
    assert!(scratch_deletes(&rig.sweep(20_000, 0)).is_empty());
    rig.ssaved("x", "a", 50_000);
    assert!(scratch_deletes(&rig.sweep(20_000 + EVERY, 50_000 + SCRATCH_TTL_MS - 1)).is_empty());
    let fx = rig.sweep(20_000 + 2 * EVERY, 50_000 + SCRATCH_TTL_MS);
    assert_eq!(scratch_deletes(&fx).len(), 1);
}

#[test]
fn update_restamps_changed_at() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.supdate("x", content_update("b"), T + 9_000).unwrap();
    let fx = rig.fx();
    let (_, dir, files) = scratch_saves(&fx).remove(0);
    assert_eq!(dir, sdir("x"));
    let names: Vec<&str> = files.iter().map(|f| f.file).collect();
    assert_eq!(names, ["scratch.json", "content.md"]);
    assert_eq!(files[0].bytes, meta_json(T + 9_000));
    rig.supdate("x", title_update(Some("t")), T + 9_500)
        .unwrap();
}

#[test]
fn an_update_on_day_6_prevents_expiry_on_day_7() {
    let mut rig = Rig::from_scratch(&[("x", T)]);
    rig.supdate("x", content_update("n"), T + 6 * DAY).unwrap();
    rig.finish_save();
    rig.fx();
    assert!(scratch_deletes(&rig.sweep(20_000, T + 7 * DAY + 1)).is_empty());
    let fx = rig.sweep(20_000 + EVERY, T + 13 * DAY + 1);
    assert_eq!(scratch_deletes(&fx).len(), 1);
}

#[test]
fn close_deletes_a_scratch_panel_and_reports_removed() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    let view = rig.store.close(&space(), "x", rig.t()).unwrap();
    assert_eq!(view.state, PanelState::Removed);
    assert_eq!(view.lifetime, Lifetime::Scratch);
    let fx = rig.fx();
    assert_eq!(
        scratch_deletes(&fx),
        [(scratch_deletes(&fx)[0].0, sdir("x"))]
    );
    assert_eq!(rig.get("x").0.state, PanelState::Removed);
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
    assert!(changed(&rig.ev())
        .iter()
        .any(|(_, _, state)| *state == PanelState::Removed));
}

#[test]
fn pin_writes_into_workspace_then_deletes_scratch() {
    let mut rig = Rig::new();
    let before = rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    let (ticket, files) = workspace_saves(&fx).remove(0);
    assert_eq!(files[0].file, "content.md");
    assert_eq!(files[0].expected, None);
    assert_eq!(files[1].file, "panel.json");
    assert_eq!(files[1].expected, Some(FileMark::Missing));
    assert!(scratch_deletes(&fx).is_empty());
    let view = rig.get("x").0;
    assert_eq!(view.lifetime, Lifetime::Persistent);
    assert_eq!(view.revision, before.revision);
    assert_eq!(view.state, before.state);
    rig.store.apply_saved(ticket, done(&files), rig.t());
    let fx = rig.fx();
    assert_eq!(scratch_deletes(&fx).len(), 1);
    assert_eq!(scratch_deletes(&fx)[0].1, sdir("x"));
    assert_eq!(rig.get("x").0.lifetime, Lifetime::Persistent);
}

#[test]
fn pin_is_refused_when_a_symlink_appears_at_the_panel_folder() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.apply_listing(
        &space(),
        Ok(Some(DirListing {
            entries: vec![entry("x", EntryKind::Symlink)],
            truncated: false,
        })),
        rig.t(),
    );
    rig.fx();
    let error = rig.store.pin(&space(), "x", rig.t()).unwrap_err();
    assert_eq!(error, PanelApiError::IdTaken { id: "x".to_owned() });
    assert_eq!(
        combined::core::panel_error_code(&error),
        combine_protocol::ErrorCode::InvalidRequest
    );
    assert_eq!(error.to_string(), "the space already has a panel folder x");
    assert!(rig.fx().is_empty(), "a refused pin must start no file work");
    assert_eq!(rig.get("x").0.lifetime, Lifetime::Scratch);
}

#[test]
fn pin_of_a_persistent_panel_is_not_scratch() {
    let mut rig = Rig::new();
    rig.saved("p", "one");
    assert_eq!(
        rig.store.pin(&space(), "p", rig.t()).unwrap_err(),
        PanelApiError::NotScratch { id: "p".to_owned() }
    );
    assert!(rig.fx().is_empty());
}

#[test]
fn scratch_folder_without_valid_scratch_json_is_never_swept() {
    let timing = PanelTiming::default();
    let mut store = started_store(timing);
    let mut ids = Counter(1);
    store.add_space(&space(), Millis(0));
    store.apply_listing(&space(), Ok(None), Millis(0));
    store.take_effects();
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("a"), sdir("b")],
            truncated: false,
        }),
        Millis(0),
    );
    store.apply_read(
        &PanelFolder::Scratch(sdir("a")),
        "scratch.json",
        PanelRead::Missing,
        Millis(0),
        &mut ids,
    );
    store.apply_read(
        &PanelFolder::Scratch(sdir("b")),
        "scratch.json",
        found(b"{"),
        Millis(0),
        &mut ids,
    );
    store.take_effects();
    for n in 0..3 {
        store.tick(Millis(n * EVERY), 100 * DAY);
        assert!(scratch_deletes(&store.take_effects()).is_empty());
    }
}

#[test]
fn a_pinned_panel_is_never_swept() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    rig.finish_save();
    rig.fx();
    let revision = rig.get("x").0.revision;
    rig.ev();
    assert!(scratch_deletes(&rig.sweep(20_000, T + 8 * DAY)).is_empty());
    let view = rig.get("x").0;
    assert_eq!(
        (view.lifetime, view.revision),
        (Lifetime::Persistent, revision)
    );
    assert!(rig.ev().is_empty());
}

#[test]
fn a_sweep_skips_a_pin_in_flight() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, files) = workspace_saves(&rig.fx()).remove(0);
    assert!(scratch_deletes(&rig.sweep(20_000, T + SCRATCH_TTL_MS + 1)).is_empty());
    rig.store.apply_saved(ticket, done(&files), rig.t());
    assert_eq!(scratch_deletes(&rig.fx()).len(), 1);
    assert!(scratch_deletes(&rig.sweep(20_000 + EVERY, T + 2 * SCRATCH_TTL_MS)).is_empty());
}

#[test]
fn close_remove_and_pin_clear_the_stamp() {
    for how in ["close", "remove", "pin"] {
        let mut rig = Rig::new();
        rig.ssaved("x", "a", T);
        match how {
            "close" => {
                rig.store.close(&space(), "x", rig.t()).unwrap();
            }
            "remove" => {
                rig.store.remove(&space(), "x", rig.t()).unwrap();
            }
            _ => {
                rig.store.pin(&space(), "x", rig.t()).unwrap();
                rig.finish_save();
            }
        }
        rig.fx();
        assert!(
            scratch_deletes(&rig.sweep(20_000, T + 3 * SCRATCH_TTL_MS)).is_empty(),
            "{how}"
        );
    }
}

fn duplicate_rig() -> Rig {
    let timing = PanelTiming::default();
    let mut rig = Rig {
        store: PanelStore::new(timing),
        ids: Counter(1_000),
        now: 10_000,
        timing,
    };
    rig.store.start(rig.t());
    rig.store.add_space(&space(), rig.t());
    rig.store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("x")],
            truncated: false,
        }),
        rig.t(),
    );
    rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
    rig.fx();
    let now = rig.t();
    rig.store.apply_read(
        &PanelFolder::Scratch(sdir("x")),
        "scratch.json",
        found(&meta_json(T)),
        now,
        &mut rig.ids,
    );
    let fx = rig.fx();
    assert!(fx.iter().all(|effect| !matches!(
        effect,
        PanelEffect::Read {
            at: PanelFolder::Scratch(_),
            ..
        }
    )));
    assert_eq!(logs(&fx).len(), 1, "{fx:?}");
    assert!(logs(&fx)[0].contains("isn't loaded"));
    rig.pair("x", found(md_json()), found(b"workspace"));
    rig.fx();
    rig.ev();
    rig
}

#[test]
fn a_sweep_deletes_the_expired_duplicate_folder() {
    let mut rig = duplicate_rig();
    let fx = rig.sweep(20_000, T + SCRATCH_TTL_MS + 1);
    let gone = scratch_deletes(&fx);
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].1, sdir("x"));
    rig.store.apply_deleted(gone[0].0, done(&[]), rig.t());
    assert!(scratch_deletes(&rig.sweep(20_000 + EVERY, T + SCRATCH_TTL_MS + 2)).is_empty());
}

#[test]
fn an_interrupted_pin_duplicate_never_removes_the_live_persistent_panel() {
    let mut rig = duplicate_rig();
    let before = rig.get("x").0;
    let fx = rig.sweep(20_000, T + SCRATCH_TTL_MS + 1);
    for (ticket, _) in scratch_deletes(&fx) {
        rig.store.apply_deleted(ticket, done(&[]), rig.t());
    }
    let after = rig.get("x").0;
    assert_eq!(
        (after.state, after.revision, after.lifetime),
        (before.state, before.revision, before.lifetime)
    );
    assert!(rig.ev().is_empty());
}

fn shadow_release(how: &str) {
    let (mut rig, all) = Rig::shadowed();
    no_workspace_read_of(&all, "x");
    let panels = rig.store.list(&space()).unwrap().panels;
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].lifetime, Lifetime::Scratch);
    assert_eq!(skipped_of(&rig), open_skip("x"));
    let (view, source) = rig.get("x");
    assert_eq!((view.lifetime, source.as_str()), (Lifetime::Scratch, "s1"));
    assert!(has_listing(&rig.ev()));
    for n in 0..99 {
        rig.md(&format!("p{n:02}"), "x");
    }
    assert_eq!(
        rig.create("extra", Renderer::Markdown, "x").unwrap_err(),
        PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        }
    );
    rig.fx();
    let scratch_rev = rig.get("x").0.revision;
    let fx = match how {
        "close" => {
            rig.store.close(&space(), "x", rig.t()).unwrap();
            rig.fx()
        }
        "remove" => {
            rig.store.remove(&space(), "x", rig.t()).unwrap();
            rig.fx()
        }
        _ => {
            let now = rig.now + EVERY;
            rig.sweep(now, T + SCRATCH_TTL_MS + 1)
        }
    };
    assert_eq!(scratch_deletes(&fx).len(), 1, "{how}");
    assert_eq!(reads(&fx), [("x".to_owned(), "panel.json")], "{how}");
    assert!(skipped_of(&rig).is_empty());
    rig.pair("x", found(md_json()), found(b"w1"));
    let (view, source) = rig.get("x");
    assert_eq!(view.lifetime, Lifetime::Persistent);
    assert_eq!(source, "w1");
    assert_eq!(view.state, PanelState::Validated);
    assert!(view.revision > scratch_rev);
    let mine = rig.store.list(&space()).unwrap().panels;
    assert_eq!(mine.iter().filter(|p| p.id == "x").count(), 1);
}

#[test]
fn a_workspace_folder_with_a_live_scratch_id_is_skipped_until_the_scratch_panel_goes() {
    for how in ["close", "remove", "sweep"] {
        shadow_release(how);
    }
}

/// A scratch panel `x` is open, and the store knows its workspace folder as one without a
/// `panel.json` (`known`) or not at all.
fn scratch_over_a_folder(known: bool) -> Rig {
    let mut rig = Rig::new();
    if known {
        rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
        rig.store.apply_read(
            &at("x"),
            "panel.json",
            PanelRead::Missing,
            rig.t(),
            &mut rig.ids,
        );
    }
    rig.ssaved("x", "s1", T);
    rig
}

fn end_scratch_panel(rig: &mut Rig, how: &str) -> Vec<PanelEffect> {
    match how {
        "close" => {
            rig.store.close(&space(), "x", rig.t()).unwrap();
            rig.fx()
        }
        "remove" => {
            rig.store.remove(&space(), "x", rig.t()).unwrap();
            rig.fx()
        }
        _ => rig.sweep(rig.now + 1, T + SCRATCH_TTL_MS + 1),
    }
}

fn workspace_panel_is_shown(rig: &mut Rig) {
    rig.pair("x", found(md_json()), found(b"w1"));
    let (view, source) = rig.get("x");
    assert_eq!(
        (view.lifetime, source.as_str()),
        (Lifetime::Persistent, "w1")
    );
}

#[test]
fn a_change_that_waits_as_a_scratch_panel_ends_is_read() {
    for how in ["close", "remove", "sweep"] {
        for known in [false, true] {
            let mut rig = scratch_over_a_folder(known);
            for file in ["panel.json", "content.md"] {
                rig.store
                    .apply_change(&space(), &format!("panels/x/{file}"), rig.t());
            }
            let fx = end_scratch_panel(&mut rig, how);
            assert_eq!(scratch_deletes(&fx).len(), 1, "{how}, known: {known}");
            no_workspace_read_of(&fx, "x");
            rig.tick(rig.timing.debounce_ms);
            assert_eq!(
                reads(&rig.fx()),
                [("x".to_owned(), "panel.json")],
                "{how}, known: {known}"
            );
            workspace_panel_is_shown(&mut rig);
        }
    }
}

#[test]
fn a_change_during_the_read_after_a_scratch_panel_ends_is_read() {
    let (mut rig, _) = Rig::shadowed();
    let fx = end_scratch_panel(&mut rig, "close");
    assert_eq!(reads(&fx), [("x".to_owned(), "panel.json")]);
    // The folder was made before its files: the read found none, and they came before its answer.
    rig.store
        .apply_change(&space(), "panels/x/panel.json", rig.t());
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    rig.tick(rig.timing.debounce_ms);
    assert_eq!(reads(&rig.fx()), [("x".to_owned(), "panel.json")]);
    workspace_panel_is_shown(&mut rig);
}

/// A space whose watch was released reads everything again on its return, and a `.workspace/`
/// that came or went is reported as a change of `panels`. Neither names the panel.
#[test]
fn a_scratch_panel_that_ends_as_its_space_is_read_again_gives_way() {
    for known in [false, true] {
        for report in ["return", "panels"] {
            for listed_first in [false, true] {
                let mut rig = scratch_over_a_folder(known);
                let mut fx = Vec::new();
                match report {
                    "return" => rig.store.reread(&space(), rig.t()),
                    _ => rig.store.apply_change(&space(), "panels", rig.t()),
                }
                fx.extend(rig.fx());
                if !listed_first {
                    fx.extend(end_scratch_panel(&mut rig, "close"));
                }
                rig.tick(rig.timing.debounce_ms);
                fx.extend(rig.fx());
                assert_eq!(lists(&fx), 1);
                rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
                if listed_first {
                    fx.extend(end_scratch_panel(&mut rig, "close"));
                }
                fx.extend(rig.fx());
                assert_eq!(
                    reads(&fx),
                    [("x".to_owned(), "panel.json")],
                    "{report}, known: {known}, listed first: {listed_first}"
                );
                workspace_panel_is_shown(&mut rig);
            }
        }
    }
}

/// Files written again after the removal deleted them, before its report is applied. The change
/// still waits to settle then, or it has settled and its read waits for the removal.
#[test]
fn files_written_again_during_a_removal_are_read() {
    for settled in [false, true] {
        let mut rig = Rig::new();
        rig.saved("x", "one");
        rig.store.remove(&space(), "x", rig.t()).unwrap();
        let (ticket, ..) = deletes(&rig.fx()).remove(0);
        for file in ["panel.json", "content.md"] {
            rig.store
                .apply_change(&space(), &format!("panels/x/{file}"), rig.t());
        }
        if settled {
            rig.tick(rig.timing.debounce_ms);
            no_workspace_read_of(&rig.fx(), "x");
        }
        rig.store.apply_deleted(ticket, done(&[]), rig.t());
        let mut fx = rig.fx();
        assert_eq!(lists(&fx), 1);
        rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
        rig.tick(rig.timing.debounce_ms);
        fx.extend(rig.fx());
        assert_eq!(
            reads(&fx),
            [("x".to_owned(), "panel.json")],
            "settled: {settled}"
        );
        workspace_panel_is_shown(&mut rig);
    }
}

#[test]
fn a_pin_into_a_skipped_folder_compares_both_files_and_rolls_back_without_a_second_record() {
    let (mut rig, _) = Rig::shadowed();
    rig.ev();
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    let (ticket, files) = workspace_saves(&fx).remove(0);
    assert_eq!(files[0].file, "content.md");
    assert_eq!(files[0].expected, Some(FileMark::Missing));
    assert_eq!(files[1].file, "panel.json");
    assert_eq!(files[1].expected, Some(FileMark::Missing));
    assert!(skipped_of(&rig).is_empty());
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    let fx = rig.fx();
    let view = rig.get("x").0;
    assert_eq!(view.lifetime, Lifetime::Scratch);
    assert_eq!(
        view.file_error.as_deref(),
        Some("Couldn't pin: .workspace/panels/x/content.md changed while it was written")
    );
    assert!(deletes(&fx).is_empty());
    no_workspace_read_of(&fx, "x");
    assert_eq!(skipped_of(&rig), open_skip("x"));
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 1);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, files) = workspace_saves(&rig.fx()).remove(0);
    rig.ev();
    rig.store.apply_saved(ticket, done(&files), rig.t());
    assert!(changed(&rig.ev()).iter().any(|(panel, ..)| panel == "x"));
    assert_eq!(scratch_deletes(&rig.fx()).len(), 1);
    let view = rig.get("x").0;
    assert_eq!(view.lifetime, Lifetime::Persistent);
    assert_eq!(view.file_error, None);
    assert!(skipped_of(&rig).is_empty());
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 1);
}

#[test]
fn a_successful_pin_clears_the_error_of_an_earlier_failed_pin() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
    rig.store
        .apply_saved(ticket, conflict_on_panel_json(), rig.t());
    rig.fx();
    assert!(rig.get("x").0.file_error.is_some());
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, files) = workspace_saves(&rig.fx()).remove(0);
    rig.ev();
    rig.store.apply_saved(ticket, done(&files), rig.t());
    assert!(changed(&rig.ev()).iter().any(|(panel, ..)| panel == "x"));
    let view = rig.get("x").0;
    assert_eq!(view.lifetime, Lifetime::Persistent);
    assert_eq!(view.file_error, None);
}

#[test]
fn two_failed_pins_in_a_row_carry_one_couldnt_pin_prefix() {
    let mut rig = Rig::new();
    rig.screate("x", "a", T).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    rig.fx();
    for _ in 0..2 {
        rig.store.pin(&space(), "x", rig.t()).unwrap();
        let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
        rig.store
            .apply_saved(ticket, conflict_on_panel_json(), rig.t());
        rig.fx();
    }
    let error = rig.get("x").0.file_error.unwrap();
    assert_eq!(error.matches("Couldn't pin: ").count(), 1, "{error}");
    assert_eq!(
        error.matches("Couldn't save the scratch panel").count(),
        1,
        "{error}"
    );
    assert!(error.ends_with("retrying."), "{error}");
}

#[test]
fn a_panel_id_holding_the_save_failure_text_keeps_the_rollback_text_stable() {
    const ID: &str = "Couldn't save the scratch panel x";
    let mut rig = Rig::new();
    rig.screate(ID, "a", T).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    rig.fx();
    let mut errors = Vec::new();
    for _ in 0..2 {
        rig.store.pin(&space(), ID, rig.t()).unwrap();
        let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
        rig.store
            .apply_saved(ticket, conflict_on_panel_json(), rig.t());
        rig.fx();
        errors.push(rig.get(ID).0.file_error.unwrap());
    }
    assert_eq!(errors[0], errors[1]);
    assert!(errors[1].starts_with("Couldn't pin: "), "{}", errors[1]);
    assert!(errors[1].ends_with("retrying."), "{}", errors[1]);
}

#[test]
fn a_failed_pin_deletes_only_what_it_wrote() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, files) = workspace_saves(&rig.fx()).remove(0);
    let written = vec![("content.md", hash_of(&files[0].bytes))];
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written,
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    let fx = rig.fx();
    let del = deletes(&fx);
    assert_eq!(del.len(), 1);
    assert_eq!(
        del[0].1,
        [("content.md", FileMark::Hash(hash_of(&files[0].bytes)))]
    );
    assert_eq!(lists(&fx), 1);
    assert_eq!(rig.get("x").0.lifetime, Lifetime::Scratch);
}

#[test]
fn a_read_deferred_by_a_pin_is_not_emitted_after_its_rollback() {
    let mut rig = Rig::new();
    rig.ssaved("x", "s1", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
    rig.store
        .apply_change(&space(), "panels/x/content.md", rig.t());
    rig.tick(rig.timing.debounce_ms);
    no_workspace_read_of(&rig.fx(), "x");
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    let fx = rig.fx();
    no_workspace_read_of(&fx, "x");
    assert_eq!(lists(&fx), 1);
    let (view, source) = rig.get("x");
    assert_eq!((view.lifetime, source.as_str()), (Lifetime::Scratch, "s1"));
    assert_eq!(skipped_of(&rig), open_skip("x"));
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 1);
    rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
    rig.tick(rig.timing.debounce_ms);
    no_workspace_read_of(&rig.fx(), "x");
}

#[test]
fn a_workspace_read_for_an_id_that_became_scratch_held_is_dropped() {
    let mut rig = Rig::new();
    rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
    rig.fx();
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    rig.store
        .apply_change(&space(), "panels/x/panel.json", rig.t());
    rig.tick(rig.timing.debounce_ms);
    assert_eq!(reads(&rig.fx()), [("x".to_owned(), "panel.json")]);
    rig.ssaved("x", "s1", T);
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        found(md_json()),
        rig.t(),
        &mut rig.ids,
    );
    let fx = rig.fx();
    assert!(reads(&fx).is_empty(), "{fx:?}");
    let panels = rig.store.list(&space()).unwrap().panels;
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].lifetime, Lifetime::Scratch);
    assert_eq!(rig.get("x").1, "s1");
    assert_eq!(skipped_of(&rig), open_skip("x"));
    assert!(has_listing(&rig.ev()));
    rig.store.close(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    assert_eq!(scratch_deletes(&fx).len(), 1);
    assert_eq!(reads(&fx), [("x".to_owned(), "panel.json")]);
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    assert!(rig.create("x", Renderer::Markdown, "p").is_ok());
}

#[test]
fn a_sweep_done_never_clears_a_newer_stamp() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    let n1 = 20_000;
    let fx = rig.sweep(n1, T + SCRATCH_TTL_MS + 1);
    let (ticket, _) = scratch_deletes(&fx).remove(0);
    assert!(changed(&rig.ev())
        .iter()
        .any(|(_, _, state)| *state == PanelState::Removed));
    let w = T + SCRATCH_TTL_MS + 2;
    rig.screate("x", "b", w).unwrap();
    rig.finish_save();
    rig.fx();
    rig.store.apply_deleted(ticket, done(&[]), rig.t());
    assert!(scratch_deletes(&rig.sweep(n1 + EVERY, w + SCRATCH_TTL_MS - 1)).is_empty());
    let fx = rig.sweep(n1 + 2 * EVERY, w + SCRATCH_TTL_MS);
    assert_eq!(scratch_deletes(&fx).len(), 1);
}

#[test]
fn a_failed_scratch_listing_still_lists_and_creates_workspace_panels() {
    let timing = PanelTiming::default();
    let t0 = Millis(10_000);
    let gone = "the scratch panels couldn't be listed: gone".to_owned();
    let mut store = PanelStore::new(timing);
    let mut ids = Counter(1_000);
    store.start(t0);
    store.add_space(&space(), t0);
    store.apply_scratch_listing(Err(StoreError::Unavailable("gone".into())), t0);
    assert_eq!(logs(&store.take_effects()), std::slice::from_ref(&gone));
    assert!(store
        .next_deadline()
        .is_some_and(|d| d <= t0.saturating_add(Millis(timing.retry_ms))));
    store.apply_listing(&space(), listing(&["a"]), t0);
    store.take_effects();
    store.apply_read(&at("a"), "panel.json", found(md_json()), t0, &mut ids);
    store.apply_read(&at("a"), "content.md", found(b"A"), t0, &mut ids);
    let list = store.list(&space()).unwrap();
    assert_eq!(list.panels.len(), 1);
    assert_eq!(list.panels[0].state, PanelState::Validated);
    assert_eq!(
        list.error.as_deref(),
        Some("Couldn't list the scratch panels (gone)")
    );
    assert_eq!(store.get(&space(), "a").unwrap().1, "A");
    assert_eq!(
        store.get(&space(), "zz").unwrap_err(),
        PanelApiError::ScratchListingFailed {
            detail: "gone".to_owned()
        }
    );
    store
        .create(
            &space(),
            create_of("b", Renderer::Markdown, "B"),
            t0,
            0,
            &mut ids,
        )
        .unwrap();
    assert_eq!(saves(&store.take_effects()).len(), 1);
    assert_eq!(store.list(&space()).unwrap().panels.len(), 2);
    assert_eq!(
        store
            .create(&space(), scratch_of("c", "C"), t0, 0, &mut ids)
            .unwrap_err(),
        PanelApiError::ScratchListingFailed {
            detail: "gone".to_owned()
        }
    );
    assert!(store.take_effects().is_empty());
    let t1 = t0.saturating_add(Millis(timing.retry_ms));
    store.apply_scratch_listing(Err(StoreError::Unavailable("gone".into())), t1);
    assert!(logs(&store.take_effects()).is_empty());
    let t2 = t1.saturating_add(Millis(timing.retry_ms));
    store.tick(t2, 0);
    assert!(store
        .take_effects()
        .iter()
        .any(|effect| matches!(effect, PanelEffect::ListScratch)));
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("d")],
            truncated: false,
        }),
        t2,
    );
    let fx = store.take_effects();
    assert!(fx.iter().any(|effect| matches!(
        effect,
        PanelEffect::Read {
            at: PanelFolder::Scratch(_),
            file: "scratch.json"
        }
    )));
    assert_eq!(
        store.get(&space(), "d").unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(
        store
            .create(
                &space(),
                create_of("e", Renderer::Markdown, "E"),
                t2,
                0,
                &mut ids
            )
            .unwrap_err(),
        PanelApiError::SpaceLoading
    );
    assert_eq!(store.list(&space()).unwrap().error, None);
    let folder = PanelFolder::Scratch(sdir("d"));
    store.apply_read(&folder, "scratch.json", found(&meta_json(T)), t2, &mut ids);
    store.apply_read(&folder, "panel.json", found(md_json()), t2, &mut ids);
    store.apply_read(&folder, "content.md", found(b"D"), t2, &mut ids);
    let (view, source) = store.get(&space(), "d").unwrap();
    assert_eq!((view.lifetime, source), (Lifetime::Scratch, "D"));
    assert!(store
        .create(&space(), scratch_of("c", "C"), t2, 0, &mut ids)
        .is_ok());
}

#[test]
fn bad_scratch_folders_at_load_are_skipped_logged_once_and_never_deleted() {
    let timing = PanelTiming::default();
    let mut store = started_store(PanelTiming::default());
    let mut ids = Counter(1_000);
    let now = Millis(10_000);
    let k = space().sha256_hex();
    let s = space().0;
    store.add_space(&space(), now);
    store.apply_listing(&space(), Ok(None), now);
    store.take_effects();
    let names = ["a", "b", "c", "d", "e", "f", "g"];
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: names.iter().map(|n| sdir(n)).collect(),
            truncated: false,
        }),
        now,
    );
    let mut all = store.take_effects();
    let meta = found(&meta_json(T));
    let json = |read: PanelRead, id: &str, store: &mut PanelStore, ids: &mut Counter| {
        store.apply_read(
            &PanelFolder::Scratch(sdir(id)),
            "scratch.json",
            read,
            now,
            ids,
        );
    };
    for id in ["a", "b", "c", "d"] {
        json(meta.clone(), id, &mut store, &mut ids);
    }
    json(found(b"{"), "e", &mut store, &mut ids);
    json(
        PanelRead::Failed("denied".into()),
        "f",
        &mut store,
        &mut ids,
    );
    json(PanelRead::Missing, "g", &mut store, &mut ids);
    all.extend(store.take_effects());
    let panel = |store: &mut PanelStore, ids: &mut Counter, id: &str, file: &str, read| {
        store.apply_read(&PanelFolder::Scratch(sdir(id)), file, read, now, ids);
    };
    panel(&mut store, &mut ids, "a", "panel.json", found(b"{"));
    panel(&mut store, &mut ids, "b", "panel.json", PanelRead::Missing);
    panel(
        &mut store,
        &mut ids,
        "c",
        "panel.json",
        found(br#"{"version":1,"title":"t","slot":"s","argv":["sh"]}"#),
    );
    panel(&mut store, &mut ids, "d", "panel.json", found(md_json()));
    panel(
        &mut store,
        &mut ids,
        "d",
        "content.md",
        PanelRead::Failed("denied".into()),
    );
    all.extend(store.take_effects());
    let texts = logs(&all);
    assert_eq!(texts.len(), 7, "{texts:?}");
    let has = |text: String| assert!(texts.contains(&text), "{text} in {texts:?}");
    let starts = |prefix: String| {
        assert!(texts.iter().any(|t| t.starts_with(&prefix)), "{prefix}");
    };
    starts(format!(
        "the scratch folder {k}/e is skipped: scratch.json isn't valid JSON: "
    ));
    has(format!(
        "the scratch folder {k}/f is skipped: couldn't read scratch.json (denied)"
    ));
    has(format!(
        "the scratch folder {k}/g is skipped: scratch.json is missing"
    ));
    starts(format!(
        "the scratch panel a of {s} is skipped: panel.json isn't valid JSON: "
    ));
    has(format!(
        "the scratch panel b of {s} is skipped: no panel.json"
    ));
    has(format!(
        "the scratch panel c of {s} is skipped: not a view panel"
    ));
    has(format!(
        "the scratch panel d of {s} is skipped: couldn't read content.md (denied)"
    ));
    store
        .create(
            &space(),
            scratch_of("n", "N"),
            now,
            T + SCRATCH_TTL_MS,
            &mut ids,
        )
        .unwrap();
    store
        .create(
            &space(),
            create_of("p", Renderer::Markdown, "P"),
            now,
            0,
            &mut ids,
        )
        .unwrap();
    let list = store.list(&space()).unwrap();
    let got: Vec<&str> = list.panels.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(got, ["n", "p"]);
    store.take_effects();
    for n in 1..=2 {
        store.tick(
            Millis(10_000 + n * timing.sweep_every_ms),
            T + SCRATCH_TTL_MS + 1,
        );
        assert!(scratch_deletes(&store.take_effects()).is_empty());
    }
}

#[test]
fn close_and_recreate_never_start_a_second_check_while_one_runs() {
    let mut rig = Rig::new();
    let mut create = scratch_of("x", "g1");
    create.body = PanelBody::Static(Renderer::Mermaid);
    let first = rig
        .store
        .create(&space(), create.clone(), rig.t(), T, &mut rig.ids)
        .unwrap();
    assert_eq!(checks(&rig.fx()).len(), 1);
    rig.store.close(&space(), "x", rig.t()).unwrap();
    let second = rig
        .store
        .create(&space(), create, rig.t(), T, &mut rig.ids)
        .unwrap();
    assert!(checks(&rig.fx()).is_empty());
    rig.verdict("x", first.revision, Ok(DiagramVerdict::Validated));
    let started = checks(&rig.fx());
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1, second.revision);
}

#[test]
fn key_is_free_after_close_remove_or_expiry() {
    for how in ["close", "remove", "expiry"] {
        let mut rig = Rig::new();
        let mut create = scratch_of("x", "a");
        create.idempotency_key = Some("k".to_owned());
        rig.store
            .create(&space(), create.clone(), rig.t(), T, &mut rig.ids)
            .unwrap();
        rig.finish_save();
        rig.fx();
        let same = rig
            .store
            .create(&space(), create.clone(), rig.t(), T, &mut rig.ids)
            .unwrap();
        assert_eq!(same.id, "x");
        match how {
            "close" => {
                rig.store.close(&space(), "x", rig.t()).unwrap();
            }
            "remove" => {
                rig.store.remove(&space(), "x", rig.t()).unwrap();
            }
            _ => {
                rig.sweep(20_000, T + SCRATCH_TTL_MS);
            }
        }
        create.id = Some("y".to_owned());
        let fresh = rig
            .store
            .create(&space(), create, rig.t(), T + SCRATCH_TTL_MS, &mut rig.ids)
            .unwrap();
        assert_eq!(fresh.id, "y", "{how}");
    }
}

#[test]
fn templates_and_scratch_panels_count() {
    let mut rig = Rig::new();
    let names: Vec<String> = (0..60).map(|n| format!("t{n:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    rig.store.apply_listing(&space(), listing(&refs), rig.t());
    rig.fx();
    for name in &refs {
        rig.store.apply_read(
            &at(name),
            "panel.json",
            found(br#"{"version":1}"#),
            rig.t(),
            &mut rig.ids,
        );
    }
    for n in 0..40 {
        rig.screate(&format!("s{n:02}"), "x", T).unwrap();
    }
    assert_eq!(
        rig.screate("extra", "x", T).unwrap_err(),
        PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        }
    );
}

#[test]
fn the_100_folder_reason_is_true_at_exactly_100_panels() {
    let mut rig = Rig::new();
    rig.ssaved("s", "x", T);
    fill(&mut rig, 99);
    rig.fx();
    // A change alone doesn't say that the folder is there.
    let fx = rig.outside("panels/n/panel.json");
    assert!(reads(&fx).is_empty());
    assert_eq!((lists(&fx), skipped_of(&rig)), (1, Vec::new()));
    rig.store.apply_listing(&space(), listing(&["n"]), rig.t());
    assert_eq!(
        skipped_of(&rig),
        [(
            "n".to_owned(),
            "the space already has 100 panels; this folder isn't read".to_owned()
        )]
    );
}

#[test]
fn a_remove_that_conflicts_while_a_check_waits_queues_the_check_again() {
    let mut rig = Rig::new();
    rig.mm("a", "g");
    let fx = rig.fx();
    assert_eq!(checks(&fx).len(), 1);
    let (ticket, files) = saves(&fx).remove(0);
    rig.store.apply_saved(ticket, done(&files), rig.t());
    let revision = rig.get("a").0.revision;
    rig.verdict("a", revision, unavailable());
    assert!(checks(&rig.fx()).is_empty());
    rig.store.remove(&space(), "a", rig.t()).unwrap();
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    let mut started = checks(&rig.fx());
    let bytes = |name: &str| {
        files
            .iter()
            .find(|f| f.file == name)
            .map(|f| f.bytes.clone())
            .unwrap_or_default()
    };
    rig.pair(
        "a",
        found(&bytes("panel.json")),
        found(&bytes("diagram.mmd")),
    );
    rig.tick(40_000);
    started.extend(checks(&rig.fx()));
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0].0, "a");
}

fn conflict_on_panel_json() -> SaveReport {
    SaveReport {
        written: Vec::new(),
        end: SaveEnd::Conflict { file: "panel.json" },
    }
}

fn file_names(files: &[FileWrite]) -> Vec<&'static str> {
    files.iter().map(|write| write.file).collect()
}

#[test]
fn a_failed_pin_after_a_failed_scratch_save_saves_the_scratch_folder_again() {
    let mut rig = Rig::new();
    rig.screate("x", "a", T).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    rig.fx();
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
    rig.store
        .apply_saved(ticket, conflict_on_panel_json(), rig.t());
    let fx = rig.fx();
    assert!(scratch_saves(&fx).is_empty(), "{fx:?}");
    let view = rig.get("x").0;
    assert_eq!(view.lifetime, Lifetime::Scratch);
    let error = view.file_error.unwrap();
    assert!(error.starts_with("Couldn't pin: "), "{error}");
    assert!(
        error.contains("Couldn't save the scratch panel x (") && error.ends_with("retrying."),
        "{error}"
    );
    rig.tick(rig.timing.retry_ms - 1);
    assert!(scratch_saves(&rig.fx()).is_empty());
    rig.tick(2);
    let fx = rig.fx();
    let mut all = scratch_saves(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    let (ticket, _, files) = all.remove(0);
    assert_eq!(
        file_names(&files),
        ["scratch.json", "content.md", "panel.json"]
    );
    rig.store.apply_saved(ticket, done(&files), rig.t());
    assert_eq!(rig.get("x").0.file_error, None);
}

#[test]
fn a_failed_pin_while_a_scratch_save_is_in_flight_saves_the_scratch_folder_again() {
    let mut rig = Rig::new();
    rig.screate("x", "a", T).unwrap();
    let (scratch_ticket, _) = saves(&rig.fx()).remove(0);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (pin_ticket, _) = workspace_saves(&rig.fx()).remove(0);
    fail_save(&mut rig, scratch_ticket, "content.md");
    rig.store
        .apply_saved(pin_ticket, conflict_on_panel_json(), rig.t());
    let fx = rig.fx();
    let mut all = scratch_saves(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    let (_, _, files) = all.remove(0);
    assert_eq!(
        file_names(&files),
        ["scratch.json", "content.md", "panel.json"]
    );
}

#[test]
fn an_update_during_a_pin_restamps_the_scratch_folder_after_a_rollback() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
    rig.supdate("x", content_update("b"), T + 500).unwrap();
    rig.fx();
    rig.store
        .apply_saved(ticket, conflict_on_panel_json(), rig.t());
    let fx = rig.fx();
    let mut all = scratch_saves(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    let (_, _, files) = all.remove(0);
    assert_eq!(files[0].file, "scratch.json");
    assert_eq!(files[0].bytes, meta_json(T + 500));
}

#[test]
fn the_scratch_listing_error_emits_listing_when_it_starts_changes_and_clears() {
    let mut rig = Rig::new();
    rig.ev();
    let now = rig.t();
    rig.store
        .apply_scratch_listing(Err(StoreError::Unavailable("gone".into())), now);
    assert!(has_listing(&rig.ev()));
    rig.store
        .apply_scratch_listing(Err(StoreError::Unavailable("gone".into())), now);
    assert!(!has_listing(&rig.ev()));
    rig.store
        .apply_scratch_listing(Err(StoreError::Unavailable("still".into())), now);
    assert!(has_listing(&rig.ev()));
    rig.store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: Vec::new(),
            truncated: false,
        }),
        now,
    );
    assert!(has_listing(&rig.ev()));
}

const HUNDRED: &str = "the space already has 100 panels; this folder isn't read";

fn skip_of(rig: &Rig, id: &str) -> Option<String> {
    skipped_of(rig)
        .into_iter()
        .find(|(panel, _)| panel == id)
        .map(|(_, reason)| reason)
}

fn scratch_ids(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("s{n:03}")).collect()
}

#[test]
fn a_listing_with_100_scratch_panels_admits_no_outside_folder() {
    let ids = scratch_ids(100);
    let items: Vec<(&str, u64)> = ids.iter().map(|id| (id.as_str(), T)).collect();
    let mut rig = Rig::from_scratch(&items);
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 100);

    rig.store
        .apply_listing(&space(), listing(&["outside"]), rig.t());
    assert!(reads(&rig.fx()).is_empty());
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 100);
    assert_eq!(skip_of(&rig, "outside").as_deref(), Some(HUNDRED));
}

#[test]
fn a_folder_event_with_100_scratch_panels_admits_nothing() {
    let ids = scratch_ids(100);
    let items: Vec<(&str, u64)> = ids.iter().map(|id| (id.as_str(), T)).collect();
    let mut rig = Rig::from_scratch(&items);

    rig.store
        .apply_change(&space(), "panels/outside/panel.json", rig.t());
    rig.tick(rig.timing.debounce_ms);
    let fx = rig.fx();
    assert!(reads(&fx).is_empty());
    assert_eq!(lists(&fx), 1);
    rig.store
        .apply_listing(&space(), listing(&["outside"]), rig.t());
    assert!(reads(&rig.fx()).is_empty());
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 100);
    assert_eq!(skip_of(&rig, "outside").as_deref(), Some(HUNDRED));
}

#[test]
fn a_restart_with_mixed_lifetimes_loads_exactly_100_and_keeps_the_rest_on_disk() {
    let mut rig = Rig::new();
    let mut store = started_store(rig.timing);
    store.add_space(&space(), rig.t());
    let scratch: Vec<String> = scratch_ids(60);
    let workspace: Vec<String> = (0..60).map(|n| format!("w{n:03}")).collect();
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: scratch.iter().map(|id| sdir(id)).collect(),
            truncated: false,
        }),
        rig.t(),
    );
    for id in &scratch {
        store.apply_read(
            &PanelFolder::Scratch(sdir(id)),
            "scratch.json",
            found(&meta_json(T)),
            rig.t(),
            &mut rig.ids,
        );
    }
    let names: Vec<&str> = workspace.iter().map(String::as_str).collect();
    store.apply_listing(&space(), listing(&names), rig.t());
    store.take_effects();
    for id in &workspace {
        store.apply_read(
            &at(id),
            "panel.json",
            found(md_json()),
            rig.t(),
            &mut rig.ids,
        );
        store.apply_read(
            &at(id),
            "content.md",
            found(id.as_bytes()),
            rig.t(),
            &mut rig.ids,
        );
    }
    for id in &scratch {
        let folder = PanelFolder::Scratch(sdir(id));
        store.apply_read(
            &folder,
            "panel.json",
            found(md_json()),
            rig.t(),
            &mut rig.ids,
        );
        store.apply_read(
            &folder,
            "content.md",
            found(id.as_bytes()),
            rig.t(),
            &mut rig.ids,
        );
    }
    let effects = store.take_effects();
    let panels = store.list(&space()).unwrap().panels;
    assert_eq!(panels.len(), 100);
    let loaded_scratch = panels
        .iter()
        .filter(|view| view.lifetime == Lifetime::Scratch)
        .count();
    assert_eq!(loaded_scratch, 40);
    assert!(panels.iter().any(|view| view.id == "s039"));
    assert!(panels.iter().all(|view| view.id != "s040"));
    assert!(scratch_deletes(&effects).is_empty(), "{effects:?}");
}

#[test]
fn queued_first_sight_reads_completing_together_never_exceed_100() {
    let names: Vec<String> = (0..99).map(|n| format!("p{n:03}")).collect();
    let loaded: Vec<(&str, &str)> = names.iter().map(|id| (id.as_str(), "x")).collect();
    let mut rig = Rig::with_folders(&loaded);
    let fresh = ["n1", "n2", "n3", "n4", "n5"];
    for id in fresh {
        rig.store
            .apply_change(&space(), &format!("panels/{id}/panel.json"), rig.t());
    }
    rig.tick(rig.timing.debounce_ms);
    let fx = rig.fx();
    let asked = reads(&fx);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(lists(&fx), 1);
    for (id, _) in &asked {
        rig.pair(id, found(md_json()), found(b"y"));
    }
    let on_disk: Vec<&str> = names.iter().map(String::as_str).chain(fresh).collect();
    rig.store
        .apply_listing(&space(), listing(&on_disk), rig.t());
    assert!(reads(&rig.fx()).is_empty());
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), 100);
    for id in fresh.iter().filter(|id| **id != asked[0].0) {
        assert_eq!(skip_of(&rig, id).as_deref(), Some(HUNDRED), "{id}");
    }
}

/// How early the saved scratch panel's `scratch.json` arrives in a restart.
#[derive(Clone, Copy)]
enum MetaAt {
    BeforeListing,
    WhileReadsAreOut,
}

/// A restart: `valid` workspace panels, `empty` folders with no `panel.json`, and one saved
/// scratch panel `saved`. Every workspace read is answered after the scratch folder is known.
fn restart_with_one_scratch(valid: usize, empty: usize, meta: MetaAt) -> Rig {
    let timing = PanelTiming::default();
    let mut rig = Rig {
        store: PanelStore::new(timing),
        ids: Counter(1_000),
        now: 10_000,
        timing,
    };
    rig.store.start(rig.t());
    rig.store.add_space(&space(), rig.t());
    rig.store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("saved")],
            truncated: false,
        }),
        rig.t(),
    );
    let folder = PanelFolder::Scratch(sdir("saved"));
    let meta_read = |rig: &mut Rig| {
        let now = rig.t();
        rig.store.apply_read(
            &folder,
            "scratch.json",
            found(&meta_json(T)),
            now,
            &mut rig.ids,
        );
    };
    if matches!(meta, MetaAt::BeforeListing) {
        meta_read(&mut rig);
    }
    let valid_ids: Vec<String> = (0..valid).map(|n| format!("p{n:03}")).collect();
    let empty_ids: Vec<String> = (0..empty).map(|n| format!("q{n:03}")).collect();
    let names: Vec<&str> = valid_ids
        .iter()
        .chain(&empty_ids)
        .map(String::as_str)
        .collect();
    rig.store.apply_listing(&space(), listing(&names), rig.t());
    if matches!(meta, MetaAt::WhileReadsAreOut) {
        meta_read(&mut rig);
    }
    assert_eq!(reads(&rig.fx()).len(), valid + empty);
    for id in &valid_ids {
        rig.pair(id, found(md_json()), found(id.as_bytes()));
    }
    for id in &empty_ids {
        rig.store.apply_read(
            &at(id),
            "panel.json",
            PanelRead::Missing,
            rig.t(),
            &mut rig.ids,
        );
    }
    let now = rig.t();
    rig.store
        .apply_read(&folder, "panel.json", found(md_json()), now, &mut rig.ids);
    rig.store
        .apply_read(&folder, "content.md", found(b"saved"), now, &mut rig.ids);
    rig
}

fn assert_saved_loaded(rig: &Rig, panels: usize) {
    assert_eq!(rig.store.list(&space()).unwrap().panels.len(), panels);
    assert_eq!(rig.get("saved").1, "saved");
}

#[test]
fn a_saved_scratch_panel_loads_when_an_empty_folder_leaves_the_100th_slot() {
    let mut rig = restart_with_one_scratch(99, 1, MetaAt::BeforeListing);
    assert_saved_loaded(&rig, 100);
    assert!(matches!(
        rig.create("late", Renderer::Markdown, "x"),
        Err(PanelApiError::PanelLimit { .. })
    ));
}

#[test]
fn a_saved_scratch_panel_loads_beside_100_empty_folders() {
    let mut rig = restart_with_one_scratch(0, 100, MetaAt::BeforeListing);
    assert_saved_loaded(&rig, 1);
    rig.md("late", "x");
}

#[test]
fn a_saved_scratch_panel_whose_meta_arrives_while_reads_are_out_still_loads() {
    let mut rig = restart_with_one_scratch(99, 1, MetaAt::WhileReadsAreOut);
    assert_saved_loaded(&rig, 100);
    assert!(matches!(
        rig.create("late", Renderer::Markdown, "x"),
        Err(PanelApiError::PanelLimit { .. })
    ));
}

// ---- closed panels and reopen

/// The IDs of the closed panels, in the order the store lists them.
fn closed_ids(rig: &Rig) -> Vec<String> {
    let list = rig.store.list(&space()).unwrap();
    list.closed.into_iter().map(|view| view.id).collect()
}

/// A space holding Markdown `p`, closed, with the closing's effects and events taken.
fn closed_p() -> Rig {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    rig.store.close(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.ev();
    rig
}

fn refusal_of(error: PanelApiError) -> ReopenRefusal {
    match error {
        PanelApiError::NotReopened { why, .. } => why,
        other => panic!("expected a refused reopen, got {other:?}"),
    }
}

#[test]
fn close_marks_a_persistent_panel_closed_and_lists_it() {
    let mut rig = Rig::with_folders(&[("p", "one"), ("q", "two")]);
    let revision = rig.get("p").0.revision;
    assert!(closed_ids(&rig).is_empty());

    rig.store.close(&space(), "p", rig.t()).unwrap();

    assert_eq!(
        changed(&rig.ev()),
        [("p".to_owned(), revision, PanelState::Removed)]
    );
    let list = rig.store.list(&space()).unwrap();
    assert_eq!(
        list.closed
            .iter()
            .map(|view| view.id.as_str())
            .collect::<Vec<_>>(),
        ["p"]
    );
    assert_eq!(list.closed[0].state, PanelState::Removed);
    assert_eq!(list.closed[0].revision, revision);
    assert!(list
        .panels
        .iter()
        .any(|view| view.id == "p" && view.state == PanelState::Removed));
    assert_eq!(rig.get("q").0.state, PanelState::Validated);
}

#[test]
fn reopen_reads_both_files_and_revives_unchanged_files_with_a_new_revision() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;

    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);
    rig.pair("p", found(md_json()), found(b"one"));

    let view = rig.store.reopen_outcome(&space(), "p").unwrap();
    assert_eq!(view.state, PanelState::Validated);
    assert!(view.revision > closed);
    assert_eq!(rig.get("p").1, "one");
    assert!(closed_ids(&rig).is_empty());
    assert_eq!(
        changed(&rig.ev()).last(),
        Some(&("p".to_owned(), view.revision, PanelState::Validated))
    );
    assert!(rig.fx().is_empty());
}

#[test]
fn a_reopen_of_a_live_removed_or_unknown_panel_is_refused() {
    let mut rig = Rig::with_folders(&[("p", "one"), ("q", "two")]);
    let error = rig.store.reopen(&space(), "p", rig.t()).unwrap_err();
    assert_eq!(refusal_of(error.clone()), ReopenRefusal::Open);
    assert_eq!(error.to_string(), "the panel p is already open");
    assert!(reads(&rig.fx()).is_empty());

    assert_eq!(
        rig.store.reopen(&space(), "nobody", rig.t()).unwrap_err(),
        PanelApiError::UnknownPanel {
            id: "nobody".to_owned()
        }
    );

    rig.store.remove(&space(), "q", rig.t()).unwrap();
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(ticket, done(&[]), rig.t());
    assert_eq!(
        rig.store.reopen(&space(), "q", rig.t()).unwrap_err(),
        PanelApiError::Removed { id: "q".to_owned() }
    );
}

#[test]
fn a_reopened_diagram_is_shown_validating_and_its_check_can_fail_it() {
    let mut rig = Rig::new();
    let first = rig.mm("d", "graph TD; a-->b").revision;
    rig.finish_save();
    rig.verdict("d", first, Ok(DiagramVerdict::Validated));
    rig.store.close(&space(), "d", rig.t()).unwrap();
    rig.fx();
    rig.ev();

    rig.store.reopen(&space(), "d", rig.t()).unwrap();
    rig.fx();
    rig.pair("d", found(mm_json()), found(b"graph TD; a-->b"));

    let view = rig.store.reopen_outcome(&space(), "d").unwrap();
    assert_eq!(view.state, PanelState::Validating);
    assert!(view.revision > first);
    assert_eq!(rig.store.in_flight(), 1);
    assert!(closed_ids(&rig).is_empty());
    rig.verdict(
        "d",
        view.revision,
        Ok(DiagramVerdict::Failed(failure(FailureCode::Syntax))),
    );
    let (view, _) = rig.get("d");
    assert_eq!(view.state, PanelState::Failed);
    assert!(view.error.is_some());
}

#[test]
fn a_reopen_of_content_that_fails_its_checks_is_refused_and_stays_closed() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;

    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.pair(
        "p",
        found(md_json()),
        PanelRead::TooLarge { size: 2_000_000 },
    );
    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert_eq!(
        refusal_of(error.clone()),
        ReopenRefusal::Content {
            file: "content.md",
            message: "the source is 2000000 bytes; the limit is 204800".to_owned()
        }
    );
    assert_eq!(
        error.to_string(),
        ".workspace/panels/p/content.md can't be shown: the source is 2000000 bytes; the limit is 204800"
    );

    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.pair("p", found(md_json()), found(&[0x66, 0xff]));
    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert_eq!(
        error.to_string(),
        ".workspace/panels/p/content.md can't be shown: the content is not valid UTF-8"
    );

    let (view, source) = rig.get("p");
    assert_eq!(
        (view.state, view.revision, source.as_str()),
        (PanelState::Removed, closed, "")
    );
    assert_eq!(closed_ids(&rig), ["p"]);
    assert!(rig.ev().is_empty());
    assert!(saves(&rig.fx()).is_empty());
}

#[test]
fn a_refused_content_reopen_keeps_the_panel_closed_until_its_content_changes() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.pair("p", found(md_json()), found(&[0x66, 0xff]));
    rig.store.reopen_outcome(&space(), "p").unwrap_err();

    rig.outside("panels");
    rig.pair("p", found(md_json()), found(&[0x66, 0xff]));
    rig.tick(rig.timing.retry_ms + 1);
    assert!(reads(&rig.fx()).is_empty());
    assert_eq!(rig.get("p").0.state, PanelState::Removed);
    assert_eq!(closed_ids(&rig), ["p"]);

    rig.outside("panels/p/content.md");
    rig.pair("p", found(md_json()), found(b"fixed"));
    let (view, source) = rig.get("p");
    assert_eq!(
        (view.state, source.as_str()),
        (PanelState::Validated, "fixed")
    );
    assert!(view.revision > closed);
    assert!(closed_ids(&rig).is_empty());
}

#[test]
fn a_reopen_whose_read_fails_is_refused_and_schedules_no_retry() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();

    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Failed("denied".to_owned()),
        rig.t(),
        &mut rig.ids,
    );

    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert_eq!(
        refusal_of(error.clone()),
        ReopenRefusal::Unreadable {
            file: "panel.json",
            detail: "denied".to_owned()
        }
    );
    assert_eq!(
        error.to_string(),
        "couldn't read .workspace/panels/p/panel.json (denied)"
    );
    rig.tick(rig.timing.retry_ms + 1);
    assert!(reads(&rig.fx()).is_empty());
    let (view, _) = rig.get("p");
    assert_eq!(
        (view.state, view.revision, view.file_error),
        (PanelState::Removed, closed, None)
    );
    assert_eq!(closed_ids(&rig), ["p"]);
    assert!(rig.ev().is_empty());
}

#[test]
fn a_reopen_whose_content_file_is_missing_is_refused_and_stays_closed() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();

    rig.pair("p", found(md_json()), PanelRead::Missing);

    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert_eq!(
        refusal_of(error.clone()),
        ReopenRefusal::ContentMissing { file: "content.md" }
    );
    assert_eq!(
        error.to_string(),
        ".workspace/panels/p/content.md is missing"
    );
    let (view, _) = rig.get("p");
    assert_eq!((view.state, view.revision), (PanelState::Removed, closed));
    assert_eq!(closed_ids(&rig), ["p"]);
    assert!(rig.ev().is_empty());
    assert!(saves(&rig.fx()).is_empty());
}

#[test]
fn a_refused_content_read_counts_the_panel_json_it_read_as_seen() {
    let titled: &[u8] = br#"{"version":1,"renderer":"markdown","title":"New"}"#;
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.pair("p", found(titled), PanelRead::Failed("denied".to_owned()));
    assert_eq!(
        rig.store
            .reopen_outcome(&space(), "p")
            .unwrap_err()
            .to_string(),
        "couldn't read .workspace/panels/p/content.md (denied)"
    );

    // A rescan finds the panel.json the reopen read and the content it last saw.
    rig.outside("panels");
    rig.pair("p", found(titled), found(b"one"));

    let (view, _) = rig.get("p");
    assert_eq!((view.state, view.revision), (PanelState::Removed, closed));
    assert_eq!(closed_ids(&rig), ["p"]);
}

#[test]
fn a_reopen_whose_panel_json_is_unusable_or_gone_is_refused() {
    let mut rig = closed_p();
    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        found(b"{ not json"),
        rig.t(),
        &mut rig.ids,
    );
    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with(".workspace/panels/p/panel.json can't be used: "),
        "{error}"
    );
    assert_eq!(closed_ids(&rig), ["p"]);

    rig.store.reopen(&space(), "p", rig.t()).unwrap();
    rig.fx();
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    let error = rig.store.reopen_outcome(&space(), "p").unwrap_err();
    assert_eq!(
        error.to_string(),
        ".workspace/panels/p/panel.json is missing"
    );
    assert!(closed_ids(&rig).is_empty());
}

#[test]
fn a_closed_panel_with_oversized_content_stays_closed_on_a_relist() {
    let mut rig = Rig::with_folders(&[("p", "one")]);
    rig.outside("panels/p/content.md");
    rig.pair(
        "p",
        found(md_json()),
        PanelRead::TooLarge { size: 2_000_000 },
    );
    assert_eq!(rig.get("p").0.state, PanelState::Failed);
    rig.store.close(&space(), "p", rig.t()).unwrap();
    let closed = rig.get("p").0.revision;
    rig.fx();
    rig.ev();

    rig.outside("panels");
    rig.store.apply_listing(&space(), listing(&["p"]), rig.t());
    rig.fx();
    rig.pair(
        "p",
        found(md_json()),
        PanelRead::TooLarge { size: 2_000_000 },
    );

    let (view, _) = rig.get("p");
    assert_eq!((view.state, view.revision), (PanelState::Removed, closed));
    assert_eq!(closed_ids(&rig), ["p"]);
    assert!(rig.ev().is_empty());
}

#[test]
fn a_closed_panel_whose_read_fails_stays_closed_when_the_retry_finds_it_unchanged() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.outside("panels/p/panel.json");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Failed("denied".to_owned()),
        rig.t(),
        &mut rig.ids,
    );
    rig.fx();
    rig.tick(rig.timing.retry_ms);
    assert_eq!(reads(&rig.fx()), [("p".to_owned(), "panel.json")]);

    rig.pair("p", found(md_json()), found(b"one"));

    let (view, source) = rig.get("p");
    assert_eq!(
        (view.state, view.revision, source.as_str()),
        (PanelState::Removed, closed, "")
    );
    assert_eq!(view.file_error, None);
    assert_eq!(closed_ids(&rig), ["p"]);
    rig.tick(rig.timing.retry_ms + 1);
    assert!(reads(&rig.fx()).is_empty());
}

#[test]
fn a_failed_or_pending_remove_is_never_closed() {
    for end in [
        SaveEnd::Done,
        SaveEnd::Conflict { file: "content.md" },
        SaveEnd::Failed {
            file: "content.md",
            error: StoreError::Unavailable("busy".to_owned()),
        },
    ] {
        let mut rig = Rig::with_folders(&[("p", "one")]);
        rig.store.remove(&space(), "p", rig.t()).unwrap();
        assert!(closed_ids(&rig).is_empty());
        let (ticket, _) = deletes(&rig.fx()).remove(0);
        assert!(closed_ids(&rig).is_empty());

        rig.store.apply_deleted(
            ticket,
            SaveReport {
                written: Vec::new(),
                end,
            },
            rig.t(),
        );
        rig.fx();

        assert!(closed_ids(&rig).is_empty());
        let removed = rig.get("p").0.state == PanelState::Removed;
        if removed {
            assert_eq!(
                rig.store.reopen(&space(), "p", rig.t()).unwrap_err(),
                PanelApiError::Removed { id: "p".to_owned() }
            );
        }
    }
}

#[test]
fn a_closed_panel_whose_folder_goes_leaves_the_closed_list_with_an_event() {
    let mut rig = closed_p();
    let closed = rig.get("p").0.revision;
    rig.outside("panels/p/panel.json");

    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );

    assert!(closed_ids(&rig).is_empty());
    assert_eq!(
        changed(&rig.ev()),
        [("p".to_owned(), closed, PanelState::Removed)]
    );
    assert_eq!(rig.get("p").0.state, PanelState::Removed);
}

#[test]
fn close_at_revision_refuses_a_stale_revision_before_anything_changes() {
    let mut rig = Rig::new();
    let persistent = rig.saved("p", "one").revision;
    rig.screate("s", "two", 5_000).unwrap();
    rig.fx();
    rig.ev();
    let scratch = rig.get("s").0.revision;

    for (id, revision) in [("p", persistent + 1), ("s", scratch - 1)] {
        assert_eq!(
            rig.store
                .close_at_revision(&space(), id, revision, rig.t())
                .unwrap_err(),
            PanelApiError::StalePanel {
                id: id.to_owned(),
                revision
            }
        );
        assert!(rig.fx().is_empty());
        assert!(rig.ev().is_empty());
        let (view, _) = rig.get(id);
        assert_ne!(view.state, PanelState::Removed);
    }
    assert!(closed_ids(&rig).is_empty());
    assert_eq!(
        rig.store
            .close_at_revision(&space(), "p", persistent, rig.t())
            .unwrap()
            .state,
        PanelState::Removed
    );
    assert_eq!(closed_ids(&rig), ["p"]);
}

#[test]
fn close_at_revision_checks_a_remembered_ids_revision() {
    let mut rig = Rig::new();
    let revision = rig.saved("p", "one").revision;
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(ticket, done(&[]), rig.t());
    rig.fx();

    assert_eq!(
        rig.store
            .close_at_revision(&space(), "p", revision + 1, rig.t())
            .unwrap_err(),
        PanelApiError::StalePanel {
            id: "p".to_owned(),
            revision: revision + 1
        }
    );
    let view = rig
        .store
        .close_at_revision(&space(), "p", revision, rig.t())
        .unwrap();
    assert_eq!(view.state, PanelState::Removed);
    assert!(closed_ids(&rig).is_empty());
    assert_eq!(
        rig.store
            .close_at_revision(&space(), "nobody", 1, rig.t())
            .unwrap_err(),
        PanelApiError::UnknownPanel {
            id: "nobody".to_owned()
        }
    );
}

// ---- space event notes

/// The `(topic, payload)` of each built-in note the store has derived since the last call.
fn notes(rig: &mut Rig) -> Vec<(&'static str, String)> {
    rig.store
        .take_events_and_notes()
        .1
        .into_iter()
        .map(|note| {
            assert_eq!(note.space, space());
            (note.event.topic(), note.event.payload_text())
        })
        .collect()
}

fn topics(notes: &[(&'static str, String)]) -> Vec<&'static str> {
    notes.iter().map(|(topic, _)| *topic).collect()
}

#[test]
fn panel_notes_follow_create_and_validation() {
    let mut rig = Rig::new();
    let revision = rig.md("p", "# hi").revision;
    let got = notes(&mut rig);
    assert_eq!(
        got,
        [
            (
                "panel.created",
                format!(
                    r#"{{"panel":"p","revision":{revision},"renderer":"markdown","created_by":null}}"#
                )
            ),
            (
                "panel.state",
                format!(
                    r#"{{"panel":"p","revision":{revision},"state":"validating","error":null}}"#
                )
            ),
            (
                "panel.state",
                format!(
                    r#"{{"panel":"p","revision":{revision},"state":"validated","error":null}}"#
                )
            ),
        ]
    );
    assert!(notes(&mut rig).is_empty());
}

#[test]
fn a_failed_check_notes_its_error() {
    let mut rig = Rig::new();
    let revision = rig.mm("d", "x").revision;
    rig.fx();
    assert_eq!(topics(&notes(&mut rig)), ["panel.created", "panel.state"]);
    rig.verdict(
        "d",
        revision,
        Ok(DiagramVerdict::Failed(failure(FailureCode::Syntax))),
    );
    let got = notes(&mut rig);
    assert_eq!(topics(&got), ["panel.state"]);
    assert!(got[0].1.contains(r#""state":"failed""#), "{}", got[0].1);
    assert!(
        got[0].1.contains(r#""error":{"code":"syntax""#),
        "{}",
        got[0].1
    );
}

#[test]
fn a_close_is_panel_closed_for_persistent_and_scratch() {
    let mut rig = Rig::new();
    let persistent = rig.saved("p", "one").revision;
    let scratch = rig.ssaved("x", "a", T).revision;
    notes(&mut rig);
    rig.store.close(&space(), "p", rig.t()).unwrap();
    assert_eq!(
        notes(&mut rig),
        [(
            "panel.closed",
            format!(r#"{{"panel":"p","revision":{persistent}}}"#)
        )]
    );
    rig.store.close(&space(), "x", rig.t()).unwrap();
    assert_eq!(
        notes(&mut rig),
        [(
            "panel.closed",
            format!(r#"{{"panel":"x","revision":{scratch}}}"#)
        )]
    );
}

#[test]
fn a_remove_and_an_expiry_are_panel_removed() {
    let mut rig = Rig::new();
    let persistent = rig.saved("p", "one").revision;
    let scratch = rig.ssaved("x", "a", T).revision;
    notes(&mut rig);
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    assert_eq!(
        notes(&mut rig),
        [(
            "panel.removed",
            format!(r#"{{"panel":"p","revision":{persistent}}}"#)
        )]
    );
    rig.sweep(20_000, T + SCRATCH_TTL_MS);
    assert_eq!(
        notes(&mut rig),
        [(
            "panel.removed",
            format!(r#"{{"panel":"x","revision":{scratch}}}"#)
        )]
    );
}

#[test]
fn a_pin_is_panel_pinned_once_its_save_ends_and_an_undone_pin_is_nothing() {
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    notes(&mut rig);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, _) = workspace_saves(&rig.fx()).remove(0);
    assert!(notes(&mut rig).is_empty());
    rig.store
        .apply_saved(ticket, conflict_on_panel_json(), rig.t());
    rig.fx();
    assert!(notes(&mut rig).is_empty());
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let (ticket, files) = workspace_saves(&rig.fx()).remove(0);
    assert!(notes(&mut rig).is_empty());
    rig.store.apply_saved(ticket, done(&files), rig.t());
    let revision = rig.get("x").0.revision;
    assert_eq!(
        notes(&mut rig),
        [(
            "panel.pinned",
            format!(r#"{{"panel":"x","revision":{revision}}}"#)
        )]
    );
}

#[test]
fn a_file_error_alone_notes_nothing() {
    let mut rig = Rig::new();
    rig.md("p", "one");
    notes(&mut rig);
    let (ticket, _) = saves(&rig.fx()).remove(0);
    fail_save(&mut rig, ticket, "content.md");
    assert!(rig.get("p").0.file_error.is_some());
    assert!(rig
        .store
        .take_events_and_notes()
        .0
        .iter()
        .any(|event| matches!(event, PanelEvent::Changed { .. })));
    assert!(notes(&mut rig).is_empty());
}

#[test]
fn take_events_still_drains_the_notes() {
    let mut rig = Rig::new();
    let revision = rig.md("p", "one").revision;
    let events = rig.store.take_events();
    assert_eq!(changed(&events).len(), 2);
    assert!(notes(&mut rig).is_empty());
    rig.update("p", content_update("two")).unwrap();
    rig.ev();
    assert!(notes(&mut rig).is_empty());
    assert!(rig.get("p").0.revision > revision);
}

#[test]
fn a_spaces_first_load_notes_nothing() {
    let timing = PanelTiming::default();
    let mut rig = Rig {
        store: PanelStore::new(timing),
        ids: Counter(1_000),
        now: 10_000,
        timing,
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
    rig.store
        .apply_listing(&space(), listing(&["md", "mm"]), rig.t());
    rig.pair("md", found(md_json()), found(b"one"));
    rig.pair("mm", found(mm_json()), found(b"graph TD"));
    let (panel, revision, _) = checks(&rig.fx()).remove(0);
    assert_eq!(panel, "mm");
    assert!(notes(&mut rig).is_empty());
    rig.verdict("mm", revision, Ok(DiagramVerdict::ValidatedParserOnly));
    assert!(notes(&mut rig).is_empty());
    rig.outside("panels/md/content.md");
    rig.pair("md", found(md_json()), found(b"two"));
    let got = notes(&mut rig);
    assert_eq!(topics(&got), ["panel.state", "panel.state"]);
    assert!(got[0].1.contains(r#""state":"validating""#), "{got:?}");
    assert!(got[1].1.contains(r#""state":"validated""#), "{got:?}");
    rig.outside("panels/mm/content.md");
    rig.fx();
    rig.pair("mm", found(mm_json()), found(b"graph LR"));
    let (_, revision, _) = checks(&rig.fx()).remove(0);
    let got = notes(&mut rig);
    assert_eq!(topics(&got), ["panel.state"]);
    assert!(got[0].1.contains(r#""state":"validating""#), "{got:?}");
    rig.verdict("mm", revision, Ok(DiagramVerdict::ValidatedParserOnly));
    let got = notes(&mut rig);
    assert_eq!(topics(&got), ["panel.state"]);
    assert!(
        got[0].1.contains(r#""state":"validated_parser_only""#),
        "{got:?}"
    );
}

// ---- plugin panels

fn plugin_json() -> &'static [u8] {
    br#"{"version":1,"plugin":"jira@1/issue-list","params":{"project":"PROJ"}}"#
}

fn plugin_body(project: &str) -> PanelBody {
    PanelBody::Plugin(PluginPanelFile {
        reference: PluginRef::parse("jira@1/issue-list").unwrap(),
        params: [("project".to_owned(), serde_json::json!(project))].into(),
    })
}

fn plugin_of(id: &str) -> PanelCreate {
    PanelCreate {
        body: plugin_body("PROJ"),
        content: String::new(),
        ..create_of(id, Renderer::Markdown, "")
    }
}

fn plugin_change(events: &[PanelEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            PanelEvent::PluginChanged { panel, .. } => Some(panel.clone()),
            _ => None,
        })
        .collect()
}

impl Rig {
    /// A plugin panel read from disk: `panel.json` alone completes the read.
    fn plugin_read(&mut self, id: &str, json: &[u8]) {
        self.store
            .apply_read(&at(id), "panel.json", found(json), self.t(), &mut self.ids);
    }

    /// A plugin panel created and its Save applied.
    fn plugin_saved(&mut self, id: &str) -> PanelView {
        let view = self
            .store
            .create(&space(), plugin_of(id), self.t(), 0, &mut self.ids)
            .unwrap();
        self.finish_save();
        self.fx();
        self.ev();
        notes(self);
        view
    }
}

#[test]
fn a_plugin_create_saves_panel_json_only_and_validates_without_a_check() {
    let mut rig = Rig::new();
    let view = rig
        .store
        .create(&space(), plugin_of("plug"), rig.t(), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(view.state, PanelState::Validated);
    assert_eq!(view.error, None);
    assert_eq!(view.file.body, plugin_body("PROJ"));
    let fx = rig.fx();
    assert!(checks(&fx).is_empty(), "{fx:?}");
    let all = saves(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    let files = &all[0].1;
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].file, files[0].expected),
        ("panel.json", Some(FileMark::Missing))
    );
    let text = String::from_utf8(files[0].bytes.clone()).unwrap();
    assert!(text.contains("\"plugin\": \"jira@1/issue-list\""), "{text}");
    let events = rig.ev();
    assert!(changed(&events).is_empty(), "{events:?}");
    assert!(!plugin_change(&events).is_empty());
    assert_eq!(rig.get("plug").1, "");
}

#[test]
fn a_plugin_panel_makes_no_note_and_no_changed_event() {
    let mut rig = Rig::new();
    rig.plugin_saved("plug");
    rig.update("plug", title_update(Some("Issues"))).unwrap();
    rig.finish_save();
    rig.remove_it("plug");
    let (events, notes) = rig.store.take_events_and_notes();
    assert!(changed(&events).is_empty(), "{events:?}");
    assert!(!plugin_change(&events).is_empty());
    assert!(notes.is_empty(), "{notes:?}");
}

impl Rig {
    fn remove_it(&mut self, id: &str) {
        self.store.remove(&space(), id, self.t()).unwrap();
    }
}

#[test]
fn a_plugin_read_completes_with_panel_json_and_no_content_read() {
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["plug"]), rig.t());
    assert_eq!(reads(&rig.fx()), [("plug".to_owned(), "panel.json")]);
    rig.plugin_read("plug", plugin_json());
    let fx = rig.fx();
    assert!(reads(&fx).is_empty() && checks(&fx).is_empty(), "{fx:?}");
    let (view, _) = rig.get("plug");
    assert_eq!(view.state, PanelState::Validated);
    assert_eq!(view.file.body, plugin_body("PROJ"));
    assert!(!view.read_only);
    assert!(changed(&rig.ev()).is_empty());
    assert!(rig.store.is_plugin_panel(&space(), "plug"));

    rig.remove_it("plug");
    let fx = rig.fx();
    let mark = FileMark::Hash(hash_of(plugin_json()));
    assert_eq!(
        deletes(&fx)
            .into_iter()
            .map(|(_, files)| files)
            .collect::<Vec<_>>(),
        [vec![("panel.json", mark)]]
    );
}

#[test]
fn a_content_file_event_of_a_plugin_panel_reads_panel_json_again() {
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["plug"]), rig.t());
    rig.fx();
    rig.plugin_read("plug", plugin_json());
    rig.fx();
    let fx = rig.outside("panels/plug/content.md");
    assert_eq!(reads(&fx), [("plug".to_owned(), "panel.json")]);
    rig.plugin_read("plug", plugin_json());
    assert!(reads(&rig.fx()).is_empty());
    assert_eq!(rig.get("plug").0.state, PanelState::Validated);
}

#[test]
fn a_plugin_update_refuses_content_and_saves_the_title_in_panel_json_only() {
    let mut rig = Rig::new();
    rig.plugin_saved("plug");
    let error = rig.update("plug", content_update("x")).unwrap_err();
    assert_eq!(
        error,
        PanelApiError::InvalidPluginField {
            field: "content",
            why: "a plugin panel has no content; its data comes from its loader".to_owned()
        }
    );
    let error = rig
        .update(
            "plug",
            PanelUpdate {
                content: Some("x".to_owned()),
                title: Some(Some("t".to_owned())),
            },
        )
        .unwrap_err();
    assert!(matches!(error, PanelApiError::InvalidPluginField { .. }));
    assert!(rig.fx().is_empty());

    let view = rig.update("plug", title_update(Some("Issues"))).unwrap();
    assert_eq!(view.file.title.as_deref(), Some("Issues"));
    assert_eq!(view.state, PanelState::Validated);
    let files = rig.finish_save();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file, "panel.json");
}

#[test]
fn a_plugin_remove_deletes_panel_json_only() {
    let mut rig = Rig::new();
    rig.plugin_saved("plug");
    rig.remove_it("plug");
    let fx = rig.fx();
    let all = deletes(&fx);
    assert_eq!(all.len(), 1, "{fx:?}");
    assert_eq!(all[0].1.len(), 1);
    assert_eq!(all[0].1[0].0, "panel.json");
    assert!(rig.store.is_plugin_panel(&space(), "plug"), "remembered");
    assert!(rig.store.plugin_panels(&space()).is_empty());
}

#[test]
fn a_scratch_plugin_create_is_refused() {
    let mut rig = Rig::new();
    let mut create = plugin_of("plug");
    create.lifetime = Lifetime::Scratch;
    let error = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap_err();
    assert_eq!(
        error,
        PanelApiError::InvalidPluginField {
            field: "lifetime",
            why: "a plugin panel is persistent".to_owned()
        }
    );
    assert!(rig.fx().is_empty());
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
}

#[test]
fn params_that_would_not_fit_panel_json_are_refused() {
    let mut rig = Rig::new();
    let mut create = plugin_of("plug");
    create.body = PanelBody::Plugin(PluginPanelFile {
        reference: PluginRef::parse("jira@1/issue-list").unwrap(),
        params: [("note".to_owned(), serde_json::json!("x".repeat(9_000)))].into(),
    });
    let error = rig
        .store
        .create(&space(), create, rig.t(), 0, &mut rig.ids)
        .unwrap_err();
    assert!(matches!(
        error,
        PanelApiError::InvalidPluginField {
            field: "params",
            ..
        }
    ));
    assert!(rig.store.list(&space()).unwrap().panels.is_empty());
}

#[test]
fn a_plugin_panel_counts_toward_the_100_panel_limit() {
    let mut rig = Rig::new();
    for n in 0..100 {
        rig.store
            .create(
                &space(),
                plugin_of(&format!("p{n:03}")),
                rig.t(),
                0,
                &mut rig.ids,
            )
            .unwrap();
        rig.fx();
    }
    assert_eq!(
        rig.md_err("m"),
        PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        }
    );
}

impl Rig {
    fn md_err(&mut self, id: &str) -> PanelApiError {
        self.create(id, Renderer::Markdown, "x").unwrap_err()
    }
}

#[test]
fn a_scratch_folder_holding_a_plugin_panel_json_is_skipped() {
    let mut store = started_store(PanelTiming::default());
    let mut ids = Counter(1_000);
    let now = Millis(10_000);
    store.add_space(&space(), now);
    store.apply_listing(&space(), Ok(None), now);
    store.take_effects();
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("d")],
            truncated: false,
        }),
        now,
    );
    store.take_effects();
    let folder = PanelFolder::Scratch(sdir("d"));
    store.apply_read(&folder, "scratch.json", found(&meta_json(T)), now, &mut ids);
    store.apply_read(&folder, "panel.json", found(plugin_json()), now, &mut ids);
    let fx = store.take_effects();
    assert!(
        logs(&fx)
            .iter()
            .any(|text| text.ends_with("is skipped: a plugin panel can't be a scratch panel")),
        "{fx:?}"
    );
    assert!(reads(&fx).is_empty(), "{fx:?}");
    assert!(store.get(&space(), "d").is_err());
}

#[test]
fn plugin_panels_lists_live_plugin_panels_with_the_last_good_spec() {
    let mut rig = Rig::new();
    rig.saved("doc", "# doc");
    let made = rig.plugin_saved("plug");
    assert_eq!(
        rig.store.plugin_panels(&space()),
        [PluginPanelEntry {
            id: "plug".to_owned(),
            revision: made.revision,
            file: match plugin_body("PROJ") {
                PanelBody::Plugin(file) => file,
                PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => unreachable!(),
            },
            created_by: None,
        }]
    );
    assert!(rig.store.is_plugin_panel(&space(), "plug"));
    assert!(!rig.store.is_plugin_panel(&space(), "doc"));
    assert!(!rig.store.is_plugin_panel(&space(), "nothing"));
    assert!(rig
        .store
        .plugin_panels(&SpaceId("/other".to_owned()))
        .is_empty());

    rig.plugin_read("plug", br#"{"version":1,"plugin":"nonsense"}"#);
    let kept = rig.store.plugin_panels(&space());
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].file.params["project"], "PROJ");
    assert!(rig.store.is_plugin_panel(&space(), "plug"));
}

#[test]
fn a_malformed_plugin_panel_json_is_skipped_with_its_reason_and_a_usable_one_is_not() {
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["bad", "plug"]), rig.t());
    rig.fx();
    rig.plugin_read("bad", br#"{"version":1,"plugin":"a@1/b","params":{"A":1}}"#);
    rig.plugin_read("plug", plugin_json());
    let list = rig.store.list(&space()).unwrap();
    let skipped: Vec<(&str, &str)> = list
        .skipped
        .iter()
        .map(|s| (s.panel.as_str(), s.reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [(
            "bad",
            "params has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter"
        )]
    );
    assert_eq!(list.panels.len(), 1);
}

#[test]
fn a_static_panel_turned_plugin_reads_as_a_removal_and_notes_panel_removed() {
    let mut rig = Rig::new();
    rig.saved("flip", "# doc");
    notes(&mut rig);
    rig.store.apply_read(
        &at("flip"),
        "panel.json",
        found(plugin_json()),
        rig.t(),
        &mut rig.ids,
    );
    let (events, got) = rig.store.take_events_and_notes();
    assert_eq!(
        changed(&events),
        [(
            "flip".to_owned(),
            rig.get("flip").0.revision,
            PanelState::Removed
        )],
        "{events:?}"
    );
    let got: Vec<&str> = got.iter().map(|note| note.event.topic()).collect();
    assert_eq!(got, ["panel.removed"]);
    assert!(rig.store.is_plugin_panel(&space(), "flip"));

    rig.store.apply_read(
        &at("flip"),
        "panel.json",
        found(plugin_json()),
        rig.t(),
        &mut rig.ids,
    );
    let (events, got) = rig.store.take_events_and_notes();
    assert!(changed(&events).is_empty(), "{events:?}");
    assert!(got.is_empty());
}

#[test]
fn a_plugin_panel_turned_static_reads_as_a_creation_and_notes_created_then_state() {
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["flip"]), rig.t());
    rig.fx();
    rig.plugin_read("flip", plugin_json());
    rig.fx();
    notes(&mut rig);
    rig.ev();
    rig.pair("flip", found(md_json()), found(b"# doc"));
    let (events, got) = rig.store.take_events_and_notes();
    assert!(!changed(&events).is_empty(), "{events:?}");
    let got: Vec<&str> = got.iter().map(|note| note.event.topic()).collect();
    assert_eq!(&got[..2], ["panel.created", "panel.state"]);
    assert!(!rig.store.is_plugin_panel(&space(), "flip"));
    assert_eq!(rig.get("flip").1, "# doc");
}

#[test]
fn a_plugin_panel_json_removed_outside_is_a_hidden_change() {
    let mut rig = Rig::new();
    rig.store
        .apply_listing(&space(), listing(&["plug"]), rig.t());
    rig.fx();
    rig.plugin_read("plug", plugin_json());
    rig.ev();
    notes(&mut rig);
    rig.store.apply_read(
        &at("plug"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    let (events, got) = rig.store.take_events_and_notes();
    assert!(changed(&events).is_empty(), "{events:?}");
    assert_eq!(plugin_change(&events), ["plug"]);
    assert!(got.is_empty());
    assert!(rig.store.is_plugin_panel(&space(), "plug"), "remembered");
}

// ---- presence, for request threads

impl Rig {
    fn presence(&self, id: &str) -> PanelPresence {
        self.store.presence(&space(), id)
    }

    /// Applies the one delete asked for as done, or as failed.
    fn end_delete(&mut self, fx: &[PanelEffect], end: SaveEnd) {
        let ticket = match scratch_deletes(fx).first() {
            Some((ticket, _)) => *ticket,
            None => deletes(fx)[0].0,
        };
        self.store.apply_deleted(
            ticket,
            SaveReport {
                written: Vec::new(),
                end,
            },
            self.t(),
        );
    }

    fn ended(&mut self) -> Vec<(SpaceId, String)> {
        self.store.take_ended()
    }
}

fn disk_full() -> SaveEnd {
    SaveEnd::Failed {
        file: "panel.json",
        error: StoreError::Unavailable("disk".into()),
    }
}

#[test]
fn presence_follows_the_record_and_the_listings() {
    use PanelPresence::{Away, Gone, Shown};

    let mut store = PanelStore::new(PanelTiming::default());
    store.start(Millis(0));
    assert_eq!(store.presence(&space(), "x"), Away, "an unknown space");
    store.add_space(&space(), Millis(0));
    assert_eq!(store.presence(&space(), "x"), Away, "not loaded");

    let mut rig = Rig::new();
    assert_eq!(rig.presence("x"), Gone, "never there");
    rig.saved("x", "a");
    assert_eq!(rig.presence("x"), Shown);
    rig.store.close(&space(), "x", rig.t()).unwrap();
    assert_eq!(rig.presence("x"), Away, "closed");

    rig.saved("y", "a");
    rig.store.remove(&space(), "y", rig.t()).unwrap();
    let fx = rig.fx();
    assert_eq!(rig.presence("y"), Away, "its delete is out");
    rig.end_delete(&fx, SaveEnd::Done);
    assert_eq!(rig.presence("y"), Gone);

    // A folder found but not read yet, then `panel.json` read and the content still out.
    let mut rig = Rig::new();
    rig.store.apply_change(&space(), "panels", rig.t());
    rig.tick(rig.timing.debounce_ms);
    rig.fx();
    rig.store.apply_listing(&space(), listing(&["x"]), rig.t());
    rig.fx();
    assert_eq!(rig.presence("x"), Away, "being read");
    rig.store.apply_read(
        &at("x"),
        "panel.json",
        found(md_json()),
        rig.t(),
        &mut rig.ids,
    );
    rig.fx();
    assert_eq!(rig.presence("x"), Away, "the content is out");

    // An empty folder, and the same folder being read again.
    rig.store
        .apply_read(&at("x"), "content.md", found(b"a"), rig.t(), &mut rig.ids);
    let mut rig = Rig::new();
    rig.store.apply_change(&space(), "panels", rig.t());
    rig.tick(rig.timing.debounce_ms);
    rig.store.apply_listing(&space(), listing(&["e"]), rig.t());
    rig.fx();
    rig.store.apply_read(
        &at("e"),
        "panel.json",
        PanelRead::Missing,
        rig.t(),
        &mut rig.ids,
    );
    rig.fx();
    assert_eq!(rig.presence("e"), Gone, "an empty folder");
    let fx = rig.outside("panels/e/panel.json");
    assert!(reads(&fx).iter().any(|(id, _)| id == "e"), "{fx:?}");
    assert_eq!(rig.presence("e"), Away, "read again");

    // A scratch folder still loading.
    let mut store = PanelStore::new(PanelTiming::default());
    store.start(Millis(0));
    store.add_space(&space(), Millis(0));
    store.apply_listing(&space(), Ok(None), Millis(0));
    store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![sdir("s")],
            truncated: false,
        }),
        Millis(0),
    );
    assert_eq!(store.presence(&space(), "s"), Away, "the folder is loading");

    // A scratch close still out.
    let mut rig = Rig::new();
    rig.ssaved("s", "a", T);
    rig.store.close(&space(), "s", rig.t()).unwrap();
    let fx = rig.fx();
    assert_eq!(rig.presence("s"), Away, "the close is out");
    rig.end_delete(&fx, SaveEnd::Done);
    assert_eq!(rig.presence("s"), Gone);

    // A listing cut short says nothing of what it left out.
    let mut rig = Rig::new();
    rig.store.apply_change(&space(), "panels", rig.t());
    rig.tick(rig.timing.debounce_ms);
    rig.fx();
    rig.store.apply_listing(
        &space(),
        Ok(Some(DirListing {
            entries: Vec::new(),
            truncated: true,
        })),
        rig.t(),
    );
    assert_eq!(rig.presence("x"), Away, "cut short");

    // With a live record the panel is shown, whatever else is out.
    let (mut rig, _) = Rig::shadowed();
    assert_eq!(rig.presence("x"), Shown, "it shadows a workspace folder");
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    assert_eq!(rig.presence("x"), Shown);
    let mut rig = Rig::new();
    rig.ssaved("p", "a", T);
    rig.store.pin(&space(), "p", rig.t()).unwrap();
    rig.finish_save();
    assert!(!scratch_deletes(&rig.fx()).is_empty(), "the cleanup is out");
    assert_eq!(rig.presence("p"), Shown);
}

/// What a listing or a read that failed left unsaid keeps a panel `Away`, never `Gone`.
#[test]
fn a_failed_listing_or_read_leaves_a_panel_away() {
    use PanelPresence::{Away, Shown};
    let gone = || StoreError::Unavailable("gone".into());

    let mut rig = Rig::new();
    rig.store.apply_change(&space(), "panels", rig.t());
    rig.tick(rig.timing.debounce_ms);
    rig.fx();
    rig.store.apply_listing(&space(), Err(gone()), rig.t());
    assert_eq!(rig.presence("x"), Away, "the listing failed");

    let mut store = PanelStore::new(PanelTiming::default());
    store.start(Millis(0));
    store.add_space(&space(), Millis(0));
    store.apply_listing(&space(), Ok(None), Millis(0));
    store.apply_scratch_listing(Err(gone()), Millis(0));
    assert_eq!(
        store.presence(&space(), "x"),
        Away,
        "the scratch listing failed"
    );

    // A live panel whose file can't be read now.
    let mut rig = Rig::with_folders(&[("p", "one")]);
    assert_eq!(rig.presence("p"), Shown);
    rig.outside("panels/p/panel.json");
    rig.store.apply_read(
        &at("p"),
        "panel.json",
        PanelRead::Failed("denied".to_owned()),
        rig.t(),
        &mut rig.ids,
    );
    assert_eq!(rig.presence("p"), Away, "unread");
}

#[test]
fn a_final_scratch_end_is_told_once() {
    let told = [(space(), "x".to_owned())];

    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.close(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    assert!(rig.ended().is_empty(), "the delete isn't done");
    rig.end_delete(&fx, SaveEnd::Done);
    assert_eq!(rig.ended(), told);
    assert!(rig.ended().is_empty(), "told once");

    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.remove(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    rig.end_delete(&fx, disk_full());
    assert!(rig.ended().is_empty(), "the panel is back");

    let mut rig = Rig::from_scratch(&[("x", T)]);
    rig.sweep(20_000 + EVERY, T + SCRATCH_TTL_MS);
    assert_eq!(rig.ended(), told, "expired");

    // Closed during a pin that then fails.
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    let fx = rig.fx();
    let (ticket, _) = workspace_saves(&fx).remove(0);
    rig.store.close(&space(), "x", rig.t()).unwrap();
    assert!(rig.ended().is_empty(), "the pin is out");
    rig.store.apply_saved(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "content.md" },
        },
        rig.t(),
    );
    assert_eq!(rig.ended(), told);

    // A pin that works ends nothing.
    let mut rig = Rig::new();
    rig.ssaved("x", "a", T);
    rig.store.pin(&space(), "x", rig.t()).unwrap();
    rig.finish_save();
    let fx = rig.fx();
    rig.end_delete(&fx, SaveEnd::Done);
    assert!(rig.ended().is_empty(), "it was pinned");
}

// ---- the store against a disk

/// The store with a pretend `.workspace/panels/`: its effects run one at a time, in order, and a
/// change is reported only when the test says so.
struct World {
    rig: Rig,
    disk: BTreeMap<String, BTreeMap<&'static str, Vec<u8>>>,
    lane: VecDeque<PanelEffect>,
    reports: VecDeque<String>,
    reads: Vec<String>,
    lists: usize,
}

impl World {
    /// `count` Markdown panels `p000`, `p001` and on, on disk and loaded.
    fn new(count: usize) -> World {
        let names: Vec<String> = (0..count).map(|n| format!("p{n:03}")).collect();
        let folders: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "p")).collect();
        let mut world = World {
            rig: Rig::with_folders(&folders),
            disk: BTreeMap::new(),
            lane: VecDeque::new(),
            reports: VecDeque::new(),
            reads: Vec::new(),
            lists: 0,
        };
        for name in &names {
            world.write(name, "p");
        }
        world.reports.clear();
        world
    }

    fn put(&mut self, id: &str, file: &'static str, bytes: Vec<u8>) {
        if !self.disk.contains_key(id) {
            self.reports.push_back("panels".to_owned());
        }
        self.disk
            .entry(id.to_owned())
            .or_default()
            .insert(file, bytes);
        self.reports.push_back(format!("panels/{id}/{file}"));
    }

    fn write(&mut self, id: &str, content: &str) {
        self.put(id, "content.md", content.as_bytes().to_vec());
        self.put(id, "panel.json", md_json().to_vec());
    }

    fn erase(&mut self, id: &str) {
        for file in self.disk.remove(id).unwrap_or_default().into_keys() {
            self.reports.push_back(format!("panels/{id}/{file}"));
        }
        self.reports.push_back("panels".to_owned());
    }

    fn mark(&self, id: &str, file: &str) -> FileMark {
        self.disk
            .get(id)
            .and_then(|files| files.get(file))
            .map(|bytes| hash_of(bytes))
            .into()
    }

    fn idle(&mut self) -> bool {
        self.lane.extend(self.rig.fx());
        self.lane.is_empty()
    }

    /// Runs the lane's next effect. False when there is none.
    fn step(&mut self) -> bool {
        if self.idle() {
            return false;
        }
        let now = self.rig.t();
        match self.lane.pop_front().unwrap() {
            PanelEffect::ListWorkspace { .. } => {
                self.lists += 1;
                let names: Vec<&str> = self.disk.keys().map(String::as_str).collect();
                self.rig.store.apply_listing(&space(), listing(&names), now);
            }
            PanelEffect::Read {
                at: PanelFolder::Workspace { panel, .. },
                file,
            } => {
                self.reads.push(panel.clone());
                let read = match self.disk.get(&panel).and_then(|files| files.get(file)) {
                    Some(bytes) => found(bytes),
                    None => PanelRead::Missing,
                };
                self.rig
                    .store
                    .apply_read(&at(&panel), file, read, now, &mut self.rig.ids);
            }
            PanelEffect::Save { ticket, at, files } => {
                let mut report = done(&files);
                if let PanelFolder::Workspace { panel, .. } = at {
                    let conflict = files.iter().find(|file| {
                        file.expected
                            .is_some_and(|expected| expected != self.mark(&panel, file.file))
                    });
                    if let Some(FileWrite { file, .. }) = conflict {
                        report.written.clear();
                        report.end = SaveEnd::Conflict { file };
                    } else {
                        for FileWrite { file, bytes, .. } in files {
                            self.put(&panel, file, bytes);
                        }
                    }
                }
                self.rig.store.apply_saved(ticket, report, now);
            }
            PanelEffect::Delete { ticket, at, files } => {
                let mut report = done(&[]);
                if let PanelFolder::Workspace { panel, .. } = at {
                    match files
                        .iter()
                        .find(|(file, mark)| *mark != self.mark(&panel, file))
                    {
                        Some((file, _)) => report.end = SaveEnd::Conflict { file },
                        None => self.erase(&panel),
                    }
                }
                self.rig.store.apply_deleted(ticket, report, now);
            }
            _ => {}
        }
        true
    }

    /// The next change is reported. As the server does, only while the lane is idle.
    fn report(&mut self) {
        if self.idle() {
            if let Some(path) = self.reports.pop_front() {
                self.rig.store.apply_change(&space(), &path, self.rig.t());
            }
        }
    }

    /// Runs everything out: every effect, every report and every debounce.
    fn quiet(&mut self) {
        for _ in 0..10_000 {
            if self.step() {
                continue;
            }
            if !self.reports.is_empty() {
                self.report();
                continue;
            }
            self.rig.tick(self.rig.timing.max_wait_ms);
            if self.idle() {
                return;
            }
        }
        panic!("the store never goes quiet");
    }

    /// No folder in the store that isn't on disk. A return reads every folder the store knows,
    /// so a read of a folder that isn't there gives one away.
    fn knows_only_the_disk(&mut self, case: &str) {
        for round in 0..3 {
            for (id, reason) in skipped_of(&self.rig) {
                assert!(self.disk.contains_key(&id), "{case}: {id}: {reason}");
            }
            self.reads.clear();
            self.lists = 0;
            if round == 1 {
                self.reports.push_back("panels".to_owned());
            } else {
                self.rig.store.reread(&space(), self.rig.t());
            }
            self.quiet();
            assert_eq!(self.lists, 1, "{case}, round {round}");
            for id in &self.reads {
                assert!(self.disk.contains_key(id), "{case}, round {round}: {id}");
            }
        }
    }

    fn removes(&mut self, id: &str) {
        self.rig.store.remove(&space(), id, self.rig.t()).unwrap();
    }
}

#[test]
fn a_removed_panels_folder_is_forgotten() {
    let mut world = World::new(2);
    world.removes("p000");
    world.quiet();
    world.knows_only_the_disk("its own change is reported");

    let mut world = World::new(2);
    world.removes("p000");
    while world.step() {}
    world.reports.retain(|path| path != "panels");
    world.quiet();
    world.knows_only_the_disk("only its file's change is reported");

    // The change settles first, so a read is out as the removal starts.
    let mut world = World::new(2);
    let change = "panels/p000/panel.json";
    world
        .rig
        .store
        .apply_change(&space(), change, world.rig.t());
    world.rig.tick(world.rig.timing.debounce_ms);
    world.removes("p000");
    world.quiet();
    world.knows_only_the_disk("a read was out");
}

#[test]
fn a_removed_panel_is_not_listed_as_unread_in_a_full_space() {
    let mut world = World::new(100);
    world.removes("p000");
    while world.step() {}
    world.reports.retain(|path| path != "panels");
    while !world.reports.is_empty() {
        world.report();
    }
    world.rig.md("q", "q");
    while world.step() {}
    world.rig.tick(world.rig.timing.debounce_ms);
    assert!(skipped_of(&world.rig).is_empty());
    world.quiet();
    world.knows_only_the_disk("full");
}

#[test]
fn a_folder_that_went_under_a_scratch_panel_is_forgotten() {
    for settled in [false, true] {
        let mut world = World::new(1);
        world.rig.screate("x", "s", T).unwrap();
        while world.step() {}
        world.write("x", "w");
        world.reports.retain(|path| path != "panels");
        while !world.reports.is_empty() {
            world.report();
        }
        if settled {
            world.rig.tick(world.rig.timing.debounce_ms);
            while world.step() {}
        }
        world.erase("x");
        world.rig.store.close(&space(), "x", world.rig.t()).unwrap();
        world.quiet();
        world.knows_only_the_disk(&format!("settled: {settled}"));
    }
}

const RANDOM_RUNS: u64 = 400;

/// Random writes, deletes, creates, removals, closes and returns on three IDs, with the effects,
/// the reports and the time let on at random. Once quiet, the store holds what the disk does.
#[test]
fn the_store_ends_with_what_is_on_disk() {
    for seed in 0..RANDOM_RUNS {
        // Nearly full in every twentieth run.
        let full = seed % 20 == 19;
        let mut world = World::new(if full { 98 } else { 0 });
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        for step in 0..40 {
            let id = ["x", "y", "z"][next(3) as usize];
            let now = world.rig.t();
            match next(14) {
                0 | 1 => world.write(id, &format!("w{step}")),
                2 if world.disk.contains_key(id) => world.erase(id),
                3 if !world.disk.contains_key(id) => {
                    world.disk.insert(id.to_owned(), BTreeMap::new());
                    world.reports.push_back("panels".to_owned());
                }
                // The server takes a call only while the lane is idle.
                4 if world.idle() => drop(world.rig.screate(id, "s", T)),
                5 if world.idle() => drop(world.rig.create(id, Renderer::Markdown, "c")),
                6 | 7 if world.idle() => drop(world.rig.store.remove(&space(), id, now)),
                8 if world.idle() => world.rig.store.reread(&space(), now),
                9 if world.idle() => world.rig.tick(200),
                10 if world.idle() => world.rig.tick(world.rig.timing.debounce_ms),
                11 | 12 => world.report(),
                _ => {
                    world.step();
                }
            }
        }
        world.quiet();
        let case = format!("seed {seed}");
        if !full {
            let on_disk: Vec<(String, String)> = world
                .disk
                .iter()
                .filter(|(_, files)| files.contains_key("panel.json"))
                .map(|(id, files)| {
                    let content = files.get("content.md").cloned().unwrap_or_default();
                    (id.clone(), String::from_utf8(content).unwrap())
                })
                .collect();
            let panels = world.rig.store.list(&space()).unwrap().panels;
            let scratch: Vec<&str> = panels
                .iter()
                .filter(|panel| panel.lifetime == Lifetime::Scratch)
                .map(|panel| panel.id.as_str())
                .collect();
            let held: Vec<(String, String)> = panels
                .iter()
                .filter(|panel| {
                    panel.lifetime == Lifetime::Persistent && panel.state != PanelState::Removed
                })
                .map(|panel| (panel.id.clone(), world.rig.get(&panel.id).1))
                .collect();
            let expected: Vec<(String, String)> = on_disk
                .into_iter()
                .filter(|(id, _)| !scratch.contains(&id.as_str()))
                .collect();
            assert_eq!(held, expected, "{case}");
        }
        world.knows_only_the_disk(&case);
    }
}
