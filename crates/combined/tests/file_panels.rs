//! File panels in the panel store: Markdown panels that show a project file. Machine tests: an
//! explicit clock, an explicit ID counter, and no sleeping.

use combine_protocol::{PanelState, Renderer};
use combined::core::{
    parse_view_panel, FileWrite, IdSource, OpenLanding, PanelApiError, PanelCreate, PanelEffect,
    PanelEvent, PanelFolder, PanelRead, PanelStore, PanelTiming, PanelUpdate, PanelView, SaveEnd,
    SaveReport, SaveTicket,
};
use combined::model::{ContentHash, FollowedPath, Lifetime, Millis, PanelBody, SpaceId};
use combined::ports::{
    DirListing, EntryKind, FileMark, FileProblem, FollowedText, ListedEntry, ScratchDir,
    ScratchListing, StoreError,
};
use sha2::{Digest, Sha256};

const PLAN: &str = "docs/plan.md";
const DEBOUNCE: u64 = 500;
const RETRY: u64 = 5_000;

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

fn path(text: &str) -> FollowedPath {
    FollowedPath::parse(text).unwrap()
}

fn hash_of(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

fn text(text: &str) -> Result<FollowedText, FileProblem> {
    Ok(FollowedText {
        text: text.to_owned(),
        hash: hash_of(text.as_bytes()),
    })
}

fn json(file: &str, title: &str) -> String {
    format!(r#"{{"version":1,"renderer":"markdown","file":"{file}","title":"{title}"}}"#)
}

fn file_panel(file: &str) -> PanelCreate {
    PanelCreate {
        id: None,
        lifetime: Lifetime::Persistent,
        body: PanelBody::File(path(file)),
        title: None,
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: String::new(),
    }
}

fn named(id: &str, file: &str) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_owned()),
        ..file_panel(file)
    }
}

fn title(title: Option<&str>) -> PanelUpdate {
    PanelUpdate {
        content: None,
        title: Some(title.map(str::to_owned)),
    }
}

/// The reads of followed files asked for, as `(panel, path)`.
fn follows(effects: &[PanelEffect]) -> Vec<(String, String)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::ReadFollowed { panel, path, .. } => {
                Some((panel.clone(), path.as_str().to_owned()))
            }
            _ => None,
        })
        .collect()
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

fn deletes(effects: &[PanelEffect]) -> Vec<(SaveTicket, Vec<(&'static str, FileMark)>)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            PanelEffect::Delete { ticket, files, .. } => Some((*ticket, files.clone())),
            _ => None,
        })
        .collect()
}

fn checks(effects: &[PanelEffect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, PanelEffect::Check { .. }))
        .count()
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
    /// A loaded space with no panel folders.
    fn new() -> Rig {
        let mut rig = Rig {
            store: PanelStore::new(PanelTiming::default()),
            ids: Counter(1_000),
            now: 10_000,
        };
        rig.store.start(rig.t());
        rig.store.add_space(&space(), rig.t());
        rig.no_scratch();
        rig.store.apply_listing(&space(), Ok(None), rig.t());
        rig.fx();
        rig.store.take_events();
        rig
    }

    fn no_scratch(&mut self) {
        self.store.apply_scratch_listing(
            Ok(ScratchListing {
                dirs: Vec::new(),
                truncated: false,
            }),
            self.t(),
        );
    }

    /// A loaded space with the file panel `p` of `docs/plan.md` titled `Plan`, saved, and its
    /// first read out.
    fn opened() -> Rig {
        let mut rig = Rig::new();
        rig.create(PanelCreate {
            title: Some("Plan".to_owned()),
            ..named("p", PLAN)
        })
        .unwrap();
        rig.finish_save();
        rig.store.take_events();
        rig
    }

    /// [`Rig::opened`] with the file's text read.
    fn shown(first: &str) -> Rig {
        let mut rig = Rig::opened();
        rig.answer("p", text(first));
        rig.store.take_events();
        rig
    }

    fn t(&self) -> Millis {
        Millis(self.now)
    }

    fn fx(&mut self) -> Vec<PanelEffect> {
        self.store.take_effects()
    }

    fn tick(&mut self, after_ms: u64) -> Vec<PanelEffect> {
        self.now += after_ms;
        self.store.tick(self.t(), 0);
        self.fx()
    }

    fn create(&mut self, create: PanelCreate) -> Result<(PanelView, bool), PanelApiError> {
        self.store
            .create_with_outcome(&space(), create, self.t(), 0, &mut self.ids)
            .map(|outcome| (outcome.view, outcome.created))
    }

    /// Applies the one Save asked for as done, and returns its files and the other effects.
    fn finish_save(&mut self) -> (Vec<FileWrite>, Vec<PanelEffect>) {
        let fx = self.fx();
        let mut all = saves(&fx);
        assert_eq!(all.len(), 1, "{fx:?}");
        let (ticket, files) = all.remove(0);
        self.store.apply_saved(ticket, done(&files), self.t());
        (files, fx)
    }

    fn answer(&mut self, id: &str, read: Result<FollowedText, FileProblem>) {
        self.answer_of(id, PLAN, read);
    }

    fn answer_of(&mut self, id: &str, file: &str, read: Result<FollowedText, FileProblem>) {
        self.store
            .apply_followed(&space(), id, &path(file), read, self.t(), &mut self.ids);
    }

    fn touched(&mut self, file: &str) {
        self.store
            .apply_followed_change(&space(), &path(file), self.t());
    }

    /// The file changes and is read after the debounce, with `read` as the answer.
    fn save_file(&mut self, read: Result<FollowedText, FileProblem>) {
        self.touched(PLAN);
        let fx = self.tick(DEBOUNCE);
        assert_eq!(follows(&fx), [("p".to_owned(), PLAN.to_owned())]);
        self.answer("p", read);
    }

    /// `panels/<id>/panel.json` changes on disk and is read.
    fn json_on_disk(&mut self, id: &str, bytes: &str) {
        self.store
            .apply_change(&space(), &format!("panels/{id}/panel.json"), self.t());
        self.tick(DEBOUNCE);
        self.read_json(id, bytes);
    }

    fn read_json(&mut self, id: &str, bytes: &str) {
        self.store.apply_read(
            &PanelFolder::Workspace {
                space: space(),
                panel: id.to_owned(),
            },
            "panel.json",
            PanelRead::Found {
                bytes: bytes.as_bytes().to_vec(),
                hash: hash_of(bytes.as_bytes()),
            },
            self.t(),
            &mut self.ids,
        );
    }

    fn get(&self, id: &str) -> (PanelView, String) {
        let (view, source) = self.store.get(&space(), id).unwrap();
        (view, source.to_owned())
    }

    /// State, text, error code and the problem beside the text of `p`.
    fn seen(&self) -> (PanelState, String, Option<String>, Option<String>) {
        let (view, source) = self.get("p");
        (
            view.state,
            source,
            view.error.map(|error| error.code),
            view.followed_problem.map(|problem| problem.code),
        )
    }

    fn revision(&self) -> u64 {
        self.get("p").0.revision
    }

    fn events(&mut self) -> Vec<(u64, PanelState)> {
        self.store
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                PanelEvent::Changed {
                    revision, state, ..
                } => Some((revision, state)),
                PanelEvent::Listing { .. } | PanelEvent::PluginChanged { .. } => None,
            })
            .collect()
    }
}

fn validated(
    source: &str,
    problem: Option<&str>,
) -> (PanelState, String, Option<String>, Option<String>) {
    (
        PanelState::Validated,
        source.to_owned(),
        None,
        problem.map(str::to_owned),
    )
}

fn failed(code: &str) -> (PanelState, String, Option<String>, Option<String>) {
    (
        PanelState::Failed,
        String::new(),
        Some(code.to_owned()),
        None,
    )
}

fn validating() -> (PanelState, String, Option<String>, Option<String>) {
    (PanelState::Validating, String::new(), None, None)
}

// ---- creating

#[test]
fn a_create_writes_only_panel_json_and_reads_the_file() {
    let mut rig = Rig::new();
    let (view, created) = rig.create(named("p", PLAN)).unwrap();
    assert!(created);
    assert_eq!(view.state, PanelState::Validating);
    assert_eq!(view.file.title.as_deref(), Some(PLAN));
    assert_eq!(view.file.body.wire_renderer(), Renderer::Markdown);
    let (files, fx) = rig.finish_save();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file, "panel.json");
    assert_eq!(files[0].expected, Some(FileMark::Missing));
    let saved = parse_view_panel("p", &files[0].bytes).unwrap();
    assert_eq!(saved.body, PanelBody::File(path(PLAN)));
    // The path as a title is only shown; the file keeps saying there is none.
    assert_eq!(saved.title, None);
    assert_eq!(follows(&fx), [("p".to_owned(), PLAN.to_owned())]);
    assert_eq!(checks(&fx), 0);
    assert_eq!(rig.store.followed_files(&space()), [path(PLAN)]);
}

#[test]
fn the_first_text_fills_the_created_revision() {
    let mut rig = Rig::opened();
    let made = rig.revision();
    rig.answer("p", text("# plan"));
    assert_eq!(rig.seen(), validated("# plan", None));
    assert_eq!(rig.revision(), made);
    assert_eq!(rig.events(), [(made, PanelState::Validated)]);
}

#[test]
fn a_missing_file_opens_as_failed() {
    let mut rig = Rig::opened();
    let made = rig.revision();
    rig.answer("p", Err(FileProblem::Missing));
    assert_eq!(rig.seen(), failed("file_missing"));
    let (view, _) = rig.get("p");
    assert_eq!(view.revision, made);
    assert_eq!(view.error.unwrap().message, "the file doesn't exist");
    assert_eq!(rig.events(), [(made, PanelState::Failed)]);
    // It is read again only once a change is reported.
    assert!(follows(&rig.tick(60_000)).is_empty());
}

#[test]
fn a_file_that_appears_takes_a_new_revision() {
    let mut rig = Rig::opened();
    rig.answer("p", Err(FileProblem::Missing));
    let failed_at = rig.revision();
    rig.save_file(text("here"));
    assert_eq!(rig.seen(), validated("here", None));
    assert!(rig.revision() > failed_at);
}

#[test]
fn a_live_panel_of_the_file_answers_a_create() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    let result = rig.store.create_guarded(
        &space(),
        file_panel(PLAN),
        Millis(0),
        0,
        &mut rig.ids,
        || panic!("the placement is checked only when a panel has to be shown"),
        |_| Ok(()),
    );
    let outcome = result.unwrap();
    assert!(!outcome.created);
    assert_eq!(
        (outcome.view.id.as_str(), outcome.view.revision),
        ("p", before)
    );
    assert!(rig.fx().is_empty());
}

#[test]
fn the_first_of_two_panels_answers() {
    let mut rig = Rig::new();
    rig.store.apply_listing(
        &space(),
        Ok(Some(DirListing {
            entries: ["b", "a"]
                .map(|name| ListedEntry {
                    name: name.to_owned(),
                    kind: EntryKind::Directory,
                })
                .to_vec(),
            truncated: false,
        })),
        rig.t(),
    );
    rig.read_json("b", &json(PLAN, "B"));
    rig.read_json("a", &json(PLAN, "A"));
    let (view, created) = rig.create(file_panel(PLAN)).unwrap();
    assert_eq!((view.id.as_str(), created), ("a", false));
    assert_eq!(rig.store.followed_files(&space()), [path(PLAN)]);
    // One change reads the file for both.
    rig.fx();
    rig.answer("a", text("x"));
    rig.answer("b", text("x"));
    rig.touched(PLAN);
    assert_eq!(follows(&rig.tick(DEBOUNCE)).len(), 2);
}

#[test]
fn the_limit_stops_only_a_new_panel() {
    let mut rig = Rig::new();
    for at in 0..100 {
        rig.create(named(&format!("p{at:02}"), &format!("{at}.md")))
            .unwrap();
        rig.finish_save();
    }
    rig.store.close(&space(), "p07", rig.t()).unwrap();
    let (view, created) = rig.create(file_panel("3.md")).unwrap();
    assert_eq!((view.id.as_str(), created), ("p03", false));
    let (view, created) = rig.create(file_panel("7.md")).unwrap();
    assert_eq!((view.id.as_str(), created), ("p07", false));
    assert!(matches!(
        rig.create(file_panel("new.md")),
        Err(PanelApiError::PanelLimit {
            count: 100,
            limit: 100
        })
    ));
}

#[test]
fn a_file_panel_is_never_scratch() {
    let mut rig = Rig::new();
    let refused = rig
        .create(PanelCreate {
            lifetime: Lifetime::Scratch,
            ..file_panel(PLAN)
        })
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "lifetime must be persistent: a file panel is never a scratch panel"
    );

    // A scratch folder that names a file is skipped.
    let dir = ScratchDir {
        key: space().sha256_hex(),
        panel: "s".to_owned(),
    };
    rig.store.apply_scratch_listing(
        Ok(ScratchListing {
            dirs: vec![dir.clone()],
            truncated: false,
        }),
        rig.t(),
    );
    let at = PanelFolder::Scratch(dir);
    for (file, bytes) in [
        (
            "scratch.json",
            r#"{"version":1,"space":"/work/app","changed_at_ms":1}"#.to_owned(),
        ),
        ("panel.json", json(PLAN, "S")),
    ] {
        let read = PanelRead::Found {
            hash: hash_of(bytes.as_bytes()),
            bytes: bytes.into_bytes(),
        };
        rig.store
            .apply_read(&at, file, read, Millis(0), &mut rig.ids);
    }
    assert!(rig.store.get(&space(), "s").is_err());
    let logged = rig.fx().into_iter().any(|effect| {
        matches!(effect, PanelEffect::Log { text } if text.contains("a file panel can't be a scratch panel"))
    });
    assert!(logged);
}

// ---- changes of the file

#[test]
fn the_same_text_takes_no_revision() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    rig.save_file(text("one"));
    assert_eq!(rig.revision(), before);
    assert_eq!(rig.events(), []);
    rig.save_file(text("two"));
    assert!(rig.revision() > before);
    assert_eq!(rig.seen(), validated("two", None));
}

#[test]
fn constant_writes_still_show() {
    let mut rig = Rig::shown("0");
    let start = rig.now;
    let mut read_at = Vec::new();
    for write in 1..=60 {
        rig.touched(PLAN);
        if !follows(&rig.tick(100)).is_empty() {
            read_at.push(rig.now - start);
            rig.answer("p", text(&write.to_string()));
        }
    }
    assert_eq!(read_at, [2_000, 4_000, 6_000]);
}

#[test]
fn a_change_during_a_read_is_read_after_it() {
    let mut rig = Rig::opened();
    rig.touched(PLAN);
    assert!(
        follows(&rig.tick(DEBOUNCE)).is_empty(),
        "one read at a time"
    );
    assert!(rig.store.next_deadline().is_none_or(|at| at > rig.t()));
    rig.answer("p", text("old"));
    assert_eq!(follows(&rig.tick(0)).len(), 1);
}

#[test]
fn a_deleted_file_keeps_the_last_text() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    rig.save_file(Err(FileProblem::Missing));
    assert_eq!(rig.seen(), validated("one", Some("file_missing")));
    assert_eq!(rig.events(), [(before, PanelState::Validated)]);
    // The same problem again changes nothing.
    rig.save_file(Err(FileProblem::Missing));
    assert_eq!(rig.events(), []);
}

#[test]
fn the_same_text_back_only_clears_the_problem() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    rig.save_file(Err(FileProblem::Missing));
    rig.events();
    rig.save_file(text("one"));
    assert_eq!(rig.seen(), validated("one", None));
    assert_eq!(rig.events(), [(before, PanelState::Validated)]);
}

#[test]
fn new_text_after_a_problem_takes_a_revision() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    rig.save_file(Err(FileProblem::Missing));
    rig.save_file(text("two"));
    assert_eq!(rig.seen(), validated("two", None));
    assert!(rig.revision() > before);
}

#[test]
fn a_file_that_stops_fitting_keeps_the_last_text() {
    for (problem, code) in [
        (FileProblem::TooLarge { max_bytes: 204_800 }, "too_large"),
        (FileProblem::InvalidUtf8, "invalid_utf8"),
    ] {
        let mut rig = Rig::shown("one");
        let before = rig.revision();
        rig.save_file(Err(problem));
        assert_eq!(rig.seen(), validated("one", Some(code)));
        assert_eq!(rig.revision(), before);
    }
}

#[test]
fn a_text_larger_than_a_frame_is_shown() {
    let mut rig = Rig::shown("one");
    let large = "\u{1}".repeat(2_097_152);
    rig.save_file(text(&large));
    assert_eq!(rig.seen(), validated(&large, None));
}

#[test]
fn an_unreadable_file_is_retried() {
    for (problem, code) in [
        (
            FileProblem::Unreadable("denied".to_owned()),
            "file_unreadable",
        ),
        (FileProblem::Outside, "file_outside"),
        (FileProblem::InsideGit, "file_outside"),
    ] {
        let mut rig = Rig::shown("one");
        rig.save_file(Err(problem));
        assert_eq!(rig.seen(), validated("one", Some(code)));
        assert_eq!(rig.store.next_deadline(), Some(Millis(rig.now + RETRY)));
        assert!(follows(&rig.tick(RETRY - 1)).is_empty());
        assert_eq!(follows(&rig.tick(1)).len(), 1);
        rig.answer("p", text("one"));
        assert_eq!(rig.seen(), validated("one", None));
        assert!(follows(&rig.tick(60_000)).is_empty());
    }
}

#[test]
fn a_resting_space_reads_no_followed_file() {
    let read = [("p".to_owned(), PLAN.to_owned())];
    let rest = |rig: &mut Rig, rests| rig.store.rest_followed(&space(), rests);

    // A retry is due.
    let mut rig = Rig::shown("one");
    rig.save_file(Err(FileProblem::Outside));
    rest(&mut rig, true);
    assert!(follows(&rig.tick(3 * RETRY)).is_empty());
    rest(&mut rig, false);
    assert_eq!(follows(&rig.tick(0)), read);

    // A change was reported.
    let mut rig = Rig::shown("one");
    rig.touched(PLAN);
    rest(&mut rig, true);
    assert!(follows(&rig.tick(3 * RETRY)).is_empty());
    rest(&mut rig, false);
    assert_eq!(follows(&rig.tick(0)), read);

    // A read was out, and ends with a problem that is tried again.
    let mut rig = Rig::shown("one");
    rig.touched(PLAN);
    assert_eq!(follows(&rig.tick(DEBOUNCE)), read);
    rest(&mut rig, true);
    rig.answer("p", Err(FileProblem::Outside));
    assert_eq!(rig.seen(), validated("one", Some("file_outside")));
    assert!(follows(&rig.tick(3 * RETRY)).is_empty());
    rest(&mut rig, false);
    assert_eq!(follows(&rig.tick(0)), read);
}

// ---- panel.json

#[test]
fn a_late_read_of_the_old_path_is_ignored() {
    let mut rig = Rig::shown("old");
    let before = rig.revision();
    rig.touched(PLAN);
    assert_eq!(follows(&rig.tick(DEBOUNCE)).len(), 1);
    rig.json_on_disk("p", &json("docs/next.md", "Next"));
    assert_eq!(rig.seen(), validating());
    let named_at = rig.revision();
    assert!(named_at > before);
    assert_eq!(
        follows(&rig.fx()),
        [("p".to_owned(), "docs/next.md".to_owned())]
    );
    assert_eq!(rig.store.followed_files(&space()), [path("docs/next.md")]);
    rig.answer("p", text("late"));
    assert_eq!(rig.seen(), validating());
    rig.answer_of("p", "docs/next.md", text("next"));
    assert_eq!(rig.seen(), validated("next", None));
    assert_eq!(rig.revision(), named_at);
}

#[test]
fn an_invalid_panel_json_keeps_following() {
    let mut rig = Rig::shown("one");
    rig.json_on_disk("p", "{");
    assert!(rig.get("p").0.file_error.is_some());
    assert_eq!(rig.store.followed_files(&space()), [path(PLAN)]);
    rig.save_file(text("two"));
    assert_eq!(rig.seen(), validated("two", None));
}

#[test]
fn a_title_edit_on_disk_keeps_the_last_text() {
    let mut rig = Rig::shown("one");
    rig.save_file(Err(FileProblem::Missing));
    let before = rig.revision();
    rig.json_on_disk("p", &json(PLAN, "Renamed"));
    assert_eq!(rig.seen(), validated("one", Some("file_missing")));
    let (view, _) = rig.get("p");
    assert_eq!(view.file.title.as_deref(), Some("Renamed"));
    assert!(view.revision > before);
    assert!(follows(&rig.fx()).is_empty());
}

#[test]
fn a_file_panel_edited_into_a_plain_one_reads_its_content() {
    let mut rig = Rig::shown("one");
    rig.json_on_disk("p", r#"{"version":1,"renderer":"markdown"}"#);
    rig.store.apply_read(
        &PanelFolder::Workspace {
            space: space(),
            panel: "p".to_owned(),
        },
        "content.md",
        PanelRead::Found {
            bytes: b"mine".to_vec(),
            hash: hash_of(b"mine"),
        },
        Millis(0),
        &mut rig.ids,
    );
    assert_eq!(rig.seen(), validated("mine", None));
    assert!(rig.store.followed_files(&space()).is_empty());
}

// ---- updates

#[test]
fn a_file_panel_takes_no_content() {
    let mut rig = Rig::shown("one");
    let refused = rig
        .store
        .update(
            &space(),
            "p",
            PanelUpdate {
                content: Some("mine".to_owned()),
                title: None,
            },
            Millis(0),
            0,
            &mut rig.ids,
        )
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "content can't be changed: a file panel has no content; edit the file itself"
    );
}

/// Gives `p` a title, and says that it took a revision and which reads it asked for.
fn retitle(rig: &mut Rig) -> Vec<(String, String)> {
    let before = rig.revision();
    rig.store
        .update(
            &space(),
            "p",
            title(Some("Renamed")),
            Millis(0),
            0,
            &mut rig.ids,
        )
        .unwrap();
    assert!(rig.revision() > before);
    follows(&rig.finish_save().1)
}

#[test]
fn a_title_change_keeps_the_first_read() {
    let mut rig = Rig::opened();
    assert!(retitle(&mut rig).is_empty(), "the first read is still out");
    let renamed = rig.revision();
    assert_eq!(rig.seen(), validating());
    rig.answer("p", text("one"));
    assert_eq!(rig.seen(), validated("one", None));
    assert_eq!(rig.revision(), renamed);
}

#[test]
fn a_title_change_keeps_the_problem_of_an_unread_file() {
    let mut rig = Rig::opened();
    rig.answer("p", Err(FileProblem::NotRegular));
    assert!(retitle(&mut rig).is_empty());
    assert_eq!(rig.seen(), failed("file_not_regular"));
}

#[test]
fn a_title_change_keeps_the_text_and_problem() {
    let mut rig = Rig::shown("one");
    assert!(retitle(&mut rig).is_empty());
    assert_eq!(rig.seen(), validated("one", None));

    let mut rig = Rig::shown("one");
    rig.save_file(Err(FileProblem::Outside));
    assert!(retitle(&mut rig).is_empty());
    assert_eq!(rig.seen(), validated("one", Some("file_outside")));
}

#[test]
fn a_cleared_title_shows_the_path() {
    let mut rig = Rig::shown("one");
    let view = rig
        .store
        .update(&space(), "p", title(None), Millis(0), 0, &mut rig.ids)
        .unwrap();
    assert_eq!(view.file.title.as_deref(), Some(PLAN));
}

// ---- close, reopen, remove

#[test]
fn a_closed_file_panel_follows_nothing() {
    let mut rig = Rig::shown("one");
    rig.touched(PLAN);
    let closed = rig.store.close(&space(), "p", rig.t()).unwrap();
    assert_eq!(closed.state, PanelState::Removed);
    assert!(rig.store.followed_files(&space()).is_empty());
    rig.events();
    rig.touched(PLAN);
    assert!(rig.tick(60_000).is_empty());
    rig.answer("p", text("late"));
    assert_eq!(rig.events(), []);
    assert_eq!(rig.get("p").1, "");
}

/// The text can have 2 MiB, so its memory goes with it, not only its length.
#[test]
fn a_closed_file_panel_holds_no_text() {
    let mut rig = Rig::shown("one");
    let (_, shown) = rig.store.get(&space(), "p").unwrap();
    let held = shown.as_ptr();
    rig.store.close(&space(), "p", rig.t()).unwrap();
    // Only a panel that is shown lends out its own text.
    rig.create(file_panel(PLAN)).unwrap();
    let (_, left) = rig.store.get(&space(), "p").unwrap();
    assert_eq!(left, "");
    assert_ne!(left.as_ptr(), held);
}

#[test]
fn reopen_shows_the_panel_with_or_without_its_file() {
    for (read, seen) in [
        (text("two"), validated("two", None)),
        (Err(FileProblem::Missing), failed("file_missing")),
    ] {
        let mut rig = Rig::shown("one");
        let before = rig.revision();
        rig.store.close(&space(), "p", rig.t()).unwrap();
        rig.store.reopen(&space(), "p", rig.t()).unwrap();
        rig.read_json("p", &json(PLAN, "Plan"));
        let view = rig.store.reopen_outcome(&space(), "p").unwrap();
        assert!(view.revision > before);
        assert_eq!(rig.seen(), validating());
        assert_eq!(follows(&rig.fx()).len(), 1);
        rig.answer("p", read);
        assert_eq!(rig.seen(), seen);
    }
}

#[test]
fn opening_a_closed_file_shows_its_panel_again() {
    let mut rig = Rig::shown("one");
    let before = rig.revision();
    rig.store.close(&space(), "p", rig.t()).unwrap();
    let (view, created) = rig.create(file_panel(PLAN)).unwrap();
    assert_eq!((view.id.as_str(), created), ("p", false));
    assert_eq!(view.file.title.as_deref(), Some("Plan"));
    assert_eq!(view.state, PanelState::Validating);
    assert!(view.revision > before);
    let fx = rig.fx();
    assert!(saves(&fx).is_empty(), "panel.json is already there: {fx:?}");
    assert_eq!(follows(&fx).len(), 1);
    rig.answer("p", text("one"));
    assert_eq!(rig.seen(), validated("one", None));
    assert!(rig.store.list(&space()).unwrap().closed.is_empty());
}

#[test]
fn opening_a_closed_file_needs_its_placement() {
    let mut rig = Rig::shown("one");
    rig.store.close(&space(), "p", rig.t()).unwrap();
    let refused = rig.store.create_guarded(
        &space(),
        file_panel(PLAN),
        Millis(0),
        0,
        &mut rig.ids,
        || Err(PanelApiError::LayoutLoading),
        |_| Ok(()),
    );
    assert_eq!(refused.unwrap_err(), PanelApiError::LayoutLoading);
    assert_eq!(rig.get("p").0.state, PanelState::Removed);
}

#[test]
fn a_panel_closed_before_it_was_saved_is_saved_when_it_is_shown_again() {
    let mut rig = Rig::new();
    rig.create(named("p", PLAN)).unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    let failed = SaveReport {
        written: Vec::new(),
        end: SaveEnd::Failed {
            file: "panel.json",
            error: StoreError::Unavailable("full".to_owned()),
        },
    };
    rig.store.apply_saved(ticket, failed, rig.t());
    rig.store.close(&space(), "p", rig.t()).unwrap();
    rig.fx();
    let (view, created) = rig.create(file_panel(PLAN)).unwrap();
    assert_eq!((view.id.as_str(), created), ("p", false));
    let (files, _) = rig.finish_save();
    assert_eq!(files[0].file, "panel.json");
    assert_eq!(rig.get("p").0.file_error, None);
}

#[test]
fn a_lost_title_is_saved_when_the_panel_is_shown_again() {
    let mut rig = Rig::shown("one");
    rig.store
        .update(
            &space(),
            "p",
            title(Some("New")),
            Millis(0),
            0,
            &mut rig.ids,
        )
        .unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    let failed = SaveReport {
        written: Vec::new(),
        end: SaveEnd::Failed {
            file: "panel.json",
            error: StoreError::Unavailable("full".to_owned()),
        },
    };
    rig.store.apply_saved(ticket, failed, rig.t());
    rig.store.close(&space(), "p", rig.t()).unwrap();
    rig.create(file_panel(PLAN)).unwrap();
    let (files, _) = rig.finish_save();
    let saved = parse_view_panel("p", &files[0].bytes).unwrap();
    assert_eq!(saved.title.as_deref(), Some("New"));
}

#[test]
fn a_title_whose_save_waited_at_the_close_is_saved_when_the_panel_is_shown_again() {
    let mut rig = Rig::new();
    rig.create(named("p", PLAN)).unwrap();
    let (files, _) = rig.finish_save();
    let on_disk = String::from_utf8(files[0].bytes.clone()).unwrap();
    rig.answer("p", text("one"));
    rig.store
        .update(
            &space(),
            "p",
            title(Some("New")),
            Millis(0),
            0,
            &mut rig.ids,
        )
        .unwrap();
    let (ticket, _) = saves(&rig.fx()).remove(0);
    let conflict = SaveReport {
        written: Vec::new(),
        end: SaveEnd::Conflict { file: "panel.json" },
    };
    rig.store.apply_saved(ticket, conflict, rig.t());
    // The file is as it was, so the save is tried again later. The close comes first.
    rig.read_json("p", &on_disk);
    assert!(saves(&rig.tick(RETRY - 1)).is_empty());
    rig.store.close(&space(), "p", rig.t()).unwrap();
    assert!(saves(&rig.tick(1)).is_empty());
    rig.create(file_panel(PLAN)).unwrap();
    let (files, _) = rig.finish_save();
    let saved = parse_view_panel("p", &files[0].bytes).unwrap();
    assert_eq!(saved.title.as_deref(), Some("New"));
}

#[test]
fn a_removed_panel_has_no_problem_beside_its_text() {
    let mut rig = Rig::shown("one");
    rig.save_file(Err(FileProblem::Missing));
    assert_eq!(rig.seen(), validated("one", Some("file_missing")));
    let removed = rig.store.remove(&space(), "p", rig.t()).unwrap();
    assert_eq!(removed.followed_problem, None);
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    assert_eq!(rig.seen(), validated("one", Some("file_missing")));
}

#[test]
fn a_remove_deletes_only_panel_json() {
    let mut rig = Rig::shown("one");
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    assert!(rig.store.followed_files(&space()).is_empty());
    let files = deletes(&rig.fx()).remove(0).1;
    assert_eq!(
        files.iter().map(|(file, _)| *file).collect::<Vec<_>>(),
        ["panel.json"]
    );
}

#[test]
fn a_conflicted_remove_reads_the_file_again() {
    let mut rig = Rig::opened();
    rig.fx();
    rig.store.remove(&space(), "p", rig.t()).unwrap();
    // The first read ends while the panel is out of sight: its text isn't used.
    rig.answer("p", text("one"));
    assert_eq!(rig.get("p").0.state, PanelState::Removed);
    let (ticket, _) = deletes(&rig.fx()).remove(0);
    rig.store.apply_deleted(
        ticket,
        SaveReport {
            written: Vec::new(),
            end: SaveEnd::Conflict { file: "panel.json" },
        },
        rig.t(),
    );
    assert_eq!(rig.seen(), validating());
    let fx = rig.fx();
    assert_eq!(follows(&fx).len(), 1);
    assert_eq!(checks(&fx), 0);
    assert_eq!(rig.store.followed_files(&space()), [path(PLAN)]);
    rig.answer("p", text("one"));
    assert_eq!(rig.seen(), validated("one", None));
}

#[test]
fn a_file_panel_cannot_be_pinned() {
    let mut rig = Rig::shown("one");
    assert!(matches!(
        rig.store.pin(&space(), "p", Millis(0)),
        Err(PanelApiError::NotScratch { .. })
    ));
}

fn landing(rig: &Rig, id: &str, file: &str) -> OpenLanding {
    rig.store.open_landing(&space(), id, &path(file))
}

#[test]
fn the_paths_of_live_panels_come_first() {
    let mut rig = Rig::shown("one");
    rig.store.close(&space(), "p", rig.t()).unwrap();
    let (gone, _) = rig.create(file_panel("docs/a.md")).unwrap();
    rig.create(file_panel("docs/z.md")).unwrap();
    let mut paths = rig.store.file_panel_paths(&space());
    assert_eq!(paths.pop(), Some(path(PLAN)));
    paths.sort();
    assert_eq!(paths, [path("docs/a.md"), path("docs/z.md")]);
    rig.store.remove(&space(), &gone.id, rig.t()).unwrap();
    assert_eq!(
        rig.store.file_panel_paths(&space()),
        [path("docs/z.md"), path(PLAN)]
    );
}

#[test]
fn an_open_answer_ignores_the_revision() {
    let mut rig = Rig::new();
    let (view, made) = rig.create(file_panel(PLAN)).unwrap();
    assert!(made);
    assert_eq!(landing(&rig, &view.id, PLAN), OpenLanding::Writing);
    let (files, _) = rig.finish_save();
    assert_eq!(files.len(), 1);
    rig.answer(&view.id, text("one"));
    rig.touched(PLAN);
    rig.tick(DEBOUNCE);
    rig.answer(&view.id, text("two"));
    assert!(rig.get(&view.id).0.revision > view.revision);
    assert_eq!(landing(&rig, &view.id, PLAN), OpenLanding::Landed);
}

#[test]
fn an_open_answer_refuses_a_panel_that_is_gone() {
    let closed = |rig: &mut Rig| rig.store.close(&space(), "p", rig.t()).unwrap();
    let removed = |rig: &mut Rig| rig.store.remove(&space(), "p", rig.t()).unwrap();
    let moved = |rig: &mut Rig| rig.json_on_disk("p", &json("docs/other.md", "Plan"));
    let plain = |rig: &mut Rig| {
        rig.json_on_disk("p", r#"{"version":1,"renderer":"markdown"}"#);
        let at = PanelFolder::Workspace {
            space: space(),
            panel: "p".to_owned(),
        };
        let read = PanelRead::Found {
            bytes: b"mine".to_vec(),
            hash: hash_of(b"mine"),
        };
        rig.store
            .apply_read(&at, "content.md", read, Millis(0), &mut rig.ids);
    };
    let changes: [&dyn Fn(&mut Rig); 4] = [
        &|rig| drop(closed(rig)),
        &|rig| drop(removed(rig)),
        &moved,
        &plain,
    ];
    for change in changes {
        let mut rig = Rig::shown("one");
        assert_eq!(landing(&rig, "p", PLAN), OpenLanding::Landed);
        change(&mut rig);
        assert_eq!(landing(&rig, "p", PLAN), OpenLanding::Gone);
    }
    assert_eq!(landing(&Rig::new(), "p", PLAN), OpenLanding::Gone);
}
