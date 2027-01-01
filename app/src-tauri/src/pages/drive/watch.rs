//! What the user can see of the agents' test copies: which there are, what is done in them, and a
//! picture while somebody looks. A picture is taken only when one is asked for, so nothing is taken,
//! and nothing kept, while nobody watches.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use combine_protocol::{HostId, PageAt, PageStep, TermId};
use serde::Serialize;

use super::super::console::cut;
use super::super::engine::{Picture, PictureTaken};
use super::super::steps::Sign;

/// The most bytes of a step's text, and of the name of what it is done to.
const WORDS_MAX: usize = 80;
/// The least time between two pictures of a copy that an agent uses, and of one that waits for it.
const BETWEEN: Duration = Duration::from_millis(500);
const BETWEEN_IDLE: Duration = Duration::from_secs(2);
/// How long after the last step a copy counts as waiting.
const IDLE_AFTER: Duration = Duration::from_secs(10);
/// How many times as long as a picture took nothing is taken: watching costs a tenth of that time.
const REST: u32 = 9;
/// The longest that is, and the longest somebody waits for a picture.
const REST_MAX: Duration = Duration::from_secs(8);
const WAITS: Duration = Duration::from_secs(10);

/// The agents' test copies in this app, when one changes. Of two lists the one with the higher
/// number is newer.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tests {
    pub number: u32,
    pub tests: Vec<Test>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Test {
    /// The copy's, which no other copy has.
    pub id: u32,
    pub host_id: HostId,
    pub space: String,
    /// The agent's connection to its host. A further check of it is another test of the same agent.
    pub agent: String,
    /// The agent's terminal, where the host knows it.
    pub terminal: Option<TermId>,
    pub agent_name: String,
    pub page: TestPage,
    /// What the page calls itself.
    pub title: Option<String>,
    /// The size of the page, in its own points.
    pub width: u32,
    pub height: u32,
    #[serde(flatten)]
    pub doing: Doing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TestPage {
    Panel { panel: String },
    App { url: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestState {
    /// It is opened and checked.
    #[default]
    Loading,
    /// The agent reads what is in it.
    Reading,
    /// The agent does steps in it.
    Working,
    /// It waits for what the agent asks next.
    Waiting,
}

/// What is done in a copy.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Doing {
    pub state: TestState,
    /// The newest step. It stays until the next one, also when the steps are over.
    pub step: Option<TestStep>,
    /// Where that clicked, in the page's points.
    pub clicked: Option<Point>,
    /// When the last of this began, in milliseconds since 1970.
    pub since: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Click,
    Type,
    Key,
    Scroll,
    Go,
    Choose,
    Wait,
}

/// A step, in what may be shown of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestStep {
    /// From 1.
    pub number: u32,
    pub of: u32,
    pub kind: StepKind,
    /// What it is done to, as the agent or the page calls it.
    pub on: Option<String>,
    /// What is typed, chosen, pressed or waited for, or where it goes. None for what may be a secret:
    /// a text or a value until the page has said that its field isn't for one, and a key that writes.
    pub text: Option<String>,
    /// How many characters are typed.
    pub characters: Option<u32>,
}

fn short(text: &str) -> String {
    cut(text.to_owned(), WORDS_MAX)
}

/// Whether a key writes a character, which may be one of a secret.
fn writes(key: &str) -> bool {
    key.strip_prefix("Shift+").unwrap_or(key).chars().count() == 1
}

impl TestStep {
    fn of(step: &PageStep, number: u32, of: u32) -> TestStep {
        let named = |at: &PageAt| match at {
            PageAt::Text { text } => Some(short(text)),
            PageAt::Control { .. } | PageAt::Point { .. } => None,
        };
        let (kind, on, text) = match step {
            PageStep::Click { at } => (StepKind::Click, named(at), None),
            PageStep::Type { at, .. } => (StepKind::Type, at.as_ref().and_then(named), None),
            PageStep::Key { key } => {
                let key = (!writes(key)).then(|| short(key));
                (StepKind::Key, None, key)
            }
            PageStep::Scroll { at, .. } => (StepKind::Scroll, at.as_ref().and_then(named), None),
            PageStep::Go { path } => (StepKind::Go, None, Some(short(path))),
            PageStep::Choose { at, .. } => (StepKind::Choose, named(at), None),
            PageStep::Wait { text, .. } => (StepKind::Wait, None, text.as_deref().map(short)),
        };
        let characters = match step {
            PageStep::Type { text, .. } => u32::try_from(text.chars().count()).ok(),
            _ => None,
        };
        TestStep {
            number,
            of,
            kind,
            on,
            text,
            characters,
        }
    }
}

/// Nothing is watched any more: the copy is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Over;

/// A picture of a copy, by a number that only a picture that looks the same has too.
pub type Seen = (u32, Arc<Vec<u8>>);

#[derive(Default)]
struct Glanced {
    doing: Doing,
    /// When `doing` last changed.
    changed: Option<Instant>,
    /// Since when a picture is under way. It may never come: no other is taken then.
    taking: Option<Instant>,
    /// How many tries are over, and when the last was and how long it took.
    tries: u64,
    last: Option<(Instant, Duration)>,
    /// The newest picture's number and what tells it from another. The picture itself is here only
    /// until those who wait have it.
    number: u32,
    print: Option<u64>,
    newest: Option<Arc<Vec<u8>>>,
    waiting: u32,
    over: bool,
}

impl Glanced {
    /// From when on the next picture may be taken.
    fn due(&self, now: Instant) -> Instant {
        let Some((at, took)) = self.last else {
            return now;
        };
        let idle = self.doing.state == TestState::Waiting
            && self
                .changed
                .is_none_or(|changed| now.saturating_duration_since(changed) >= IDLE_AFTER);
        let least = if idle { BETWEEN_IDLE } else { BETWEEN };
        at + (took * REST).clamp(least, REST_MAX)
    }
}

/// What is known of one copy for those who watch it.
#[derive(Default)]
pub(super) struct Glance {
    now: Mutex<Glanced>,
    news: Condvar,
}

/// A try at a picture, which is over when this goes, whether or not there came one.
struct Try(Arc<Glance>, Option<Picture>);

impl Drop for Try {
    fn drop(&mut self) {
        self.0.came(self.1.take());
    }
}

impl Glance {
    pub fn new() -> Arc<Glance> {
        let glance = Glance::default();
        glance.changes(|_| {});
        Arc::new(glance)
    }

    fn now(&self) -> MutexGuard<'_, Glanced> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn doing(&self) -> Doing {
        self.now().doing.clone()
    }

    fn changes(&self, change: impl FnOnce(&mut Doing)) {
        let mut now = self.now();
        change(&mut now.doing);
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        now.doing.since = since.map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
        now.changed = Some(Instant::now());
        // The next picture may be due sooner now.
        self.news.notify_all();
    }

    /// The agent begins to read the page, or to do steps in it.
    pub fn goes_on(&self, state: TestState) {
        self.changes(|doing| doing.state = state);
    }

    /// The agent has its answer.
    pub fn waits(&self) {
        self.changes(|doing| doing.state = TestState::Waiting);
    }

    pub fn begins(&self, step: &PageStep, number: u32, of: u32) {
        self.changes(|doing| {
            // A text goes where the click before it led, and nothing moves while it waits.
            if !matches!(step, PageStep::Wait { .. } | PageStep::Type { .. }) {
                doing.clicked = None;
            }
            doing.step = Some(TestStep::of(step, number, of));
        });
    }

    /// What is heard of a step while it is done.
    pub fn hears(&self, sign: Sign<'_>) {
        self.changes(|doing| {
            let Some(step) = &mut doing.step else { return };
            match sign {
                Sign::Clicks { x, y, name } => {
                    doing.clicked = Some(Point { x, y });
                    if step.on.is_none() {
                        step.on = name.filter(|name| !name.is_empty()).map(short);
                    }
                }
                Sign::NoSecret(text) => step.text = Some(short(text)),
            }
        });
    }

    /// The copy is gone.
    pub fn ends(&self) {
        let mut now = self.now();
        now.over = true;
        now.newest = None;
        self.news.notify_all();
    }

    fn came(&self, picture: Option<Picture>) {
        let mut now = self.now();
        let at = Instant::now();
        let began = now.taking.take().unwrap_or(at);
        now.last = Some((at, at.saturating_duration_since(began)));
        now.tries += 1;
        if let Some(Picture { jpeg, .. }) = picture.filter(|_| !now.over) {
            let mut hasher = DefaultHasher::new();
            hasher.write(&jpeg);
            let print = Some(hasher.finish());
            if now.print != print {
                now.print = print;
                now.number = now.number.wrapping_add(1);
            }
            now.newest = (now.waiting > 0).then(|| Arc::new(jpeg));
        }
        self.news.notify_all();
    }

    /// Waits for a picture that is taken from now on, by `take`. None when there came none, or one
    /// that looks as the picture numbered `seen` does.
    pub fn picture(
        self: &Arc<Self>,
        seen: u32,
        take: impl FnOnce(PictureTaken),
    ) -> Result<Option<Seen>, Over> {
        let until = Instant::now() + WAITS;
        let mut take = Some(take);
        let mut now = self.now();
        let before = now.tries;
        now.waiting += 1;
        let came = loop {
            if now.over {
                break Err(Over);
            }
            if now.tries > before {
                break Ok(());
            }
            let at = Instant::now();
            if at >= until {
                break Ok(());
            }
            let due = now.due(at);
            let mut wake = until;
            if now.taking.is_none() {
                if at >= due {
                    // Taken once: what another took meanwhile is as new.
                    if let Some(take) = take.take() {
                        now.taking = Some(at);
                        drop(now);
                        let mut waits = Try(Arc::clone(self), None);
                        take(Box::new(move |picture| {
                            waits.1 = picture;
                            drop(waits);
                        }));
                        now = self.now();
                        continue;
                    }
                } else {
                    wake = wake.min(due);
                }
            }
            let left = wake.saturating_duration_since(at);
            let waited = self.news.wait_timeout(now, left);
            now = waited.unwrap_or_else(PoisonError::into_inner).0;
        };
        now.waiting -= 1;
        let newest = now
            .newest
            .clone()
            .filter(|_| now.number != seen && now.tries > before);
        let number = now.number;
        if now.waiting == 0 {
            now.newest = None;
        }
        came.map(|()| newest.map(|jpeg| (number, jpeg)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    fn picture(text: &str) -> Option<Picture> {
        Some(Picture {
            width: 4,
            height: 3,
            jpeg: text.as_bytes().to_vec(),
        })
    }

    fn step(json: &str) -> TestStep {
        TestStep::of(&serde_json::from_str(json).unwrap(), 1, 2)
    }

    #[test]
    fn a_picture_is_numbered_by_what_it_shows_and_kept_by_nobody() {
        let glance = Glance::new();
        let first = glance.picture(0, |taken| taken(picture("a"))).unwrap();
        assert_eq!(
            first.map(|(number, jpeg)| (number, jpeg.to_vec())),
            Some((1, b"a".to_vec()))
        );
        assert!(glance.now().newest.is_none());
        // The same again is nothing new to who has it, and is to who hasn't.
        assert!(glance
            .picture(1, |taken| taken(picture("a")))
            .unwrap()
            .is_none());
        assert_eq!(
            glance
                .picture(0, |taken| taken(picture("a")))
                .unwrap()
                .unwrap()
                .0,
            1
        );
        assert_eq!(
            glance
                .picture(1, |taken| taken(picture("b")))
                .unwrap()
                .unwrap()
                .0,
            2
        );
        // One that couldn't be taken, or whose taker went without a word.
        assert!(glance.picture(2, |taken| taken(None)).unwrap().is_none());
        assert!(glance.picture(2, drop).unwrap().is_none());
        glance.ends();
        assert_eq!(
            glance
                .picture(0, |_| panic!("nothing is taken"))
                .unwrap_err(),
            Over
        );
    }

    #[test]
    fn pictures_keep_their_distance_by_what_they_cost() {
        let now = Instant::now();
        let after = |took: u64, state, changed: Duration| {
            let glanced = Glanced {
                doing: Doing {
                    state,
                    ..Doing::default()
                },
                changed: now.checked_sub(changed),
                last: Some((now, Duration::from_millis(took))),
                ..Glanced::default()
            };
            (glanced.due(now) - now).as_millis()
        };
        let (busy, idle) = (TestState::Working, TestState::Waiting);
        let long = Duration::from_secs(30);
        assert_eq!(after(5, busy, long), 500);
        assert_eq!(after(100, busy, long), 900);
        assert_eq!(after(5_000, busy, long), 8_000);
        assert_eq!(after(5, idle, Duration::from_secs(1)), 500);
        assert_eq!(after(5, idle, long), 2_000);
    }

    #[test]
    fn two_who_watch_share_one_picture_and_one_that_never_comes_is_the_last() {
        let glance = Glance::new();
        let (tell, taken) = mpsc::channel();
        let watch = |glance: &Arc<Glance>| {
            let (glance, tell) = (Arc::clone(glance), tell.clone());
            thread::spawn(move || glance.picture(0, move |taken| drop(tell.send(taken))))
        };
        let (one, other) = (watch(&glance), watch(&glance));
        let taken_once: PictureTaken = taken.recv_timeout(WAITS).unwrap();
        while glance.now().waiting < 2 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(taken.recv_timeout(Duration::from_millis(50)).is_err());
        taken_once(picture("a"));
        assert_eq!(one.join().unwrap().unwrap().unwrap().0, 1);
        assert_eq!(other.join().unwrap().unwrap().unwrap().0, 1);

        let waits = watch(&glance);
        let never = taken.recv_timeout(WAITS).unwrap();
        let another = watch(&glance);
        while glance.now().waiting < 2 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(taken.recv_timeout(Duration::from_millis(700)).is_err());
        glance.ends();
        assert_eq!(waits.join().unwrap().unwrap_err(), Over);
        assert_eq!(another.join().unwrap().unwrap_err(), Over);
        drop(never);
    }

    #[test]
    fn what_may_be_a_secret_is_only_counted() {
        let typed =
            step(r#"{"type":"type","text":"hunter2","at":{"text":"Password"},"clear":false}"#);
        assert_eq!((typed.text, typed.characters), (None, Some(7)));
        assert_eq!(typed.on.as_deref(), Some("Password"));
        assert_eq!(step(r#"{"type":"key","key":"h"}"#).text, None);
        assert_eq!(step(r#"{"type":"key","key":"Shift+h"}"#).text, None);
        let enter = step(r#"{"type":"key","key":"Enter"}"#);
        assert_eq!(enter.text.as_deref(), Some("Enter"));
        let chosen = step(r#"{"type":"choose","at":{"text":"Colour"},"value":"red"}"#);
        assert_eq!(chosen.text, None);

        let glance = Glance::new();
        let typing = PageStep::Type {
            text: "hello".to_owned(),
            at: None,
            clear: false,
        };
        glance.begins(&typing, 1, 1);
        assert_eq!(glance.doing().step.unwrap().text, None);
        glance.hears(Sign::NoSecret("hello"));
        assert_eq!(glance.doing().step.unwrap().text.as_deref(), Some("hello"));
    }

    #[test]
    fn a_click_is_shown_until_a_step_that_may_move_the_page() {
        let glance = Glance::new();
        let click = PageStep::Click {
            at: PageAt::Control { control: 7 },
        };
        glance.begins(&click, 1, 3);
        glance.hears(Sign::Clicks {
            x: 10.0,
            y: 20.0,
            name: Some("Save"),
        });
        let doing = glance.doing();
        assert_eq!(doing.clicked, Some(Point { x: 10.0, y: 20.0 }));
        assert_eq!(doing.step.unwrap().on.as_deref(), Some("Save"));
        let wait = PageStep::Wait {
            ms: Some(1),
            text: None,
        };
        glance.begins(&wait, 2, 3);
        assert!(glance.doing().clicked.is_some());
        let scroll = PageStep::Scroll {
            dx: 0,
            dy: 9,
            at: None,
        };
        glance.begins(&scroll, 3, 3);
        assert_eq!(glance.doing().clicked, None);
    }
}
