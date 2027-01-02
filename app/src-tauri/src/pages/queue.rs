//! What waits for the pages' thread. What a page says is limited before it gets here, and comes
//! after everything else, so no page can fill the queue or hold up its own end.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use combine_protocol::{HostId, PageScheme, RequestId};

use super::address::PageRef;
use super::console::{cut, ConsoleLine, Rate, LINES_MAX, PER_SECOND};
use super::engine::{AppEvent, EngineEvent, InSight, PictureTaken, Place, ViewEvent, ViewId};
use super::needs::{Loan, Need};
use super::sdk::{Act, Theme};
use super::service::{Decision, FromHost, Undone};

const TITLE_MAX_BYTES: usize = 512;
/// A longer link isn't offered: the user couldn't judge it.
pub const LINK_MAX_BYTES: usize = 8 * 1024;
/// The titles and links of a page passed on in a second.
const SAID_PER_SECOND: u32 = 10;

pub(super) enum Message {
    Open {
        page: PageRef,
        opened: u32,
        place: Place,
        visible: bool,
    },
    Place(PageRef, u32, Place),
    Show(PageRef, u32, bool),
    Reload(PageRef, u32),
    Drop(PageRef, u32),
    /// Done only when the turn can be begun, and answered on the sender: the page has a new store,
    /// or why not.
    Clear(PageRef, Turn, std::sync::mpsc::Sender<Result<(), String>>),
    Focus(PageRef, u32),
    FocusApp,
    Unfocus(PageRef, u32, ViewId),
    /// The appearance of the test copies opened from now on.
    Scheme(PageScheme),
    Picture(PageRef, u32, PictureTaken),
    ShowLive(PageRef, u32, Place, u64, InSight),
    HideLive(u64, InSight),
    Decide(PageRef, u32, Decision),
    Theme(Theme),
    /// What is selected in a space now, as JSON by key, and the number of this word of it.
    Selection(HostId, String, BTreeMap<String, String>, u64),
    /// What the page a test copy is to be of has.
    Loan(PageRef, Loan),
    /// What came of what the page of this view wanted in the call with this number.
    Acted {
        page: PageRef,
        opened: u32,
        view: ViewId,
        call: u64,
        done: Result<(), Undone>,
    },
    Agent(Need),
    /// Combine's own page loaded, anew too: no tile of an earlier one is left.
    AppLoaded,
    /// The window watches no space of this host any more.
    Unwatched(HostId, RequestId),
    /// From the connection to a host with this number.
    Host(HostId, u64, FromHost),
    Engine(EngineEvent),
    Stop,
}

impl From<EngineEvent> for Message {
    fn from(event: EngineEvent) -> Message {
        Message::Engine(event)
    }
}

/// Whether work that somebody waits for was begun or given up, whichever came first.
#[derive(Clone, Default)]
pub(super) struct Turn(Arc<AtomicU8>);

impl Turn {
    const WAITS: u8 = 0;

    fn take(&self, as_what: u8) -> bool {
        let order = Ordering::SeqCst;
        let taken = self.0.compare_exchange(Self::WAITS, as_what, order, order);
        taken.is_ok()
    }

    /// Whether the work may be done, which nobody gave up.
    pub fn begin(&self) -> bool {
        self.take(1)
    }

    /// Whether the work is now never done, since it wasn't begun.
    pub fn give_up(&self) -> bool {
        self.take(2)
    }
}

/// What one view may still say.
#[derive(Default)]
struct Gate {
    /// The number of the document in the view, from the moment it is there.
    document: u64,
    lines: Rate,
    said: Rate,
    loaded: bool,
    waiting: usize,
    /// Where an app's page is, and the load that failed after that: only the last word of each waits,
    /// since a page can move as often as it likes.
    at: Option<AppEvent>,
    not_loaded: Option<AppEvent>,
}

impl Gate {
    /// Takes in an app's event. False when one waits already, and this goes with it.
    fn app(&mut self, event: AppEvent) -> bool {
        let first = self.at.is_none() && self.not_loaded.is_none();
        match event {
            AppEvent::NotLoaded { .. } | AppEvent::CutOff(_) => self.not_loaded = Some(event),
            AppEvent::At {
                address,
                back,
                forward,
                new,
                led,
            } => {
                if new {
                    self.not_loaded = None;
                }
                let (unsaid, before) = match self.at {
                    Some(AppEvent::At { new, led, .. }) => (new, led),
                    _ => (false, None),
                };
                self.at = Some(AppEvent::At {
                    address,
                    back,
                    forward,
                    new: new || unsaid,
                    led: led.or(before),
                });
            }
        }
        first
    }
}

struct Waiting<M> {
    messages: VecDeque<M>,
    /// Titles, console lines and links; None stands for what the view's gate has of an app's page.
    texts: VecDeque<(ViewId, Option<ViewEvent>)>,
    /// The views there are.
    gates: BTreeMap<ViewId, Gate>,
    /// The number of the window's watch of a space, from the moment it said so.
    watch: u64,
}

struct Inner<M> {
    waiting: Mutex<Waiting<M>>,
    more: Condvar,
    started: Instant,
}

/// A queue of the pages' messages, or of the app URLs' (`apps.rs`).
pub(super) struct Queue<M>(Arc<Inner<M>>);

impl<M> Clone for Queue<M> {
    fn clone(&self) -> Self {
        Queue(Arc::clone(&self.0))
    }
}

impl<M: From<EngineEvent>> Queue<M> {
    pub fn new() -> Queue<M> {
        Queue(Arc::new(Inner {
            waiting: Mutex::new(Waiting {
                messages: VecDeque::new(),
                texts: VecDeque::new(),
                gates: BTreeMap::new(),
                watch: 0,
            }),
            more: Condvar::new(),
            started: Instant::now(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Waiting<M>> {
        let waiting = self.0.waiting.lock();
        waiting.unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send(&self, message: M) {
        self.lock().messages.push_back(message);
        self.0.more.notify_one();
    }

    /// The next message, or none once `until` has passed.
    pub fn next(&self, until: Option<Instant>) -> Option<M> {
        let mut waiting = self.lock();
        loop {
            // A deadline isn't put off by a page that keeps talking.
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if let Some(message) = waiting.messages.pop_front() {
                return Some(message);
            }
            if left == Some(Duration::ZERO) {
                return None;
            }
            if let Some((view, event)) = waiting.texts.pop_front() {
                let gate = waiting.gates.get_mut(&view);
                if let Some(event) = event {
                    if let Some(gate) = gate {
                        gate.waiting -= 1;
                    }
                    return Some(EngineEvent::View(view, event).into());
                }
                let Some(gate) = gate else { continue };
                let Some(event) = gate.at.take().or_else(|| gate.not_loaded.take()) else {
                    continue;
                };
                if gate.not_loaded.is_some() {
                    waiting.texts.push_front((view, None));
                }
                return Some(EngineEvent::App(view, event).into());
            }
            let more = &self.0.more;
            waiting = match left {
                None => more.wait(waiting).unwrap_or_else(PoisonError::into_inner),
                Some(left) => {
                    let woken = more.wait_timeout(waiting, left);
                    woken.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }

    /// Lets a new view speak.
    pub fn admit(&self, view: ViewId) {
        self.lock().gates.insert(view, Gate::default());
    }

    /// The document that is in a view right now, also when the word of it still waits.
    pub fn document_in(&self, view: ViewId) -> Option<u64> {
        self.lock().gates.get(&view).map(|gate| gate.document)
    }

    pub fn watch(&self) -> u64 {
        self.lock().watch
    }

    /// The window's calls may arrive in another order than it counted them in.
    pub fn set_watch(&self, number: u64) {
        let mut waiting = self.lock();
        waiting.watch = waiting.watch.max(number);
    }

    /// Another document is in the window. It counts on above the one before it, unless the clock was
    /// set back.
    pub fn forget_watch(&self) {
        self.lock().watch = 0;
    }

    /// Hears nothing more of a view, and gives what it said last.
    pub fn dismiss(&self, view: ViewId) -> Vec<ViewEvent> {
        let mut waiting = self.lock();
        waiting.gates.remove(&view);
        let (its, others) = std::mem::take(&mut waiting.texts)
            .into_iter()
            .partition(|(of, _)| *of == view);
        waiting.texts = others;
        let its: VecDeque<(ViewId, Option<ViewEvent>)> = its;
        its.into_iter().filter_map(|(_, event)| event).collect()
    }

    /// Takes what a view said that still waits, in its order.
    pub fn said_by(&self, view: ViewId) -> Vec<EngineEvent> {
        let mut waiting = self.lock();
        let Waiting { texts, gates, .. } = &mut *waiting;
        let Some(gate) = gates.get_mut(&view) else {
            return Vec::new();
        };
        gate.waiting = 0;
        let mut said = Vec::new();
        texts.retain_mut(|(of, event)| {
            if *of != view {
                return true;
            }
            match event.take() {
                Some(event) => said.push(EngineEvent::View(view, event)),
                None => {
                    let last = [gate.at.take(), gate.not_loaded.take()];
                    let last = last.into_iter().flatten();
                    said.extend(last.map(|event| EngineEvent::App(view, event)));
                }
            }
            false
        });
        said
    }

    /// Takes what an app's page still has to say of its loads.
    pub fn last_of_app(&self, view: ViewId) -> Vec<AppEvent> {
        let mut waiting = self.lock();
        let gate = waiting.gates.get_mut(&view);
        let last = gate.map(|gate| [gate.at.take(), gate.not_loaded.take()]);
        last.into_iter().flatten().flatten().collect()
    }

    fn second(&self) -> u64 {
        self.0.started.elapsed().as_secs()
    }

    /// Takes what a page wrote to its console, unless it wrote too much in this second. `line`
    /// is only called when it is taken.
    pub fn line(&self, view: ViewId, line: impl FnOnce() -> Option<ConsoleLine>) {
        let second = self.second();
        let count = match self.lock().gates.get_mut(&view) {
            Some(gate) => gate.lines.count(second),
            None => return,
        };
        let line = match count {
            n if n < PER_SECOND => line(),
            PER_SECOND => Some(ConsoleLine::too_much()),
            _ => None,
        };
        if let Some(line) = line {
            self.text(view, ViewEvent::Console(line));
        }
    }

    /// Takes a title or a link, unless there were too many in this second.
    pub fn said(&self, view: ViewId, event: impl FnOnce() -> ViewEvent) {
        let second = self.second();
        let count = match self.lock().gates.get_mut(&view) {
            Some(gate) => gate.said.count(second),
            None => return,
        };
        if count <= SAID_PER_SECOND {
            self.text(view, event());
        }
    }

    /// Takes the newest document of a view, however much else of it waits.
    fn document(&self, view: ViewId, number: u64) {
        let mut waiting = self.lock();
        let Waiting { texts, gates, .. } = &mut *waiting;
        let Some(gate) = gates.get_mut(&view) else {
            return;
        };
        gate.document = number;
        let event = ViewEvent::Document(number);
        let waits = |(of, event): &&mut (ViewId, Option<ViewEvent>)| {
            *of == view && matches!(event, Some(ViewEvent::Document(_)))
        };
        if let Some((_, waits)) = texts.iter_mut().find(waits) {
            *waits = Some(event);
            return;
        }
        gate.waiting += 1;
        texts.push_back((view, Some(event)));
        self.0.more.notify_one();
    }

    fn text(&self, view: ViewId, event: ViewEvent) {
        let mut waiting = self.lock();
        let Some(gate) = waiting.gates.get_mut(&view) else {
            return;
        };
        if gate.waiting < LINES_MAX {
            gate.waiting += 1;
            waiting.texts.push_back((view, Some(event)));
            self.0.more.notify_one();
        }
    }

    /// Takes what the engine reports, each kind within its limits.
    pub fn engine(&self, event: EngineEvent) {
        let (view, event) = match event {
            EngineEvent::View(view, event) => (view, event),
            EngineEvent::App(view, event) => {
                let mut waiting = self.lock();
                let gate = waiting.gates.get_mut(&view);
                if gate.is_some_and(|gate| gate.app(event)) {
                    waiting.texts.push_back((view, None));
                    self.0.more.notify_one();
                }
                return;
            }
            EngineEvent::Closed(_) | EngineEvent::Deleted(..) => return self.send(event.into()),
        };
        match event {
            ViewEvent::Console(line) => self.line(view, || Some(line)),
            ViewEvent::Title(title) => {
                self.said(view, || ViewEvent::Title(cut(title, TITLE_MAX_BYTES)));
            }
            ViewEvent::LinkPressed(address) if address.len() > LINK_MAX_BYTES => {
                let text = "The address of the link is too long.";
                self.line(view, || Some(ConsoleLine::refused(text)));
            }
            ViewEvent::LinkPressed(_)
            | ViewEvent::Acts {
                act: Act::Refresh, ..
            } => self.said(view, || event),
            // Of a page that loads itself again and again only the newest waits.
            ViewEvent::Document(number) => self.document(view, number),
            // A page can load itself again and again; only the first time is news.
            ViewEvent::Loaded | ViewEvent::Failed(_) => {
                let mut waiting = self.lock();
                let gate = waiting.gates.get_mut(&view);
                if gate.is_some_and(|gate| !std::mem::replace(&mut gate.loaded, true)) {
                    drop(waiting);
                    self.send(EngineEvent::View(view, event).into());
                }
            }
            // The user's own doing, or the system's.
            ViewEvent::NotOpened(_)
            | ViewEvent::Crashed
            | ViewEvent::Broke
            | ViewEvent::Strayed
            | ViewEvent::Hangs(_)
            | ViewEvent::Pressed
            | ViewEvent::UserIn
            | ViewEvent::LeftByKey
            | ViewEvent::Gone(_)
            | ViewEvent::Keyboard(_)
            | ViewEvent::Used
            // The engine lets only a few of these wait for an answer.
            | ViewEvent::Asked { .. }
            | ViewEvent::Acts { .. } => {
                self.send(EngineEvent::View(view, event).into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::console::Level;
    use super::super::engine::{Led, LoadError};
    use super::*;

    const VIEW: ViewId = ViewId(1);

    fn soon() -> Option<Instant> {
        Some(Instant::now())
    }

    #[test]
    fn a_page_that_floods_fills_nothing_and_holds_nothing_up() {
        let queue = Queue::new();
        queue.admit(VIEW);
        for n in 0..100_000 {
            let line = ConsoleLine::new(Level::Log, "x".repeat(10), None, None);
            queue.engine(EngineEvent::View(VIEW, ViewEvent::Console(line)));
            queue.engine(EngineEvent::View(VIEW, ViewEvent::Title(n.to_string())));
            queue.engine(EngineEvent::View(VIEW, ViewEvent::Loaded));
        }
        queue.send(Message::Stop);
        // One word that it loaded, then what came after the flood, and only then its texts.
        let loaded = EngineEvent::View(VIEW, ViewEvent::Loaded);
        assert!(matches!(queue.next(soon()), Some(Message::Engine(event)) if event == loaded));
        assert!(matches!(queue.next(soon()), Some(Message::Stop)));
        assert!(queue.lock().messages.is_empty());
        let texts = queue.dismiss(VIEW);
        assert!(
            (110..=LINES_MAX).contains(&texts.len()),
            "{} wait",
            texts.len()
        );
        // Its end is the end of it.
        let title = || EngineEvent::View(VIEW, ViewEvent::Title("t".to_owned()));
        queue.engine(title());
        assert!(queue.next(soon()).is_none());
        queue.admit(VIEW);
        queue.engine(title());
        let next = queue.next(Some(Instant::now() + Duration::from_secs(5)));
        assert!(matches!(next, Some(Message::Engine(_))));
    }

    #[test]
    fn the_newest_document_is_always_told() {
        let queue = Queue::<Message>::new();
        let document = |n| queue.engine(EngineEvent::View(VIEW, ViewEvent::Document(n)));
        document(1);
        queue.admit(VIEW);
        for _ in 0..LINES_MAX {
            queue.text(VIEW, ViewEvent::Title("t".to_owned()));
        }
        document(2);
        document(3);
        let texts = queue.dismiss(VIEW);
        assert_eq!(texts.len(), LINES_MAX + 1);
        assert_eq!(texts.last(), Some(&ViewEvent::Document(3)));
    }

    #[test]
    fn an_apps_page_that_moves_all_the_time_has_one_word_waiting() {
        let queue = Queue::<Message>::new();
        let at = |address: String, new| AppEvent::At {
            address,
            back: false,
            forward: false,
            new,
            led: None,
        };
        let failed = || AppEvent::NotLoaded {
            address: String::new(),
            why: LoadError::NobodyAnswers,
        };
        let app = |event| EngineEvent::App(VIEW, event);
        let wait = Duration::from_millis(100);
        let next = || match queue.next(Some(Instant::now() + wait)) {
            Some(Message::Engine(EngineEvent::App(_, event))) => Some(event),
            Some(Message::Stop) | None => None,
            Some(_) => panic!("not of the app"),
        };
        queue.engine(app(at("early".to_owned(), true)));
        queue.admit(VIEW);
        queue.engine(app(failed()));
        for n in 0..100_000 {
            queue.engine(app(at(n.to_string(), n == 0)));
        }
        queue.engine(app(failed()));
        queue.send(Message::Stop);
        assert!(queue.lock().texts.len() == 1 && queue.lock().messages.len() == 1);
        // The user's word goes first; that a page was loaded isn't lost, and the failure is last.
        assert_eq!(next(), None);
        assert_eq!(next(), Some(at("99999".to_owned(), true)));
        assert_eq!(next(), Some(failed()));
        assert_eq!(next(), None);
        // A load that worked is the end of a failure, and a crash leaves the address to be asked for.
        queue.engine(app(failed()));
        queue.engine(app(at("cart".to_owned(), true)));
        assert_eq!(queue.last_of_app(VIEW), [at("cart".to_owned(), true)]);
        assert_eq!(next(), None);
        queue.engine(app(at("again".to_owned(), false)));
        assert_eq!(next(), Some(at("again".to_owned(), false)));
        // Nor is the end of an agent's step lost in what comes after it.
        let led = |address: &str, step: Option<u64>| AppEvent::At {
            address: address.to_owned(),
            back: false,
            forward: false,
            new: false,
            led: step.map(|step| Led { step, there: true }),
        };
        queue.engine(app(led("there", Some(3))));
        queue.engine(app(led("moved", None)));
        assert_eq!(next(), Some(led("moved", Some(3))));
    }

    #[test]
    fn a_line_over_the_limit_is_never_even_read() {
        let queue = Queue::<Message>::new();
        let mut read = 0;
        queue.line(VIEW, || {
            read += 1;
            None
        });
        assert_eq!(read, 0, "no such view");
        queue.admit(VIEW);
        for _ in 0..1_000_u32 {
            queue.line(VIEW, || {
                read += 1;
                None
            });
        }
        // It may have run across the end of a second.
        assert!((99..=198).contains(&read), "{read}");
    }
}
