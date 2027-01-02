//! What agents and the user may do to the Tracker's items.

use combine_protocol::TermId;
use combined::core::{
    decode_items, decode_thread, encode_items, IdSource, ItemCall, ItemFields, ItemThread,
    PanelApiError, Tracker, TrackerRefusal, DONE_ITEMS_MAX, DONE_ITEM_MAX_AGE_MS,
    OPEN_ITEMS_HOST_MAX, OPEN_ITEMS_SPACE_MAX, TRACKER_MAX_BYTES,
};
use combined::model::{DoneBy, ItemDone, ItemLink, ItemStatus, SpaceId, ThreadAgent, TrackerItem};
use ItemStatus::{Blocked, Done, InProgress, Todo, WaitingOnOperator};

const OPEN: [ItemStatus; 4] = [Todo, InProgress, WaitingOnOperator, Blocked];

struct Ids(u64);

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn space(name: &str) -> SpaceId {
    SpaceId(name.to_owned())
}

fn agent(terminal: &str) -> ThreadAgent {
    ThreadAgent {
        instance: "core-a".to_owned(),
        terminal: TermId(terminal.to_owned()),
        app: "codex".to_owned(),
    }
}

fn fields(title: &str, status: ItemStatus) -> ItemFields {
    ItemFields {
        title: Some(title.to_owned()),
        status: Some(status),
        ..ItemFields::default()
    }
}

fn status(status: ItemStatus) -> ItemFields {
    ItemFields {
        status: Some(status),
        ..ItemFields::default()
    }
}

fn url(address: &str) -> ItemLink {
    ItemLink::Url(address.to_owned())
}

fn panel_title(id: &str) -> Result<Option<String>, PanelApiError> {
    match id {
        "plan" => Ok(Some(format!(" The\n\u{202e}plan {}", "x".repeat(300)))),
        "blank" => Ok(Some("\u{200b}".to_owned())),
        "bare" => Ok(None),
        "soon" => Err(PanelApiError::SpaceLoading),
        _ => Err(PanelApiError::UnknownPanel { id: id.to_owned() }),
    }
}

/// A tracker, its IDs and a clock. Calls come from no proven agent unless one is named.
struct Rig {
    tracker: Tracker,
    ids: Ids,
    now: u64,
    /// The user's answers were handed over.
    heard: bool,
}

type Change = fn(&mut TrackerItem);
type Outcome = Result<TrackerItem, TrackerRefusal>;

impl Rig {
    fn new() -> Rig {
        Rig {
            tracker: Tracker::default(),
            ids: Ids(40),
            now: 1_000,
            heard: false,
        }
    }

    fn call<R>(
        &mut self,
        space: &SpaceId,
        caller: Option<&ThreadAgent>,
        owner_here: bool,
        run: impl FnOnce(&mut Tracker, ItemCall<'_>, &mut Ids) -> R,
    ) -> R {
        let heard = self.heard;
        let call = ItemCall {
            space,
            caller,
            owner_here: &|_| owner_here,
            heard: &|_| heard,
            panel: &panel_title,
            now_ms: self.now,
        };
        run(&mut self.tracker, call, &mut self.ids)
    }

    fn add_in(&mut self, name: &str, key: Option<&str>, fields: ItemFields) -> Outcome {
        let key = key.map(str::to_owned);
        self.call(&space(name), None, true, |tracker, call, ids| {
            tracker.add(call, ids, key, fields)
        })
    }

    fn add(&mut self, title: &str, status: ItemStatus) -> TrackerItem {
        self.add_in("/p", None, fields(title, status)).unwrap()
    }

    fn update(&mut self, id: u64, fields: ItemFields) -> Outcome {
        self.call(&space("/p"), None, true, |tracker, call, _| {
            tracker.update(call, id, fields)
        })
    }

    fn remove(&mut self, id: u64) -> Outcome {
        self.call(&space("/p"), None, true, |tracker, call, _| {
            tracker.remove(call, id)
        })
    }

    fn finish(&mut self, id: u64) -> Outcome {
        self.tracker.finish(id, self.now)
    }

    fn reopen(&mut self, id: u64) -> Outcome {
        self.tracker.reopen(id, self.now)
    }

    /// As the server does after each call.
    fn wait(&mut self, id: u64) -> Option<u64> {
        self.tracker.name_waits(&mut self.ids);
        self.item(id).unwrap().wait
    }

    fn item(&self, id: u64) -> Option<&TrackerItem> {
        self.tracker.items().iter().find(|item| item.id == id)
    }

    /// Runs a call that must be refused and change nothing.
    fn refused(&mut self, run: impl FnOnce(&mut Rig) -> Outcome) -> TrackerRefusal {
        let before = (self.tracker.items().to_vec(), self.tracker.revision());
        let refusal = run(self).unwrap_err();
        assert_eq!(
            (self.tracker.items().to_vec(), self.tracker.revision()),
            before
        );
        refusal
    }
}

fn is_invalid(refusal: &TrackerRefusal) -> bool {
    matches!(refusal, TrackerRefusal::Invalid(_))
}

#[test]
fn an_item_is_added() {
    let mut rig = Rig::new();
    assert_eq!(rig.tracker.revision(), 0);
    let plain = rig.add("Pick a name", WaitingOnOperator);
    assert_eq!(
        plain,
        TrackerItem {
            id: 41,
            space: space("/p"),
            title: "Pick a name".to_owned(),
            status: WaitingOnOperator,
            detail: None,
            links: Vec::new(),
            key: None,
            owner: None,
            written_ms: 1_000,
            checked_ms: 1_000,
            status_ms: 1_000,
            wait: None,
            postponed_until_ms: None,
            done: None,
        }
    );
    let full = ItemFields {
        detail: Some(Some("One\n\n- two".to_owned())),
        links: Some(vec![url("https://example.com/pull/1")]),
        ..fields("Split the tests", Todo)
    };
    let owner = agent("t1");
    let all = rig
        .call(&space("/p"), Some(&owner), true, |tracker, call, ids| {
            tracker.add(call, ids, Some("split".to_owned()), full)
        })
        .unwrap();
    assert_eq!(all.id, 42);
    assert_eq!(all.detail.as_deref(), Some("One\n\n- two"));
    assert_eq!(all.links, [url("https://example.com/pull/1")]);
    assert_eq!(all.key.as_deref(), Some("split"));
    assert_eq!(all.owner, Some(owner));
    assert_eq!(rig.tracker.items(), [plain, all]);
    assert_eq!(rig.tracker.revision(), 2);

    for missing in [
        ItemFields {
            status: None,
            ..fields("No status", Todo)
        },
        status(Todo),
        fields("Already done", Done),
    ] {
        let refusal = rig.refused(|rig| rig.add_in("/p", None, missing));
        assert!(is_invalid(&refusal), "{refusal}");
    }
    let next = rig.add("Next", Todo).id;
    assert_eq!(next, 43);

    // An add never finishes one, also by its key.
    let keyed = rig
        .add_in("/p", Some("key"), fields("Keyed", Todo))
        .unwrap();
    let refusal = rig.refused(|rig| rig.add_in("/p", Some("key"), fields("Keyed", Done)));
    assert!(is_invalid(&refusal), "{refusal}");
    assert_eq!(rig.item(keyed.id).unwrap().status, Todo);
}

#[test]
fn text_and_links_are_checked() {
    let mut rig = Rig::new();
    let mut title = |text: &str| rig.add_in("/p", None, fields(text, Todo)).map(|i| i.title);
    for (given, kept) in [
        ("  two\r\nlines\u{2028}here ", "two lines here"),
        ("a\u{1b}[31mb\u{7}", "a [31mb"),
        ("safe\u{202e}txt.exe\u{2066}", "safe txt.exe"),
        ("a\u{200f}\u{61c} b", "a b"),
        ("Größe", "Größe"),
    ] {
        assert_eq!(title(given).unwrap(), kept);
    }
    assert_eq!(title(&"x".repeat(200)).unwrap().len(), 200);
    assert_eq!(title(&format!("{}\n", "x".repeat(200))).unwrap().len(), 200);
    // Joiners stay in a title that has something to see.
    assert_eq!(title("a\u{200b}b").unwrap(), "a\u{200b}b");
    for refused in [
        "",
        " \n\u{202e} ",
        "\u{200b}\u{2060}\u{feff}",
        "\u{ad} \u{3164}\u{2800}\u{fe0f}",
        &"x".repeat(201),
        &"é".repeat(101),
    ] {
        assert!(is_invalid(&title(refused).unwrap_err()));
    }

    let mut detail = |text: &str| {
        let given = ItemFields {
            detail: Some(Some(text.to_owned())),
            ..fields("t", Todo)
        };
        rig.add_in("/p", None, given).map(|item| item.detail)
    };
    let kept = detail("a\tb\n\u{1b}c\u{85}d").unwrap();
    assert_eq!(kept.as_deref(), Some("a\tb\n c d"));
    assert_eq!(detail(" \n").unwrap(), None);
    assert_eq!(detail(&"x".repeat(2_000)).unwrap().unwrap().len(), 2_000);
    assert!(is_invalid(&detail(&"x".repeat(2_001)).unwrap_err()));

    let mut links = |addresses: &[&str]| {
        let given = ItemFields {
            links: Some(addresses.iter().map(|address| url(address)).collect()),
            ..fields("t", Todo)
        };
        rig.add_in("/p", None, given).map(|item| item.links.len())
    };
    let sized = |bytes: usize| format!("https://e.com/{}", "a".repeat(bytes - 14));
    assert_eq!(links(&["http://e.com", "https://e.com/a?b#c"]), Ok(2));
    assert_eq!(links(&["https://e.com"; 5]), Ok(5));
    assert_eq!(links(&[&sized(2_048)]), Ok(1));
    assert!(is_invalid(&links(&["https://e.com"; 6]).unwrap_err()));
    for refused in [
        "file:///etc/hosts",
        "javascript:alert(1)",
        "https://",
        "https://e.com/a b",
        "e.com",
        "",
        &sized(2_049),
    ] {
        let refusal = links(&["https://e.com", refused]).unwrap_err().to_string();
        assert!(refusal.starts_with("link 2 must be"), "{refusal}");
        assert!(refused.is_empty() || !refusal.contains(refused));
    }

    for refused in ["", "a\nb", &"k".repeat(257)] {
        let refusal = rig.refused(|rig| rig.add_in("/p", Some(refused), fields("t", Todo)));
        assert!(is_invalid(&refusal));
    }
    assert!(rig
        .add_in("/p", Some(&"k".repeat(256)), fields("t", Todo))
        .is_ok());
    let one = rig.add("one", Todo).id;
    assert!(is_invalid(
        &rig.refused(|rig| rig.update(one, fields("", Todo)))
    ));
}

#[test]
fn a_key_names_one_item() {
    let mut rig = Rig::new();
    let first = rig.add_in("/p", Some("k"), fields("One", Todo)).unwrap();
    rig.now += 1;
    let second = rig
        .add_in("/p", Some("k"), fields("Two", InProgress))
        .unwrap();
    assert_eq!((second.id, second.title.as_str()), (first.id, "Two"));
    assert_eq!((second.status, second.status_ms), (InProgress, rig.now));
    assert_eq!(rig.tracker.items().len(), 1);

    let done = rig.finish(first.id).unwrap();
    rig.now += 1;
    let revision = rig.tracker.revision();
    assert_eq!(rig.add_in("/p", Some("k"), fields("Three", Todo)), Ok(done));
    assert_eq!(rig.tracker.revision(), revision);

    let elsewhere = rig.add_in("/q", Some("k"), fields("One", Todo)).unwrap();
    assert_ne!(elsewhere.id, first.id);

    rig.now += DONE_ITEM_MAX_AGE_MS;
    let again = rig.add_in("/p", Some("k"), fields("Four", Todo)).unwrap();
    assert!(again.id > elsewhere.id);
    assert!(rig.item(first.id).is_none());

    rig.remove(again.id).unwrap();
    let last = rig.add_in("/p", Some("k"), fields("Five", Todo)).unwrap();
    assert!(last.id > again.id);
}

#[test]
fn an_item_is_updated() {
    let mut rig = Rig::new();
    let full = ItemFields {
        detail: Some(Some("Why".to_owned())),
        links: Some(vec![url("https://e.com/1"), url("https://e.com/2")]),
        ..fields("One", Todo)
    };
    let mut held = rig.add_in("/p", Some("k"), full).unwrap();
    let id = held.id;
    let changes: [(ItemFields, Change); 5] = [
        (
            ItemFields {
                title: Some("Two".to_owned()),
                ..ItemFields::default()
            },
            |item| item.title = "Two".to_owned(),
        ),
        (
            ItemFields {
                detail: Some(Some("How".to_owned())),
                ..ItemFields::default()
            },
            |item| item.detail = Some("How".to_owned()),
        ),
        (
            ItemFields {
                detail: Some(None),
                ..ItemFields::default()
            },
            |item| item.detail = None,
        ),
        (
            ItemFields {
                links: Some(vec![url("https://e.com/3")]),
                ..ItemFields::default()
            },
            |item| item.links = vec![url("https://e.com/3")],
        ),
        (
            ItemFields {
                links: Some(Vec::new()),
                ..ItemFields::default()
            },
            |item| item.links = Vec::new(),
        ),
    ];
    for (given, change) in changes {
        rig.now += 1;
        change(&mut held);
        (held.written_ms, held.checked_ms) = (rig.now, rig.now);
        let revision = rig.tracker.revision();
        assert_eq!(rig.update(id, given), Ok(held.clone()));
        assert_eq!(rig.item(id), Some(&held));
        assert_eq!(rig.tracker.revision(), revision + 1);
    }

    // Checked, still right: with nothing, and with what it already says.
    for given in [ItemFields::default(), fields("Two", Todo)] {
        rig.now += 1;
        held.checked_ms = rig.now;
        assert_eq!(rig.update(id, given), Ok(held.clone()));
    }

    let other = rig.add_in("/q", None, fields("Theirs", Todo)).unwrap().id;
    for unknown in [other, 7] {
        let refusal = rig.refused(|rig| rig.update(unknown, ItemFields::default()));
        assert_eq!(refusal, TrackerRefusal::UnknownItem(unknown));
    }
    let done = rig.finish(id).unwrap();
    for given in [ItemFields::default(), fields("Three", Todo)] {
        let refusal = rig.refused(|rig| rig.update(id, given));
        assert_eq!(refusal, TrackerRefusal::ItemDone(id));
    }
    rig.now += 1;
    assert_eq!(rig.update(id, status(Done)), Ok(done));
}

#[test]
fn statuses_change() {
    for from in OPEN {
        for to in [Todo, InProgress, WaitingOnOperator, Blocked, Done] {
            let mut rig = Rig::new();
            let id = rig.add("One", from).id;
            rig.now += 5;
            let item = rig.update(id, status(to)).unwrap();
            assert_eq!(item.status, to);
            let since = if from == to { 1_000 } else { 1_005 };
            assert_eq!(item.status_ms, since, "{from:?} to {to:?}");
            let done = (to == Done).then_some(ItemDone {
                by: DoneBy::Agent,
                before: from,
            });
            assert_eq!(item.done, done);
            if to == Done {
                for next in OPEN {
                    let refusal = rig.refused(|rig| rig.update(id, status(next)));
                    assert_eq!(refusal, TrackerRefusal::ItemDone(id));
                }
            }
        }
    }
}

#[test]
fn done_and_reopened() {
    for before in OPEN {
        for by in [DoneBy::Agent, DoneBy::User] {
            let mut rig = Rig::new();
            let open = rig.add("One", before);
            rig.now += 1;
            let done = match by {
                DoneBy::Agent => rig.update(open.id, status(Done)),
                DoneBy::User => rig.finish(open.id),
            }
            .unwrap();
            assert_eq!(done.done, Some(ItemDone { by, before }));
            assert_eq!((done.status, done.status_ms), (Done, 1_001));
            // The user's press says nothing of what the agent last knew.
            let checked = if by == DoneBy::Agent { 1_001 } else { 1_000 };
            assert_eq!(done.checked_ms, checked);

            rig.now += 1;
            let revision = rig.tracker.revision();
            assert_eq!(rig.finish(open.id), Ok(done.clone()));
            assert_eq!(rig.update(open.id, status(Done)), Ok(done.clone()));
            assert_eq!(rig.tracker.revision(), revision);

            let again = rig.reopen(open.id).unwrap();
            let expected = TrackerItem {
                status: before,
                status_ms: 1_002,
                written_ms: done.written_ms + 1,
                postponed_until_ms: None,
                done: None,
                ..done
            };
            assert_eq!(again, expected);
            assert_eq!(rig.reopen(open.id), Ok(expected));
            assert_eq!(rig.tracker.revision(), revision + 1);
        }
    }

    let mut rig = Rig::new();
    let done = rig.add("One", Todo).id;
    rig.finish(done).unwrap();
    for _ in 0..OPEN_ITEMS_SPACE_MAX {
        rig.add("More", Todo);
    }
    let refusal = rig.refused(|rig| rig.reopen(done));
    assert_eq!(refusal, TrackerRefusal::SpaceFull);
    let refusal = rig.refused(|rig| rig.finish(7));
    assert_eq!(refusal, TrackerRefusal::UnknownItem(7));
    let refusal = rig.refused(|rig| rig.reopen(7));
    assert_eq!(refusal, TrackerRefusal::UnknownItem(7));
}

#[test]
fn an_item_is_removed() {
    let mut rig = Rig::new();
    let kept = rig.add("Kept", Todo);
    let gone = rig.add("Gone", Todo);
    assert_eq!(rig.remove(gone.id), Ok(gone.clone()));
    assert_eq!(rig.tracker.items(), std::slice::from_ref(&kept));
    assert_eq!(rig.tracker.revision(), 3);
    rig.finish(kept.id).unwrap();
    let other = rig.add_in("/q", None, fields("Theirs", Todo)).unwrap().id;
    for (id, refusal) in [
        (kept.id, TrackerRefusal::ItemDone(kept.id)),
        (gone.id, TrackerRefusal::UnknownItem(gone.id)),
        (other, TrackerRefusal::UnknownItem(other)),
    ] {
        assert_eq!(rig.refused(|rig| rig.remove(id)), refusal);
    }
}

#[test]
fn the_limits_hold() {
    let mut rig = Rig::new();
    let in_first = rig.add("One", Todo).id;
    for _ in 1..OPEN_ITEMS_SPACE_MAX {
        rig.add("More", Todo);
    }
    let full = |rig: &mut Rig, space: &str| {
        let space = space.to_owned();
        rig.refused(move |rig| rig.add_in(&space, None, fields("Too many", Todo)))
    };
    let refusal = full(&mut rig, "/p");
    assert_eq!(refusal, TrackerRefusal::SpaceFull);
    assert_eq!(
        refusal.to_string(),
        "This space already has 50 open items; finish or remove some first"
    );
    assert!(rig.update(in_first, fields("Changed", Blocked)).is_ok());
    for at in OPEN_ITEMS_SPACE_MAX..OPEN_ITEMS_HOST_MAX {
        let name = format!("/{}", at / OPEN_ITEMS_SPACE_MAX);
        rig.add_in(&name, None, fields("More", Todo)).unwrap();
    }
    assert_eq!(full(&mut rig, "/new"), TrackerRefusal::HostFull);
    // One done makes room for one.
    rig.finish(in_first).unwrap();
    rig.add("In its place", Todo);
    assert_eq!(
        rig.refused(|rig| rig.reopen(in_first)),
        TrackerRefusal::SpaceFull
    );

    let long = |bytes: usize| ItemFields {
        detail: Some(Some("\\".repeat(2_000))),
        links: Some(vec![
            url(&format!("https://e.com/{}", "a".repeat(bytes)));
            5
        ]),
        ..fields("Long", Todo)
    };
    let mut rig = Rig::new();
    let done = rig.add_in("/done", None, long(2_000)).unwrap().id;
    rig.finish(done).unwrap();
    let mut open = Vec::new();
    // Done items make way first, then the text is refused.
    let refusal = loop {
        let name = format!("/{}", open.len() / OPEN_ITEMS_SPACE_MAX);
        let before = rig.tracker.items().to_vec();
        match rig.add_in(&name, None, long(2_000)) {
            Ok(item) => open.push((name, item)),
            Err(refusal) => {
                assert_eq!(rig.tracker.items(), before);
                break refusal;
            }
        }
    };
    assert_eq!(refusal, TrackerRefusal::TooLarge);
    assert!(open.len() < OPEN_ITEMS_HOST_MAX);
    assert_eq!(rig.tracker.items().len(), open.len());
    let size = encode_items(rig.tracker.items()).len();
    assert!((TRACKER_MAX_BYTES - 15_000..=TRACKER_MAX_BYTES).contains(&size));
    let update = |rig: &mut Rig, given: ItemFields| {
        let (name, item) = &open[0];
        rig.call(&space(name), None, true, |tracker, call, _| {
            tracker.update(call, item.id, given)
        })
    };
    // Fill what is left to the last byte, so that any growth is too much.
    let mut left = TRACKER_MAX_BYTES - size;
    let mut filler = 0;
    while left > 0 {
        let name = format!("/fill-{filler}");
        let one = rig.add_in(&name, None, fields("x", Todo));
        let Ok(one) = one else { break };
        filler += 1;
        let now = encode_items(rig.tracker.items()).len();
        left = TRACKER_MAX_BYTES - now;
        let grow = left.min(1_900);
        rig.call(&space(&name), None, true, |tracker, call, _| {
            let given = ItemFields {
                detail: Some(Some("x".repeat(grow.saturating_sub(12)))),
                ..ItemFields::default()
            };
            tracker.update(call, one.id, given)
        })
        .unwrap();
        left = TRACKER_MAX_BYTES - encode_items(rig.tracker.items()).len();
    }
    let grown = ItemFields {
        title: Some("L".repeat(200)),
        ..ItemFields::default()
    };
    let refusal = rig.refused(|rig| update(rig, grown));
    assert_eq!(refusal, TrackerRefusal::TooLarge);
    let same = fields("Gone", WaitingOnOperator);
    assert_eq!(update(&mut rig, same).unwrap().title, "Gone");
    assert_eq!(update(&mut rig, status(Done)).unwrap().status, Done);
}

#[test]
fn done_items_are_dropped() {
    let mut rig = Rig::new();
    let mut ids = Vec::new();
    for _ in 0..=DONE_ITEMS_MAX {
        rig.now += 1;
        let id = rig.add("One", Todo).id;
        rig.finish(id).unwrap();
        ids.push(id);
    }
    let kept: Vec<u64> = rig.tracker.items().iter().map(|item| item.id).collect();
    assert_eq!(kept, ids[1..]);
    // The one finished longest ago goes, not the one added first.
    rig.now += 1;
    rig.reopen(ids[1]).unwrap();
    rig.now += 1;
    rig.finish(ids[1]).unwrap();
    let last = rig.add("Last", Todo).id;
    rig.update(last, status(Done)).unwrap();
    assert!(rig.item(ids[1]).is_some() && rig.item(ids[2]).is_none());

    let mut rig = Rig::new();
    let old = rig.add("Old", Todo).id;
    let open = rig.add("Open", Todo).id;
    rig.finish(old).unwrap();
    let file = rig.tracker.items().to_vec();
    let at = |age: u64| Tracker::new(file.clone(), 1_000 + age);
    assert_eq!(at(DONE_ITEM_MAX_AGE_MS - 1).items().len(), 2);
    let loaded = at(DONE_ITEM_MAX_AGE_MS);
    assert_eq!((loaded.items().len(), loaded.revision()), (1, 1));
    assert_eq!(Tracker::new(Vec::new(), 0).revision(), 0);
    // A clock set back drops nothing.
    assert_eq!(Tracker::new(file.clone(), 0).items().len(), 2);

    rig.now += DONE_ITEM_MAX_AGE_MS;
    let revision = rig.tracker.revision();
    assert_eq!(rig.reopen(old), Err(TrackerRefusal::UnknownItem(old)));
    assert!(rig.tracker.revision() > revision);
    assert!(rig.item(open).is_some() && rig.item(old).is_none());
}

/// An item is measured before it has its number, which must not take it past the limit.
#[test]
fn a_new_number_is_measured() {
    let mut rig = Rig::new();
    rig.ids = Ids(u64::MAX - 1_000);
    let sized = |bytes: usize| ItemFields {
        detail: Some(Some("x".repeat(bytes))),
        links: Some(Vec::new()),
        ..fields("x", Todo)
    };
    let size = |rig: &Rig| encode_items(rig.tracker.items()).len();
    let wide = ItemFields {
        links: Some(vec![
            url(&format!("https://e.com/{}", "a".repeat(2_000)));
            5
        ]),
        ..sized(1_900)
    };
    let mut added = 0;
    let mut add = |rig: &mut Rig, fields: ItemFields| {
        added += 1;
        rig.add_in(&format!("/{:03}", added), None, fields)
    };
    while TRACKER_MAX_BYTES - size(&rig) > 14_000 {
        add(&mut rig, wide.clone()).unwrap();
    }
    let before = size(&rig);
    add(&mut rig, sized(1)).unwrap();
    let rest = size(&rig) - before - 1;
    while TRACKER_MAX_BYTES - size(&rig) > 1_900 {
        add(&mut rig, sized(500)).unwrap();
    }
    // One that fits with a short number only, then one that fits.
    let left = TRACKER_MAX_BYTES - size(&rig) - rest;
    let refusal = add(&mut rig, sized(left + 1)).unwrap_err();
    assert_eq!(refusal, TrackerRefusal::TooLarge);
    add(&mut rig, sized(left)).unwrap();
    assert_eq!(size(&rig), TRACKER_MAX_BYTES);
}

/// The clock may have been set back since the others were finished.
#[test]
fn the_item_being_finished_stays() {
    for by in [DoneBy::Agent, DoneBy::User] {
        let mut rig = Rig::new();
        rig.now = 1_000_000;
        let last = rig.add("Last", Todo).id;
        for _ in 0..DONE_ITEMS_MAX {
            let id = rig.add("One", Todo).id;
            rig.finish(id).unwrap();
        }
        rig.now = 1;
        match by {
            DoneBy::Agent => rig.update(last, status(Done)),
            DoneBy::User => rig.finish(last),
        }
        .unwrap();
        assert!(rig.item(last).is_some());
        assert_eq!(rig.tracker.items().len(), DONE_ITEMS_MAX);
    }
}

#[test]
fn done_items_make_way_by_age() {
    let long = |status| ItemFields {
        detail: Some(Some("x".repeat(2_000))),
        links: Some(vec![
            url(&format!("https://e.com/{}", "a".repeat(2_000)));
            5
        ]),
        ..fields("Long", status)
    };
    let mut rig = Rig::new();
    let done: Vec<u64> = (0..3)
        .map(|_| rig.add_in("/done", None, long(Todo)).unwrap().id)
        .collect();
    // Finished in another order than added.
    for at in [1, 2, 0] {
        rig.now += 1;
        rig.finish(done[at]).unwrap();
    }
    let mut gone = Vec::new();
    let mut added = 0;
    while gone.len() < 3 {
        let name = format!("/{}", added / OPEN_ITEMS_SPACE_MAX);
        rig.add_in(&name, None, long(Todo)).unwrap();
        added += 1;
        for id in &done {
            if rig.item(*id).is_none() && !gone.contains(id) {
                gone.push(*id);
            }
        }
    }
    assert_eq!(gone, [done[1], done[2], done[0]]);

    // Finished with more text than there is room for, an item doesn't make way for itself.
    let mut rig = Rig::new();
    let small = rig.add("Small", Todo).id;
    let mut added = 0;
    let mut fill = |rig: &mut Rig| {
        added += 1;
        rig.add_in(&format!("/{}", added / 40), None, long(Todo))
    };
    while fill(&mut rig).is_ok() {}
    let longer = ItemFields {
        detail: Some(Some("\\".repeat(2_000))),
        ..long(Done)
    };
    let refusal = rig.refused(|rig| rig.update(small, longer));
    assert_eq!(refusal, TrackerRefusal::TooLarge);
}

#[test]
fn the_owner_passes_on_when_gone() {
    let (first, second) = (agent("t1"), agent("t2"));
    let mut rig = Rig::new();
    let place = space("/p");
    let id = rig
        .call(&place, Some(&first), true, |tracker, call, ids| {
            tracker.add(call, ids, Some("k".to_owned()), fields("One", Todo))
        })
        .unwrap()
        .id;
    let mut owner_after = |caller: Option<&ThreadAgent>, here: bool, by_key: bool| {
        rig.call(&place, caller, here, |tracker, call, ids| {
            if by_key {
                tracker.add(call, ids, Some("k".to_owned()), fields("One", Todo))
            } else {
                tracker.update(call, id, ItemFields::default())
            }
        })
        .unwrap()
        .owner
    };
    assert_eq!(owner_after(Some(&second), true, false), Some(first.clone()));
    assert_eq!(owner_after(Some(&second), true, true), Some(first.clone()));
    assert_eq!(owner_after(None, false, false), Some(first.clone()));
    assert_eq!(
        owner_after(Some(&second), false, false),
        Some(second.clone())
    );
    assert_eq!(owner_after(Some(&first), false, true), Some(first));

    // One that no proven agent added goes to the first that updates it.
    let id = rig.add("Nobody's", Todo).id;
    let item = rig
        .call(&place, Some(&second), true, |tracker, call, _| {
            tracker.update(call, id, ItemFields::default())
        })
        .unwrap();
    assert_eq!(item.owner, Some(second));
}

#[test]
fn the_file_reads_back() {
    let mut rig = Rig::new();
    let owner = agent("t1");
    let full = ItemFields {
        detail: Some(Some("Why".to_owned())),
        links: Some(vec![url("https://e.com/1")]),
        ..fields("One", Todo)
    };
    rig.call(&space("/p"), Some(&owner), true, |tracker, call, ids| {
        tracker.add(call, ids, Some("k".to_owned()), full)
    })
    .unwrap();
    rig.add("Two", Blocked);
    let done = rig.add("Three", InProgress).id;
    rig.finish(done).unwrap();
    let bytes = encode_items(rig.tracker.items());
    assert_eq!(decode_items(&bytes).unwrap(), rig.tracker.items());

    let text = String::from_utf8(bytes).unwrap();
    for (from, to) in [
        ("\"version\":1", "\"version\":2"),
        (
            "\"done\":{\"by\":\"user\",\"before\":\"in_progress\"}",
            "\"x\":1",
        ),
        ("\"before\":\"in_progress\"", "\"before\":\"done\""),
        ("\"title\":\"One\"", "\"title\":1"),
    ] {
        assert!(text.contains(from), "{from}");
        let why = decode_items(text.replace(from, to).as_bytes()).unwrap_err();
        assert!(!why.contains("One"), "{why}");
    }
}

#[test]
fn links_lead_to_panels_and_markdown_files_of_the_space() {
    let mut rig = Rig::new();
    let mut linked = |link: ItemLink| {
        let given = ItemFields {
            links: Some(vec![url("https://e.com"), link]),
            ..fields("t", Todo)
        };
        rig.add_in("/p", None, given)
            .map(|item| item.links[1].clone())
    };
    let panel = |id: &str, title: Option<&str>| ItemLink::Panel {
        id: id.to_owned(),
        title: title.map(str::to_owned),
    };
    let file = |path: &str| ItemLink::File(path.to_owned());

    // The title is the panel's, whatever came with the link.
    let ItemLink::Panel { id, title } = linked(panel("plan", Some("Mine"))).unwrap() else {
        panic!("not a panel");
    };
    let title = title.unwrap();
    assert_eq!((id.as_str(), title.len()), ("plan", 200));
    assert!(title.starts_with("The plan xxx") && title.ends_with('…'));
    for untitled in ["bare", "blank"] {
        assert_eq!(
            linked(panel(untitled, Some("Mine"))),
            Ok(panel(untitled, None))
        );
    }
    for (id, why) in [
        ("soon", PanelApiError::SpaceLoading),
        ("other", PanelApiError::UnknownPanel { id: "other".into() }),
    ] {
        assert_eq!(linked(panel(id, None)), Err(TrackerRefusal::Panel(why)));
    }

    for path in ["docs/plan.md", "./docs/plan.md", "/p/docs/plan.md"] {
        assert_eq!(linked(file(path)), Ok(file("docs/plan.md")));
    }
    let markdown_only =
        "link 2: only .md and .markdown files can be linked; name another file in the detail";
    let outside = "link 2: the path leads outside the project";
    for (path, why) in [
        ("src/main.rs", markdown_only),
        ("/p/Makefile", markdown_only),
        ("../plan.md", outside),
        ("/q/plan.md", outside),
        ("/plan.md", outside),
        (".git/plan.md", "link 2: the path leads into .git"),
        ("", "link 2: the path isn't valid: it is empty"),
    ] {
        assert_eq!(
            linked(file(path)),
            Err(TrackerRefusal::Invalid(why.to_owned())),
            "{path}"
        );
    }

    // What can't be an ID is refused before it is looked up, and isn't repeated.
    for (id, why) in [
        (
            "x".repeat(256),
            "link 2: a panel ID can be at most 255 bytes",
        ),
        (String::new(), "link 2: an ID can't be empty"),
        (
            "a/b".to_owned(),
            "link 2: it can't contain / or start with .",
        ),
        (
            "a\nb".to_owned(),
            "link 2: an ID can't contain control characters",
        ),
    ] {
        assert_eq!(
            linked(panel(&id, None)),
            Err(TrackerRefusal::Invalid(why.to_owned()))
        );
    }

    // They are kept as they are, and a change that names no links leaves them.
    linked(panel("plan", None)).unwrap();
    linked(file("a.md")).unwrap();
    let kept = decode_items(&encode_items(rig.tracker.items())).unwrap();
    assert_eq!(kept, rig.tracker.items());
}

/// An agent that repeats its calls gets the finished item, also once a panel it linked to is gone.
#[test]
fn a_finished_item_is_answered_without_a_look_at_its_panels() {
    let mut rig = Rig::new();
    let linking = |id: &str, status| ItemFields {
        links: Some(vec![ItemLink::Panel {
            id: id.to_owned(),
            title: None,
        }]),
        ..fields("t", status)
    };
    let id = rig
        .add_in("/p", Some("k"), linking("plan", Todo))
        .unwrap()
        .id;
    let gone = PanelApiError::UnknownPanel { id: "gone".into() };
    let refused = Err(TrackerRefusal::Panel(gone));
    assert_eq!(
        rig.add_in("/p", Some("k"), linking("gone", Todo)),
        refused.clone()
    );
    assert_eq!(rig.update(id, linking("gone", Done)), refused);

    let done = rig.finish(id).unwrap();
    assert_eq!(
        rig.add_in("/p", Some("k"), linking("gone", Todo)),
        Ok(done.clone())
    );
    assert_eq!(rig.update(id, linking("gone", Done)), Ok(done));
    // One with a fault of its own is still refused.
    let broken = rig.add_in("/p", Some("k"), linking("a/b", Todo));
    assert!(matches!(broken, Err(TrackerRefusal::Invalid(_))));
}

#[test]
fn an_answered_item_is_in_progress_unless_it_waits_anew() {
    for from in OPEN {
        let mut rig = Rig::new();
        let id = rig.add("One", from).id;
        let wait = rig.wait(id);
        assert_eq!(wait, (from == WaitingOnOperator).then_some(42));
        rig.now += 5;
        let revision = rig.tracker.revision();
        rig.tracker.answered(id, 41, rig.now);
        assert_eq!(rig.tracker.revision(), revision, "of an earlier wait");
        rig.tracker.answered(id, 42, rig.now);
        let item = rig.item(id).unwrap();
        assert_eq!(item.wait, wait);
        if from == WaitingOnOperator {
            assert_eq!((item.status, item.status_ms), (InProgress, 1_005));
            assert_eq!((item.written_ms, item.done), (1_001, None));
        } else {
            assert_eq!((item.status, item.status_ms), (from, 1_000));
        }
    }
}

/// What the user answers has a number that is never used again. All in one millisecond.
#[test]
fn each_time_an_item_waits_has_its_own_number() {
    let mut rig = Rig::new();
    let id = rig.add("One", WaitingOnOperator).id;
    let first = rig.wait(id);
    assert_eq!(first, Some(42));

    // Said again before the answer was handed over, it asks what it asked.
    let mut worded = fields("Two", WaitingOnOperator);
    worded.detail = Some(Some("More".to_owned()));
    for same in [status(WaitingOnOperator), worded, ItemFields::default()] {
        rig.update(id, same).unwrap();
        assert_eq!(rig.wait(id), first);
    }
    rig.tracker.postpone(id, 9, rig.now).unwrap();
    rig.tracker.bring_back(id, rig.now).unwrap();
    assert_eq!(rig.wait(id), first);
    // It stays the last one while the item doesn't wait.
    rig.update(id, status(InProgress)).unwrap();
    assert_eq!(rig.wait(id), first);

    let (one, two) = (agent("a"), agent("b"));
    let by = |rig: &mut Rig, who: &ThreadAgent, here| {
        rig.call(&space("/p"), Some(who), here, |tracker, call, _| {
            tracker.update(call, id, ItemFields::default()).unwrap()
        });
    };
    let mut last = first;
    let mut is_new = |rig: &mut Rig, what: &str| {
        let wait = rig.wait(id);
        assert!(wait > last, "{what}: {wait:?} after {last:?}");
        last = wait;
    };
    rig.update(id, status(WaitingOnOperator)).unwrap();
    is_new(&mut rig, "it waits again");
    rig.finish(id).unwrap();
    rig.reopen(id).unwrap();
    is_new(&mut rig, "reopened");
    rig.heard = true;
    rig.update(id, status(WaitingOnOperator)).unwrap();
    is_new(&mut rig, "said again after the answer");
    rig.heard = false;
    by(&mut rig, &one, false);
    is_new(&mut rig, "its first owner");
    by(&mut rig, &two, false);
    is_new(&mut rig, "another owner");
    let kept = rig.wait(id);
    by(&mut rig, &one, true);
    by(&mut rig, &two, false);
    assert_eq!(rig.wait(id), kept, "the owner it has");

    let stored = decode_items(&encode_items(rig.tracker.items())).unwrap();
    assert_eq!(stored, rig.tracker.items());
}

/// As the daemon of protocol 28 wrote it.
#[test]
fn an_older_start_is_still_a_start() {
    let stored = r#"{"version":1,"space":"/p","panel":".item/41","agent":{"instance":"core-a","terminal":"hc:t8","app":"codex"},"requests":[{"id":42,"origin":"user","reached":false,"phase":"open","progress":null,"messages":[{"from":"user","text":"start item 41","at_ms":1,"queued_ms":1,"delivery":"queued"}],"created_ms":1,"updated_ms":1}]}"#;
    let thread = decode_thread(stored.as_bytes()).unwrap();
    assert_eq!(thread.wait, None);
    assert_eq!(ItemThread::of(&thread.panel), Some(ItemThread::Start(41)));
    for what in [ItemThread::Start(41), ItemThread::Answer(41)] {
        assert_eq!(ItemThread::of(&what.panel_id()), Some(what));
    }
    assert_eq!(ItemThread::of("41"), None);
}

/// The clock stands still, or has gone back.
#[test]
fn no_change_gives_an_item_back_as_it_was_seen() {
    for now in [1_000, 7] {
        let mut rig = Rig::new();
        let (one, two) = (agent("t1"), agent("t2"));
        let taken = |rig: &mut Rig, id: u64, by: &ThreadAgent| {
            rig.call(&space("/p"), Some(by), false, |tracker, call, _| {
                tracker.update(call, id, ItemFields::default())
            })
        };
        let id = rig.add("It", Todo).id;
        rig.now = now;
        let mut before = rig.item(id).unwrap().written_ms;
        let mut later = |rig: &Rig, what: &str| {
            let written = rig.item(id).unwrap().written_ms;
            assert!(written > before, "{what}: {written} after {before}");
            before = written;
        };
        rig.finish(id).unwrap();
        later(&rig, "done");
        rig.reopen(id).unwrap();
        later(&rig, "reopened");
        rig.tracker.postpone(id, 9, rig.now).unwrap();
        later(&rig, "postponed");
        rig.tracker.bring_back(id, rig.now).unwrap();
        later(&rig, "back");
        taken(&mut rig, id, &one).unwrap();
        later(&rig, "taken over");
        taken(&mut rig, id, &two).unwrap();
        later(&rig, "taken over again");
        rig.update(id, status(WaitingOnOperator)).unwrap();
        later(&rig, "asks");
        let wait = rig.wait(id).unwrap();
        rig.tracker.answered(id, wait, rig.now);
        later(&rig, "answered");

        // What changes nothing keeps it.
        let seen = rig.item(id).unwrap().written_ms;
        taken(&mut rig, id, &two).unwrap();
        rig.reopen(id).unwrap();
        rig.tracker.bring_back(id, rig.now).unwrap();
        assert_eq!(rig.item(id).unwrap().written_ms, seen);
    }
}
