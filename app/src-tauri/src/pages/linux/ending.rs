//! When a page is really gone, so that nothing of it can connect any more.
//!
//! WebKit runs a page in two processes of ours: one runs its scripts, the other makes its
//! connections. It says of neither when it has ended, nor whose it is. So this finds out, and calls
//! a page gone only once all of this holds, for a while:
//!
//! - Its view, its context and its data manager are gone, so nothing starts a process for it.
//! - A process that made connections was shown to be the page's, by the files it held open in the
//!   page's own folder, and has ended.
//! - No process has a file of the page's own folder open, whenever it started and whosever else it
//!   is.
//! - Every other process of WebKit is shown to be another page's, or was there before this page.
//!   One that nobody can say anything of may be this page's, started late or again.
//! - All of that could be read. What the system doesn't let this see is no evidence.
//!
//! A process that was once seen is there until its number is gone, or is that of one that started
//! at another time. It doesn't matter who its parent is by then.
//!
//! If one of these never comes, the page is never called gone, and after [`LONGEST`] nobody looks
//! any more. No process is ended here.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gtk::glib::object::IsA;
use gtk::glib::prelude::*;
use gtk::glib::{self, WeakRef};

use super::border::caught;

/// How long all of it has to hold.
const QUIET: Duration = Duration::from_secs(1);

/// How long after its close a page is judged. One that wasn't gone before that never is, as long as
/// this program runs, whatever a later look would show.
const LONGEST: Duration = Duration::from_secs(300);

/// How long to wait before looking again at a page that closed so long ago.
fn pause(since: Duration) -> Duration {
    Duration::from_millis(match since.as_secs() {
        0..5 => 50,
        5..60 => 500,
        _ => 5000,
    })
}

/// A process for good: a number is used again, but not with the same start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Process {
    id: u32,
    /// In the system's ticks since it started.
    started: u64,
}

/// A process of WebKit as it is found.
#[derive(Debug, Clone, Default)]
struct Found {
    /// It makes connections. If not, it asks one that does.
    connects: bool,
    /// The files it holds open.
    files: Vec<PathBuf>,
    /// The other ends of its sockets.
    peers: BTreeSet<u64>,
    sockets: BTreeSet<u64>,
    /// Not all of that could be read.
    unclear: bool,
}

type All = BTreeMap<Process, Found>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Page(u64);

struct Record {
    folder: PathBuf,
    /// The processes that were there before anything of the page was.
    before: BTreeSet<Process>,
    /// A process that connects for it was shown to be its own.
    shown: bool,
    objects: Vec<WeakRef<glib::Object>>,
    closed: Option<Instant>,
    /// When it wants the next look, once it is closed. A look serves every closed page, so it may be
    /// judged sooner, by a look that another one wanted.
    look_at: Option<Instant>,
    /// Since when nothing of it was found.
    quiet: Option<Instant>,
    gone: Option<Gone>,
}

#[derive(Default)]
struct Ledger {
    last: u64,
    pages: BTreeMap<Page, Record>,
    /// Whose each process was shown to be. Two pages of one folder, an old view and the one that
    /// takes its place, may both be meant.
    whose: BTreeMap<Process, BTreeSet<Page>>,
    /// All that were there at the last look, whosever they are.
    seen: BTreeSet<Process>,
    /// What looks at the pages that closed, and when.
    timer: Option<(glib::SourceId, Instant)>,
}

type Gone = Box<dyn FnOnce()>;

impl Ledger {
    fn follow(&mut self, folder: PathBuf, before: BTreeSet<Process>) -> Page {
        self.last += 1;
        let page = Page(self.last);
        let record = Record {
            folder,
            before,
            shown: false,
            objects: Vec::new(),
            closed: None,
            look_at: None,
            quiet: None,
            gone: None,
        };
        self.pages.insert(page, record);
        page
    }

    fn close(&mut self, page: Page, now: Instant, gone: Gone) {
        if let Some(record) = self.pages.get_mut(&page) {
            record.closed = Some(now);
            record.look_at = Some(now + pause(Duration::ZERO));
            record.gone = Some(gone);
        }
    }

    /// Takes in what is there now.
    fn note(&mut self, all: &All) {
        self.seen = all.keys().copied().collect();
        self.whose.retain(|process, _| all.contains_key(process));
        for record in self.pages.values_mut() {
            record.before.retain(|process| all.contains_key(process));
        }
        for (process, found) in all {
            for (page, record) in &mut self.pages {
                let its = |file: &PathBuf| file.starts_with(&record.folder);
                if found.files.iter().any(its) {
                    // One that was there before may be of an earlier view of this folder. The page's
                    // own may still be to come.
                    record.shown |= found.connects && !record.before.contains(process);
                    self.whose.entry(*process).or_default().insert(*page);
                }
            }
        }
        for (process, found) in all.iter().filter(|(_, found)| !found.connects) {
            let asks = |other: &&Found| other.connects && !other.sockets.is_disjoint(&found.peers);
            let asked = all.iter().filter(|(_, other)| asks(other));
            let of: BTreeSet<Page> = asked
                .filter_map(|(process, _)| self.whose.get(process))
                .flatten()
                .copied()
                .collect();
            if !of.is_empty() {
                self.whose.entry(*process).or_default().extend(of);
            }
        }
    }

    /// The closed pages of which nothing is left, as of `now`.
    fn gone(&mut self, all: &All, now: Instant) -> Vec<Gone> {
        let whose = &self.whose;
        let unclear = all.values().any(|found| found.unclear);
        let mut gone = Vec::new();
        self.pages.retain(|page, record| {
            if record.closed.is_none() {
                return true;
            }
            let may_be_its = |process: &Process| match whose.get(process) {
                Some(of) => of.contains(page),
                None => !record.before.contains(process),
            };
            let is_left = unclear
                || !record.shown
                || record.objects.iter().any(|one| one.upgrade().is_some())
                || all.keys().any(may_be_its);
            if is_left {
                record.quiet = None;
                return true;
            }
            let since = *record.quiet.get_or_insert(now);
            if now.duration_since(since) < QUIET {
                return true;
            }
            gone.extend(record.gone.take());
            false
        });
        gone
    }

    /// What is there now couldn't be read, so nothing is known to be quiet.
    fn saw_nothing(&mut self) {
        for record in self.pages.values_mut() {
            record.quiet = None;
        }
    }

    /// Takes in what a look showed that went on from `began` to `ended`. A page whose time ran out
    /// meanwhile gets nothing from it. Gives back what is to be called, and what is to be dropped.
    fn judge(&mut self, all: &All, began: Instant, ended: Instant) -> (Vec<Gone>, Vec<Gone>) {
        let over = self.expire(ended);
        self.note(all);
        (self.gone(all, began), over)
    }

    /// Lets go of the pages whose time is over at `now`. Gives back what they waited for, to be
    /// dropped and not called.
    fn expire(&mut self, now: Instant) -> Vec<Gone> {
        let mut over = Vec::new();
        self.pages.retain(|_, record| {
            let is_over = |closed| now.duration_since(closed) >= LONGEST;
            if !record.closed.is_some_and(is_over) {
                return true;
            }
            over.extend(record.gone.take());
            false
        });
        over
    }

    /// When the next look is due after `now`, for the page that wants it first. Each has times of its
    /// own, by how long ago it closed.
    fn plan(&mut self, now: Instant) -> Option<Instant> {
        for record in self.pages.values_mut() {
            if let (Some(closed), Some(at)) = (record.closed, record.look_at) {
                if at <= now {
                    let next = now + pause(now.duration_since(closed));
                    record.look_at = Some(next.min(closed + LONGEST));
                }
            }
        }
        self.pages.values().filter_map(|page| page.look_at).min()
    }
}

thread_local! {
    /// The pages of every engine of the app, since any process may be any page's.
    static LEDGER: RefCell<Ledger> = RefCell::default();
}

/// A page that is followed. It lives on the main thread, as its view does.
pub struct Followed(Page);

/// Follows a page, from before anything of it is made. Whatever it keeps has to be in `folder`,
/// which has to be there, and no other page's.
pub fn follow(folder: &Path) -> io::Result<Followed> {
    let folder = folder.canonicalize()?;
    let all = look()?;
    Ok(LEDGER.with_borrow_mut(|ledger| {
        ledger.note(&all);
        Followed(ledger.follow(folder, all.into_keys().collect()))
    }))
}

impl Followed {
    /// `object` is one that starts processes for the page.
    pub fn holds(&self, object: &impl IsA<glib::Object>) {
        let object = object.upcast_ref::<glib::Object>().downgrade();
        LEDGER.with_borrow_mut(|ledger| {
            if let Some(record) = ledger.pages.get_mut(&self.0) {
                record.objects.push(object);
            }
        });
    }

    /// Finds out which processes are the page's now. To be called while it lives, once it loaded.
    pub fn look(&self) {
        if let Ok(all) = look() {
            LEDGER.with_borrow_mut(|ledger| ledger.note(&all));
        }
    }

    /// The page's view is closed, and nobody holds anything of it any more. `gone` is called once
    /// nothing of it is left, or never.
    pub fn closed(self, gone: impl FnOnce() + 'static) {
        let now = Instant::now();
        LEDGER.with_borrow_mut(|ledger| ledger.close(self.0, now, Box::new(gone)));
        look_later(now);
    }
}

fn look() -> io::Result<All> {
    let seen = LEDGER.with_borrow(|ledger| ledger.seen.clone());
    processes(&seen)
}

/// Has the pages that closed looked at when the first of them wants it.
fn look_later(now: Instant) {
    LEDGER.with_borrow_mut(|ledger| {
        let next = ledger.plan(now);
        if let Some((_, at)) = &ledger.timer {
            if next.is_some_and(|next| *at <= next) {
                return;
            }
        }
        if let Some((timer, _)) = ledger.timer.take() {
            timer.remove();
        }
        ledger.timer = next.map(|at| {
            let after = at.saturating_duration_since(now);
            (glib::timeout_add_local_once(after, look_at_the_closed), at)
        });
    });
}

fn look_at_the_closed() {
    let began = Instant::now();
    let over = LEDGER.with_borrow_mut(|ledger| {
        // It has run, and can't be removed any more.
        ledger.timer = None;
        ledger.expire(began)
    });
    drop(over);
    // Whatever failed is tried again: a page is said to be gone only when it was seen.
    let _ = caught(|| {
        let is_closed = |ledger: &Ledger| ledger.pages.values().any(|page| page.closed.is_some());
        if !LEDGER.with_borrow(is_closed) {
            return;
        }
        let Ok(all) = look() else {
            return LEDGER.with_borrow_mut(Ledger::saw_nothing);
        };
        let ended = Instant::now();
        let (gone, over) = LEDGER.with_borrow_mut(|ledger| ledger.judge(&all, began, ended));
        drop(over);
        for gone in gone {
            gone();
        }
    });
    look_later(Instant::now());
}

fn has_ended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// The name, parent and start of a process.
type Stat = (String, u32, u64);

/// None for one that has ended. An error when that can't be told.
fn stat(id: u32) -> io::Result<Option<Stat>> {
    match fs::read(format!("/proc/{id}/stat")) {
        Ok(text) => read_stat(&text),
        Err(error) if has_ended(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_stat(text: &[u8]) -> io::Result<Option<Stat>> {
    // Any program may have a name that isn't text.
    let text = String::from_utf8_lossy(text);
    let parts = || {
        // The name is in brackets and may have some of its own.
        let (name, rest) = text.split_once('(')?.1.rsplit_once(')')?;
        let mut rest = rest.split_whitespace();
        let state = rest.next()?;
        let parent = rest.next()?.parse().ok()?;
        let started = rest.nth(17)?.parse().ok()?;
        Some((state, (name.to_owned(), parent, started)))
    };
    let (state, stat) = parts().ok_or_else(|| io::Error::other("a process can't be read"))?;
    // One that waits for its parent to hear of its end has let go of everything. It looks the same
    // when only its first thread ended and others go on, which no process of WebKit's does.
    Ok((!matches!(state, "Z" | "X" | "x")).then_some(stat))
}

type Stats = BTreeMap<u32, Stat>;

/// Those of `stats` that count: the processes of WebKit below the program `own`, and every one that
/// was `seen` before, whatever became of its parent.
fn that_count<'a>(
    stats: &'a Stats,
    seen: &'a BTreeSet<Process>,
    own: u32,
) -> impl Iterator<Item = (Process, &'a str)> {
    let is_below = move |mut id: u32| {
        // As far up as there are processes: a number used again meanwhile could make a ring.
        for _ in 0..stats.len() {
            match stats.get(&id) {
                Some((_, parent, _)) if *parent == own => return true,
                Some((_, parent, _)) => id = *parent,
                None => return false,
            }
        }
        false
    };
    stats.iter().filter_map(move |(&id, (name, _, started))| {
        let process = Process {
            id,
            started: *started,
        };
        // The system cuts a name after 15 bytes.
        let counts = seen.contains(&process) || (name.starts_with("WebKit") && is_below(id));
        counts.then_some((process, name.as_str()))
    })
}

/// The processes of WebKit that this program started, and all of `seen` that are still there. An
/// error when that can't be told.
fn processes(seen: &BTreeSet<Process>) -> io::Result<All> {
    let mut stats = Stats::new();
    for entry in fs::read_dir("/proc")? {
        let Some(id) = entry?.file_name().to_str().and_then(|id| id.parse().ok()) else {
            continue;
        };
        if let Some(stat) = stat(id)? {
            stats.insert(id, stat);
        }
    }
    let mut all = All::new();
    for (process, name) in that_count(&stats, seen, std::process::id()) {
        let mut found = Found {
            connects: name.starts_with("WebKitNetwork"),
            ..Found::default()
        };
        let held = fs::read_dir(format!("/proc/{}/fd", process.id));
        found.unclear = held.is_err();
        for held in held.into_iter().flatten() {
            let to = match held.and_then(|held| fs::read_link(held.path())) {
                Ok(to) => to,
                Err(error) => {
                    // It may have been closed just now.
                    found.unclear |= !has_ended(&error);
                    continue;
                }
            };
            let socket = to.to_str().and_then(|to| to.strip_prefix("socket:["));
            match socket.and_then(|to| to.strip_suffix(']')?.parse().ok()) {
                Some(socket) => {
                    found.sockets.insert(socket);
                }
                None => found.files.push(to),
            }
        }
        all.insert(process, found);
    }
    let ends = ends()?;
    for found in all.values_mut() {
        let peers = found.sockets.iter().filter_map(|socket| ends.get(socket));
        found.peers = peers.copied().collect();
    }
    Ok(all)
}

/// The two ends of each connected Unix socket of this system, by their inode numbers. The kernel
/// tells it to anyone who asks, as `ss -x` does.
fn ends() -> io::Result<BTreeMap<u64, u64>> {
    // `sock_diag(7)`: a header, then `unix_diag_req` for sockets of every state, with their peers.
    const REQUEST: u16 = 20;
    const DONE: u16 = 3;
    const ERROR: u16 = 2;
    const PEER: u16 = 2;
    let mut ask = Vec::new();
    ask.extend(40u32.to_ne_bytes());
    ask.extend(REQUEST.to_ne_bytes());
    // `NLM_F_REQUEST | NLM_F_DUMP`.
    ask.extend(0x301u16.to_ne_bytes());
    ask.extend([0; 8]);
    ask.extend([libc::AF_UNIX as u8, 0, 0, 0]);
    ask.extend(u32::MAX.to_ne_bytes());
    ask.extend(0u32.to_ne_bytes());
    // `UDIAG_SHOW_PEER`.
    ask.extend(4u32.to_ne_bytes());
    ask.extend([0; 8]);
    // SAFETY: a call with plain numbers, which gives a new descriptor or -1.
    let socket = unsafe {
        let kind = libc::SOCK_RAW | libc::SOCK_CLOEXEC;
        let socket = libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_SOCK_DIAG);
        if socket < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(socket)
    };
    let mut socket = File::from(socket);
    socket.write_all(&ask)?;
    let broken = || io::Error::other("the kernel's list of sockets can't be read");
    let four = |bytes: &[u8], at: usize| {
        let four = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_ne_bytes(four))
    };
    let two = |bytes: &[u8], at: usize| {
        let two = bytes.get(at..at + 2)?.try_into().ok()?;
        Some(usize::from(u16::from_ne_bytes(two)))
    };
    let mut ends = BTreeMap::new();
    let mut part = vec![0; 1 << 17];
    loop {
        let size = socket.read(&mut part)?;
        let mut rest = part
            .get(..size)
            .filter(|part| !part.is_empty())
            .ok_or_else(broken)?;
        while !rest.is_empty() {
            let size = four(rest, 0).ok_or_else(broken)? as usize;
            let message = rest
                .get(..size)
                .filter(|one| one.len() >= 16)
                .ok_or_else(broken)?;
            match two(message, 4).ok_or_else(broken)? as u16 {
                DONE => return Ok(ends),
                ERROR => return Err(broken()),
                _ => {}
            }
            // `unix_diag_msg` is 16 bytes with the inode in the second four; attributes follow.
            let own = four(message, 20).ok_or_else(broken)?;
            let mut at = 32;
            while let (Some(size), Some(kind)) = (two(message, at), two(message, at + 2)) {
                if kind == usize::from(PEER) {
                    let other = four(message, at + 4).ok_or_else(broken)?;
                    ends.insert(u64::from(own), u64::from(other));
                }
                at += size.max(4).next_multiple_of(4);
            }
            rest = rest.get(size.next_multiple_of(4)..).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;

    use super::*;

    /// What is there, as `(number, kind, folder or number asked)`.
    #[derive(Clone, Copy)]
    enum Is {
        /// It connects, with files in this folder open.
        Connects(&'static str),
        /// It connects, and shows nothing yet.
        Starts,
        /// It runs scripts, and asks the process of this number.
        Asks(u32),
        /// It runs scripts, and asks nobody.
        Alone,
        /// The system doesn't let its files be seen.
        Unclear,
    }

    fn all(list: &[(u32, Is)]) -> All {
        let of = |(id, is): &(u32, Is)| {
            let id = *id;
            let found = Found {
                connects: matches!(is, Is::Connects(_) | Is::Starts),
                files: match is {
                    Is::Connects(folder) => vec![Path::new(folder).join("cache/hsts")],
                    _ => Vec::new(),
                },
                peers: match is {
                    Is::Asks(other) => BTreeSet::from([u64::from(*other)]),
                    _ => BTreeSet::new(),
                },
                sockets: BTreeSet::from([u64::from(id)]),
                unclear: matches!(is, Is::Unclear),
            };
            (Process { id, started: 1 }, found)
        };
        list.iter().map(of).collect()
    }

    struct Rig {
        ledger: Ledger,
        now: Instant,
        gone: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Rig {
        fn new() -> Rig {
            Rig {
                ledger: Ledger::default(),
                now: Instant::now(),
                gone: Rc::default(),
            }
        }

        fn open(&mut self, folder: &'static str, there: &[(u32, Is)]) -> Page {
            let before = all(there);
            self.ledger.note(&before);
            let before = before.into_keys().collect();
            self.ledger.follow(PathBuf::from(folder), before)
        }

        fn close(&mut self, page: Page, name: &'static str) {
            let gone = Rc::clone(&self.gone);
            let gone = Box::new(move || gone.borrow_mut().push(name));
            self.ledger.close(page, self.now, gone);
        }

        /// Looks for longer than it takes, and gives the pages said to be gone.
        fn see(&mut self, there: &[(u32, Is)]) -> Vec<&'static str> {
            for _ in 0..4 {
                self.once(there);
            }
            self.gone.take()
        }

        fn once(&mut self, there: &[(u32, Is)]) {
            self.now += QUIET / 2;
            let all = all(there);
            self.ledger.note(&all);
            for gone in self.ledger.gone(&all, self.now) {
                gone();
            }
        }
    }

    use Is::{Alone, Asks, Connects, Starts, Unclear};

    #[test]
    fn a_page_is_gone_when_its_processes_are_and_not_a_moment_before() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[]);
        let there = [(1, Connects("/a")), (2, Asks(1))];
        assert!(rig.see(&there).is_empty());
        rig.close(page, "a");
        assert!(rig.see(&there).is_empty());
        // The one that runs scripts could still ask for another that connects.
        assert!(rig.see(&there[1..]).is_empty());
        rig.once(&[]);
        assert!(rig.gone.borrow().is_empty());
        assert_eq!(rig.see(&[]), ["a"]);
    }

    #[test]
    fn nothing_is_said_of_a_page_whose_process_was_never_seen() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[]);
        rig.see(&[(1, Starts), (2, Alone)]);
        rig.close(page, "a");
        assert!(rig.see(&[]).is_empty());
    }

    #[test]
    fn of_two_pages_each_waits_for_its_own() {
        for first in [0, 1] {
            let mut rig = Rig::new();
            let pages = [(rig.open("/a", &[]), "a"), (rig.open("/ab", &[]), "ab")];
            let there = [
                (1, Connects("/a")),
                (2, Asks(1)),
                (3, Connects("/ab")),
                (4, Asks(3)),
            ];
            rig.see(&there);
            let (page, name) = pages[first];
            rig.close(page, name);
            assert!(rig.see(&there).is_empty());
            let left = &there[2 - 2 * first..][..2];
            assert_eq!(rig.see(left), [name]);
            let (page, name) = pages[1 - first];
            rig.close(page, name);
            assert!(rig.see(left).is_empty());
            assert_eq!(rig.see(&[]), [name]);
        }
    }

    #[test]
    fn a_process_that_starts_late_or_again_or_shows_nothing_holds_the_page_up() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[]);
        rig.see(&[(1, Connects("/a")), (2, Asks(1))]);
        rig.close(page, "a");
        rig.once(&[]);
        // It comes within the moment that is waited for, and nobody can say whose it is.
        assert!(rig.see(&[(3, Starts)]).is_empty());
        assert!(rig.see(&[(3, Connects("/a"))]).is_empty());
        assert!(rig.see(&[(4, Alone)]).is_empty());
        assert_eq!(rig.see(&[]), ["a"]);
    }

    #[test]
    fn what_was_there_before_the_page_or_is_anothers_holds_nothing_up() {
        let mut rig = Rig::new();
        // Combine's own page has two processes too, and files elsewhere.
        let there = [(1, Connects("/combine")), (2, Asks(1))];
        let other = rig.open("/b", &there);
        let with_other = [there[0], there[1], (3, Connects("/b")), (4, Asks(3))];
        rig.see(&with_other);
        let page = rig.open("/a", &with_other);
        let mut all: Vec<_> = with_other.into();
        all.extend([(5, Connects("/a")), (6, Asks(5))]);
        rig.see(&all);
        rig.close(page, "a");
        // The other page's process that connects crashed. What asked it is known all the same.
        assert_eq!(rig.see(&[there[0], there[1], (4, Alone)]), ["a"]);
        rig.close(other, "b");
        assert!(rig.see(&[there[0], there[1], (7, Starts)]).is_empty());
        assert_eq!(rig.see(&there), ["b"]);
    }

    #[test]
    fn a_process_from_before_the_page_that_has_its_files_open_holds_it_up() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[(1, Starts)]);
        rig.see(&[(1, Starts), (2, Connects("/a"))]);
        rig.close(page, "a");
        assert!(rig.see(&[(1, Connects("/a"))]).is_empty());
        // What it had once it may have again.
        assert!(rig.see(&[(1, Starts)]).is_empty());
        assert_eq!(rig.see(&[]), ["a"]);
        // By itself it doesn't show that the page's own process was there and has ended.
        let page = rig.open("/b", &[(1, Starts)]);
        rig.see(&[(1, Connects("/b"))]);
        rig.close(page, "b");
        assert!(rig.see(&[]).is_empty());
    }

    #[test]
    fn a_process_once_seen_counts_until_it_has_ended() {
        let stat = |name: &str, parent: u32, started: u64| (name.to_owned(), parent, started);
        let mut stats = Stats::from([
            (1, stat("init", 0, 1)),
            (10, stat("combine-app", 1, 5)),
            (11, stat("launcher", 10, 6)),
            (12, stat("WebKitNetworkPr", 11, 7)),
            (13, stat("WebKitNetworkPr", 1, 7)),
        ]);
        let ids = |stats: &Stats, seen: &BTreeSet<Process>| -> Vec<u32> {
            that_count(stats, seen, 10)
                .map(|(process, _)| process.id)
                .collect()
        };
        let seen = BTreeSet::from([Process { id: 12, started: 7 }]);
        assert_eq!(ids(&stats, &BTreeSet::new()), [12]);
        // What started it ended, so it is a child of the first process now.
        stats.remove(&11);
        stats.insert(12, stat("WebKitNetworkPr", 1, 7));
        assert!(ids(&stats, &BTreeSet::new()).is_empty());
        assert_eq!(ids(&stats, &seen), [12]);
        // Another one has its number.
        stats.insert(12, stat("WebKitNetworkPr", 1, 8));
        assert!(ids(&stats, &seen).is_empty());
    }

    #[test]
    fn a_real_process_once_seen_is_found_until_it_has_ended() {
        let sleep = std::process::Command::new("sleep").arg("60").spawn();
        let mut child = sleep.expect("a child");
        let id = child.id();
        let (_, _, started) = stat(id).expect("it can be read").expect("it is there");
        let process = Process { id, started };
        // By its name it is none of WebKit's.
        let there = |seen: &BTreeSet<Process>| {
            let all = processes(seen).expect("they can be read");
            all.contains_key(&process)
        };
        assert!(!there(&BTreeSet::new()));
        let mut rig = Rig::new();
        rig.ledger.note(&All::from([(process, Found::default())]));
        assert!(there(&rig.ledger.seen));
        child.kill().expect("its end");
        child.wait().expect("its end");
        assert!(!there(&rig.ledger.seen));
    }

    #[test]
    fn a_page_that_is_never_gone_is_looked_at_for_a_while_only() {
        let mut rig = Rig::new();
        let there = [(1, Connects("/a"))];
        let (never, page) = (rig.open("/never", &[]), rig.open("/a", &[]));
        rig.see(&there);
        rig.close(never, "never");
        let start = rig.now;
        while let Some(next) = rig.ledger.plan(rig.now) {
            assert!(next > rig.now && next <= start + LONGEST);
            rig.now = next;
            rig.ledger.expire(rig.now);
            let all = all(&there);
            rig.ledger.note(&all);
            assert!(rig.ledger.gone(&all, rig.now).is_empty());
        }
        assert_eq!(rig.now, start + LONGEST);
        assert!(rig.gone.borrow().is_empty());
        // The page that is open is followed all the same, and gone in its time.
        assert_eq!(rig.ledger.pages.len(), 1);
        rig.close(page, "a");
        assert!(rig.see(&there).is_empty());
        assert_eq!(rig.see(&[]), ["a"]);
    }

    #[test]
    fn a_quiet_look_after_the_time_doesnt_count() {
        // The first one comes late, or in time with the one that would settle it late.
        for first in [301, 299] {
            let mut rig = Rig::new();
            let page = rig.open("/a", &[]);
            let there = [(1, Connects("/a"))];
            rig.see(&there);
            rig.close(page, "a");
            let start = rig.now;
            for after in [100, first, 306] {
                rig.now = start + Duration::from_secs(after);
                let over = rig.ledger.expire(rig.now);
                assert!(over.is_empty() || after >= 300, "{after}");
                let all = if after == 100 {
                    all(&there)
                } else {
                    All::new()
                };
                rig.ledger.note(&all);
                assert!(rig.ledger.gone(&all, rig.now).is_empty(), "{after}");
            }
            assert!(rig.ledger.pages.is_empty() && rig.gone.borrow().is_empty());
        }
    }

    #[test]
    fn a_look_that_ends_after_the_time_says_nothing_of_the_page() {
        let mut rig = Rig::new();
        let (old, new) = (rig.open("/old", &[]), rig.open("/new", &[]));
        rig.see(&[(1, Connects("/old")), (2, Connects("/new"))]);
        rig.close(old, "old");
        let start = rig.now;
        rig.now += Duration::from_secs(100);
        rig.close(new, "new");
        let at = |tenths: u64| start + Duration::from_millis(tenths * 100);
        // Quiet in time, and due to be settled by a look that begins in time as well.
        let first = rig.ledger.judge(&All::new(), at(2900), at(2901));
        assert!(first.0.is_empty() && first.1.is_empty());
        let (gone, over) = rig.ledger.judge(&All::new(), at(2999), at(3001));
        assert_eq!((gone.len(), over.len()), (1, 1));
        for gone in gone {
            gone();
        }
        assert_eq!(*rig.gone.borrow(), ["new"]);
        assert!(rig.ledger.pages.is_empty());
    }

    #[test]
    fn each_page_has_its_own_times_and_a_look_serves_all() {
        let mut rig = Rig::new();
        let (old, new) = (rig.open("/old", &[]), rig.open("/new", &[]));
        rig.see(&[(1, Connects("/old")), (2, Connects("/new"))]);
        rig.close(old, "old");
        rig.now += Duration::from_secs(100);
        let slow = rig.ledger.plan(rig.now).expect("a time");
        assert_eq!(slow - rig.now, Duration::from_secs(5));
        // A page that closes now doesn't wait for that, and doesn't change it.
        rig.close(new, "new");
        let soon = rig.ledger.plan(rig.now).expect("a time");
        assert_eq!(soon - rig.now, Duration::from_millis(50));
        assert_eq!(rig.ledger.pages[&old].look_at, Some(slow));
        // The looks it wants show of the other one what they show.
        assert_eq!(rig.see(&[(2, Connects("/new"))]), ["old"]);
        assert!(rig.now < slow);
    }

    #[test]
    fn what_cant_be_read_holds_every_page_up() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[(1, Connects("/combine"))]);
        rig.see(&[(1, Connects("/combine")), (2, Connects("/a"))]);
        rig.close(page, "a");
        // Also one that was there before.
        assert!(rig.see(&[(1, Unclear)]).is_empty());
        // The quiet starts anew after a look that failed.
        rig.once(&[]);
        rig.once(&[]);
        rig.ledger.saw_nothing();
        rig.once(&[]);
        rig.once(&[]);
        assert!(rig.gone.borrow().is_empty());
        assert_eq!(rig.see(&[]), ["a"]);
    }

    #[test]
    fn a_view_that_took_anothers_place_in_its_folder_holds_it_up() {
        let mut rig = Rig::new();
        let first = rig.open("/a", &[]);
        let there = [(1, Connects("/a")), (2, Asks(1))];
        rig.see(&there);
        let second = rig.open("/a", &there);
        rig.close(first, "first");
        // It could be the first one's, started again.
        assert!(rig.see(&[(3, Connects("/a")), (4, Asks(3))]).is_empty());
        rig.close(second, "second");
        assert_eq!(rig.see(&[]), ["first", "second"]);
    }

    #[test]
    fn a_page_is_not_gone_while_something_of_it_is_held() {
        let mut rig = Rig::new();
        let page = rig.open("/a", &[]);
        let object: glib::Object = glib::Object::new();
        let record = rig.ledger.pages.get_mut(&page).expect("a page");
        record.objects.push(object.downgrade());
        rig.see(&[(1, Connects("/a"))]);
        rig.close(page, "a");
        assert!(rig.see(&[]).is_empty());
        drop(object);
        assert_eq!(rig.see(&[]), ["a"]);
    }

    #[test]
    fn the_kernel_tells_the_two_ends_of_a_socket() {
        let (one, other) = UnixStream::pair().expect("a pair");
        let inode = |of: &UnixStream| {
            let link = fs::read_link(format!("/proc/self/fd/{}", of.as_raw_fd())).expect("a link");
            let link = link.to_str().and_then(|link| link.strip_prefix("socket:["));
            let link = link
                .and_then(|link| link.strip_suffix(']'))
                .expect("a socket");
            link.parse::<u64>().expect("a number")
        };
        let ends = ends().expect("the list");
        assert_eq!(ends.get(&inode(&one)), Some(&inode(&other)));
        assert_eq!(ends.get(&inode(&other)), Some(&inode(&one)));
    }

    #[test]
    fn a_process_is_known_by_its_start_and_not_after_its_end() {
        let own = stat(std::process::id()).expect("it can be read");
        let (name, parent, started) = own.expect("this one");
        assert!(!name.is_empty() && parent > 0 && started > 0);
        let mut child = std::process::Command::new("true").spawn().expect("a child");
        let id = child.id();
        let ended = Cell::new(false);
        for _ in 0..500 {
            ended.set(stat(id).expect("it can be read").is_none());
            if ended.get() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // It has ended, and nobody asked for it yet.
        assert!(ended.get());
        child.wait().expect("its end");
        assert!(stat(id).expect("it can be read").is_none());
    }

    #[test]
    fn what_the_system_says_of_a_process_is_read_or_is_an_error() {
        let rest = "7 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 99 0 0";
        let of = |name: &[u8], rest: &str| {
            read_stat(&[b"5 (", name, b") ", rest.as_bytes()].concat()).ok()
        };
        let stat = |name: &str| Some(Some((name.to_owned(), 7, 99)));
        assert_eq!(of(b"a) (b", &format!("S {rest}")), stat("a) (b"));
        assert_eq!(of(b"a\xff", &format!("S {rest}")), stat("a\u{fffd}"));
        assert_eq!(of(b"a", &format!("Z {rest}")), Some(None));
        for odd in [
            "",
            "S",
            "S x",
            "S 7 1 1",
            &format!("S {rest}").replace("99", "x"),
        ] {
            assert_eq!(of(b"a", odd), None, "{odd}");
        }
        assert!(read_stat(b"").is_err());
    }
}
