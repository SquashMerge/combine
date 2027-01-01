//! Carries out an agent's steps in a page: finds what a step names, makes the events a user's click
//! or key would be, and reads what is in sight. It waits for each part, so it runs on a thread of
//! the run's own; before every event it asks whether the agent still may.

use std::cell::Cell;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use combine_protocol::{PageAt, PageStep, PAGE_STEPS_WAIT_MAX_MS};
use serde_json::{json, Value};

use super::address::PageRef;
use super::engine::{Input, Key, NotMade, Script, ViewId};
use super::hold::{Hold, HoldEnd};
#[cfg(target_os = "linux")]
use super::linux::input::refused;
#[cfg(target_os = "macos")]
use super::mac::shortcut;
use super::needs::PagesHandle;

/// The script that finds things in a page, and the one that keeps the page from the clipboard and
/// the system's pickers meanwhile.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const FIND: &str = concat!(include_str!("steps/walk.js"), include_str!("steps/page.js"));
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const GUARD: &str = concat!(
    include_str!("steps/walk.js"),
    include_str!("steps/guard.js")
);

/// The script that writes a text, which it gets as `text`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const WRITE: &str = concat!(
    include_str!("steps/walk.js"),
    include_str!("steps/write.js")
);
/// The handler [`WRITE`] tells that a text is about to go into an agent's copy.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub const WRITES: &str = "combineWrites";

/// What came of a text, by the answer of [`WRITE`].
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn wrote(said: Option<&str>) -> Result<(), NotMade> {
    match said {
        Some("took") => Ok(()),
        Some("itself") => Err(NotMade::ByPage),
        Some("moved") => Err(NotMade::Moved),
        Some("replaced") => Err(NotMade::Replaced),
        Some(_) => Err(NotMade::NotTaken),
        None => Err(NotMade::No),
    }
}

/// The name of the world [`FIND`] and [`WRITE`] run in.
pub const AGENT_WORLD: &str = "combine.agent";
/// The longest answer of a script that is taken, in UTF-16 units.
pub const ANSWER_MAX: usize = 512 * 1024;

/// Why no step is made in a page that may still have the user's clipboard.
const UNGUARDED: &str = "the page's clipboard couldn't be protected, so nothing was done";

/// Why a step stops in the middle, or before it began.
const REPLACED: &str =
    "the page went to another document meanwhile, and nothing was done in that one";
/// Why a text isn't written, though a field had the cursor just before.
const NOT_TAKEN: &str =
    "the page didn't take the text: what has the cursor can't be written in now, or has no room";
const MOVED: &str = "the cursor left the field before the text came, so nothing was written";
/// What the agent hears of a text that the page dealt with itself. The step counts.
pub const BY_PAGE: &str = "the page handled the text itself, so look at what came of it";
/// Why some keys are refused.
pub const CLIPBOARD: &str =
    "that key is for the clipboard, which is the user's alone: no page gets it from an agent";

/// What a [`Script::Guard`] is told to guard the page.
pub const GUARD_ON: &str = r#"{"on":true}"#;

/// Whether a [`Script::Guard`] asks for the guard, and not for its end.
pub fn guards(call: &str) -> bool {
    serde_json::from_str::<Value>(call).is_ok_and(|call| call["on"] == json!(true))
}

/// An engine's answer to a [`Script::Guard`] it can't do.
pub fn unguarded() -> String {
    json!({ "error": UNGUARDED }).to_string()
}

/// An engine's answer to a [`Script::Change`] for another document than the one that was guarded.
pub fn replaced() -> String {
    json!({ "error": REPLACED }).to_string()
}

/// Why no page gets this key from an agent, if so. On macOS the clipboard's keys are Command's.
#[cfg(not(target_os = "linux"))]
fn refused(_: &Key) -> Option<String> {
    None
}

/// How long a page may take to answer a question of ours.
pub(super) const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// How long a page may take to find what it gives a value. After that it leaves the value as it is,
/// and still says so in time.
const CHOOSES_WITHIN: Duration = Duration::from_secs(4);
/// How long another path of an app may take to load.
const GOES_WITHIN: Duration = Duration::from_secs(20);
/// How often the end of the hold is looked for meanwhile.
const LOOK: Duration = Duration::from_millis(20);
/// Between two events, as WebKit needs them, and after a step, for what the page does then.
const BETWEEN: Duration = Duration::from_millis(25);
const AFTER: Duration = Duration::from_millis(60);
/// How long a click may take to come through the page, and to put the cursor in a field.
const LANDS_WITHIN: Duration = Duration::from_secs(2);
/// How often a page is asked for a text that is waited for.
const LOOK_AGAIN: Duration = Duration::from_millis(200);

/// The most controls a read tells of, as `page.js` has it.
const CONTROLS_MAX: u32 = 200;

/// The blocks of `CONTROLS_MAX` numbers that an app may start at.
const STARTS: u32 = 10_000_000;

/// The first of the numbers a read may give to controls. No two reads of this app have the same
/// ones: an agent's number never names a control of a document that came later, whoever read that
/// one.
fn numbers() -> u32 {
    static NEXT: LazyLock<AtomicU32> = LazyLock::new(|| AtomicU32::new(first_number()));
    NEXT.fetch_add(CONTROLS_MAX, Ordering::Relaxed)
}

/// Where this app's numbers start: by chance, since an agent may still have numbers of another app
/// or of this one before it was started again. The time won't do: two may start in one second.
fn first_number() -> u32 {
    let by_chance = RandomState::new().hash_one(std::process::id());
    let block = u32::try_from(by_chance % u64::from(STARTS)).unwrap_or(0);
    block * CONTROLS_MAX + 1
}

/// The number of a click. No other has it, in any document.
fn press_number() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Why no further step is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    Ended(HoldEnd),
    /// A sentence for the agent.
    Step(String),
}

impl From<HoldEnd> for Trouble {
    fn from(why: HoldEnd) -> Trouble {
        Trouble::Ended(why)
    }
}

fn step(why: &str) -> Trouble {
    Trouble::Step(why.to_owned())
}

/// What a view does with a key held with Command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CommandKeys {
    /// None is made. So it is in every page.
    #[default]
    Refused,
    /// Combine's own shortcuts are made, and no other. Only for Combine's own view, in a test
    /// program (`mac/own_view.rs`): arch-guard keeps the name from the rest.
    OfCombine,
}

/// Reads a key for a view.
fn key_for(text: &str, commands: CommandKeys) -> Result<Key, String> {
    #[cfg(target_os = "macos")]
    if commands == CommandKeys::OfCombine && text.contains("Meta+") {
        return shortcut(text)
            .ok_or_else(|| format!("{text:?} is no shortcut of Combine's own window"));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = commands;
    parse_key(text)
}

/// What a step has come to, told while it is done to who shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sign<'a> {
    /// It clicks there, in the page's points, on what the page gives this name.
    Clicks {
        x: f64,
        y: f64,
        name: Option<&'a str>,
    },
    /// What it wrote or chose is in a field that wasn't for a password before, meanwhile or after.
    NoSecret(&'a str),
}

/// Takes the signs of a run's steps.
pub type Signs = Box<dyn Fn(Sign<'_>) + Send>;

/// A page an agent uses.
pub struct Held {
    pub pages: PagesHandle,
    pub page: PageRef,
    pub view: ViewId,
    pub hold: Arc<Hold>,
    /// When the run must be over.
    pub until: Instant,
    /// How long the page has been asked in vain. The next question waits that much less.
    pub in_vain: Cell<Duration>,
    pub commands: CommandKeys,
    /// Hears what the steps come to, where somebody may look on.
    pub signs: Option<Signs>,
}

impl Held {
    fn sign(&self, sign: Sign<'_>) {
        if let Some(signs) = &self.signs {
            signs(sign);
        }
    }

    fn may(&self) -> Result<(), Trouble> {
        if let Some(why) = self.hold.ended() {
            return Err(why.into());
        }
        if Instant::now() >= self.until {
            return Err(step("the steps took too long together"));
        }
        Ok(())
    }

    /// Waits for an answer of the main thread's or the page's, no longer than the hold lasts.
    fn answer<T>(&self, answered: &mpsc::Receiver<T>, within: Duration) -> Result<T, Trouble> {
        let until = Instant::now() + within;
        loop {
            match answered.recv_timeout(LOOK) {
                Ok(answer) => return Ok(answer),
                Err(RecvTimeoutError::Disconnected) => {
                    // The view went while it was asked.
                    self.hold.end(HoldEnd::PageGone);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Some(why) = self.hold.ended() {
                return Err(why.into());
            }
            if Instant::now() >= until {
                return Err(step(
                    "the page doesn't answer: a script of it may never end",
                ));
            }
        }
    }

    fn script(&self, script: Script, within: Duration) -> Result<Option<String>, Trouble> {
        self.may()?;
        let (tell, answered) = mpsc::channel();
        let told = Box::new(move |answer| {
            let _ = tell.send(answer);
        });
        let hold = Some(Arc::clone(&self.hold));
        self.pages.script(self.view, script, hold, told);
        let in_vain = self.in_vain.get();
        let within = within.min(ANSWERS_WITHIN.saturating_sub(in_vain));
        self.in_vain.set(in_vain + within);
        let answer = self.answer(&answered, within)?;
        self.in_vain.set(Duration::ZERO);
        match self.hold.ended() {
            // It wasn't run, or found out what is the user's again.
            Some(why) => Err(why.into()),
            None => Ok(answer),
        }
    }

    /// Asks our script in the page. What it says of itself is no more to be trusted than the page.
    pub fn ask(&self, what: &str, args: Value) -> Result<Value, Trouble> {
        self.ask_within(what, args, ANSWERS_WITHIN)
    }

    fn ask_within(&self, what: &str, mut args: Value, within: Duration) -> Result<Value, Trouble> {
        args["what"] = json!(what);
        if what == "read" {
            args["numbers"] = json!(numbers());
        }
        let looks = matches!(what, "read" | "says" | "landed");
        let args = args.to_string();
        let script = if looks {
            Script::Find(args)
        } else {
            Script::Change(args)
        };
        let answer = self.script(script, within)?;
        let answer = answer.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let mut answer = answer.ok_or_else(|| step("the page couldn't be looked into"))?;
        match answer["error"].as_str() {
            Some(error) => Err(step(error)),
            None => Ok(answer["ok"].take()),
        }
    }

    /// Keeps the page from what is the user's alone while the agent uses it. Nothing is done in one
    /// that doesn't say it is kept from that.
    fn guard(&self) -> Result<(), Trouble> {
        let answer = self.script(Script::Guard(GUARD_ON.to_owned()), ANSWERS_WITHIN)?;
        let answer = answer.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let answer = answer.ok_or_else(|| step(UNGUARDED))?;
        match answer["error"].as_str() {
            Some(error) => Err(step(error)),
            None => Ok(()),
        }
    }

    /// Lets go of the guard, though the hold has ended.
    pub fn release(&self) {
        let script = Script::Guard(json!({ "on": false }).to_string());
        self.pages.script(self.view, script, None, Box::new(|_| {}));
    }

    fn input(&self, input: Input) -> Result<(), Trouble> {
        let made = self.make(input)?;
        self.told(made)
    }

    /// Says why an event wasn't made.
    fn told(&self, made: Result<(), NotMade>) -> Result<(), Trouble> {
        made.map_err(|why| match why {
            NotMade::No => step("this system takes no such event"),
            NotMade::Replaced => step(REPLACED),
            NotMade::Unguarded => step(UNGUARDED),
            NotMade::Clipboard => step(CLIPBOARD),
            NotMade::NotTaken => step(NOT_TAKEN),
            NotMade::Moved => step(MOVED),
            NotMade::ByPage => step(BY_PAGE),
        })
    }

    /// Makes an event. The inner error says why there is none, though the agent still may.
    fn make(&self, input: Input) -> Result<Result<(), NotMade>, Trouble> {
        self.may()?;
        let (tell, answered) = mpsc::channel();
        let made = Box::new(move |made| {
            let _ = tell.send(made);
        });
        let hold = Arc::clone(&self.hold);
        self.pages.input(self.view, input, hold, made);
        let made = self.answer(&answered, ANSWERS_WITHIN)?;
        if made.is_err() {
            // It may have ended between the question above and the event.
            return match self.hold.ended() {
                Some(why) => Err(why.into()),
                None => Ok(made),
            };
        }
        self.hold.wait(BETWEEN)?;
        Ok(made)
    }

    fn point(
        &self,
        what: &str,
        at: Option<&PageAt>,
        press: Option<u32>,
    ) -> Result<(f64, f64, Option<String>), Trouble> {
        let mut args = match at {
            None => json!({}),
            Some(PageAt::Control { control }) => json!({ "control": control }),
            Some(PageAt::Text { text }) => json!({ "text": text }),
            Some(PageAt::Point { x, y }) => json!({ "x": x, "y": y }),
        };
        args["press"] = json!(press);
        let found = self.ask(what, args)?;
        match (found["x"].as_f64(), found["y"].as_f64()) {
            (Some(x), Some(y)) => Ok((x, y, found["name"].as_str().map(str::to_owned))),
            _ => Err(step("the page couldn't be looked into")),
        }
    }

    /// Clicks, and gives the number of that click. The page may get it much later.
    fn click(&self, at: &PageAt) -> Result<u32, Trouble> {
        let press = press_number();
        let (x, y, name) = self.point("press", Some(at), Some(press))?;
        let name = name.as_deref();
        self.sign(Sign::Clicks { x, y, name });
        self.input(Input::Move { x, y })?;
        self.input(Input::Click { x, y })?;
        Ok(press)
    }

    /// Waits until a click has come through the page, so that it can't get into the next step. One
    /// that nobody hears of counts all the same: a page can keep it to itself, or be busy with it.
    fn landed(&self, press: u32) -> Result<(), Trouble> {
        let until = Instant::now() + LANDS_WITHIN;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let args = json!({ "press": press, "last": left.is_zero() });
            match self.ask_within("landed", args, left.max(LOOK_AGAIN)) {
                Ok(said) if said["yes"] != json!(true) => self.hold.wait(LOOK)?,
                Err(ended @ Trouble::Ended(_)) => return Err(ended),
                Ok(_) | Err(Trouble::Step(_)) => return Ok(()),
            }
        }
    }

    fn key(&self, key: &Key) -> Result<(), Trouble> {
        self.input(Input::KeyDown(key.clone()))?;
        match self.make(Input::KeyUp(key.clone()))? {
            // The key itself led there, such as Enter on a link. The new document gets nothing of it.
            Ok(()) | Err(NotMade::Replaced) => Ok(()),
            Err(_) => Err(step("this system takes no such event")),
        }
    }

    /// Finds the field with the cursor, and selects what is in it when it is to be cleared. After
    /// the click `press` it waits until that has landed and a field has the cursor. Where the click
    /// never lands, only the very field that was clicked will do.
    fn field(&self, clear: bool, press: Option<u32>) -> Result<Value, Trouble> {
        let until = Instant::now() + LANDS_WITHIN;
        loop {
            if press.is_some() {
                self.hold.wait(AFTER)?;
            }
            let last = Instant::now() >= until;
            let args = json!({ "clear": clear, "press": press, "last": last });
            let field = self.ask("writable", args)?;
            if field["replaced"] == json!(true) {
                return Err(step(REPLACED));
            }
            if field["waits"] != json!(true) {
                return Ok(field);
            }
        }
    }

    /// Writes a text into the field that was found, or without one takes away what is selected there.
    /// True when the page dealt with it itself.
    fn write(&self, text: &str) -> Result<bool, Trouble> {
        match self.make(Input::Text(text.to_owned()))? {
            Err(NotMade::ByPage) => Ok(true),
            made => self.told(made).map(|()| false),
        }
    }

    /// Tells who looks on what was written, unless it may be a secret. Before the pause after the step: with
    /// the next one it would be too late to be read.
    fn uncover(&self, text: &str) {
        if self.signs.is_none() {
            return;
        }
        // Whatever goes wrong here is no matter of the step, which is done: the text stays covered.
        let covers = self.ask("covers", json!({}));
        if covers.is_ok_and(|said| said["yes"] == json!(false)) {
            self.sign(Sign::NoSecret(text));
        }
    }

    /// Does one step. `waited` is how long the steps before it waited. True when it is done, but
    /// what came of it is by the page's own doing.
    pub fn act(&self, what: &PageStep, waited: &mut Duration) -> Result<bool, Trouble> {
        let mut by_page = false;
        if !matches!(what, PageStep::Wait { .. } | PageStep::Go { .. }) {
            // For each: the step before it may have led to another document.
            self.guard()?;
        }
        match what {
            PageStep::Click { at } => {
                let press = self.click(at)?;
                self.landed(press)?;
            }
            PageStep::Type { text, at, clear } => {
                let press = at.as_ref().map(|at| self.click(at)).transpose()?;
                let field = self.field(*clear, press)?;
                if !text.is_empty() || (*clear && field["empty"] == json!(false)) {
                    by_page = self.write(text)?;
                }
            }
            PageStep::Key { key } => {
                let key = key_for(key, self.commands).map_err(Trouble::Step)?;
                if let Some(why) = refused(&key) {
                    return Err(Trouble::Step(why));
                }
                self.ask("key", json!({ "opens": key.opens() }))?;
                self.key(&key)?;
            }
            PageStep::Scroll { dx, dy, at } => {
                let (x, y, _) = self.point("locate", at.as_ref(), None)?;
                self.input(Input::Move { x, y })?;
                let (dx, dy) = (*dx, *dy);
                self.input(Input::Scroll { x, y, dx, dy })?;
            }
            PageStep::Go { path } => self.go(path)?,
            PageStep::Choose { at, value } => {
                let mut args = match at {
                    PageAt::Control { control } => json!({ "control": control }),
                    PageAt::Text { text } => json!({ "text": text }),
                    PageAt::Point { .. } => {
                        return Err(step("choose needs a control's number or its name"))
                    }
                };
                args["value"] = json!(value);
                // By the clock that the page's `Date.now()` goes by.
                let until = (SystemTime::now() + CHOOSES_WITHIN).duration_since(UNIX_EPOCH);
                args["until"] = json!(until.map_or(0, |until| until.as_millis() as u64));
                self.ask("choose", args)?;
            }
            PageStep::Wait { ms, text } => self.wait(*ms, text.as_deref(), waited)?,
        }
        if let PageStep::Type { text, .. } | PageStep::Choose { value: text, .. } = what {
            self.uncover(text);
        }
        if !matches!(what, PageStep::Wait { .. }) {
            self.hold.wait(AFTER)?;
        }
        Ok(by_page)
    }

    fn go(&self, path: &str) -> Result<(), Trouble> {
        self.may()?;
        let went = self.pages.go(self.page.clone(), self.view, path.to_owned());
        let until = (Instant::now() + GOES_WITHIN).min(self.until);
        loop {
            match went.recv_timeout(LOOK) {
                Ok(how) => return how.map_err(Trouble::Step),
                Err(RecvTimeoutError::Disconnected) => self.hold.end(HoldEnd::PageGone),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Some(why) = self.hold.ended() {
                // A page that couldn't go there ends, and said why before.
                return match went.try_recv() {
                    Ok(Err(text)) => Err(Trouble::Step(text)),
                    _ => Err(why.into()),
                };
            }
            if Instant::now() >= until {
                // It could still arrive, in the middle of what the agent does next.
                self.hold.end(HoldEnd::PageGone);
                return Err(step(
                    "it hadn't finished loading in time, so the hidden page was ended",
                ));
            }
        }
    }

    fn wait(
        &self,
        ms: Option<u64>,
        text: Option<&str>,
        waited: &mut Duration,
    ) -> Result<(), Trouble> {
        let most = Duration::from_millis(PAGE_STEPS_WAIT_MAX_MS).saturating_sub(*waited);
        let time = ms.map_or(most, Duration::from_millis).min(most);
        let began = Instant::now();
        let done = loop {
            let Some(text) = text else {
                break self.hold.wait(time).map_err(Trouble::from);
            };
            if self.ask("says", json!({ "text": text }))?["yes"] == json!(true) {
                break Ok(());
            }
            let left = time.saturating_sub(began.elapsed());
            if left.is_zero() {
                break Err(step("the text it waited for didn't come"));
            }
            self.hold.wait(LOOK_AGAIN.min(left))?;
        };
        *waited += began.elapsed();
        done
    }
}

/// A key by the name a page's `KeyboardEvent.key` has: its character, and its place on the keyboard.
pub(super) const NAMED: [(&str, &str, u16); 14] = [
    ("Enter", "\r", 36),
    ("Tab", "\t", 48),
    ("Space", " ", 49),
    ("Backspace", "\u{7f}", 51),
    ("Escape", "\u{1b}", 53),
    ("Delete", "\u{f728}", 117),
    ("Home", "\u{f729}", 115),
    ("End", "\u{f72b}", 119),
    ("PageUp", "\u{f72c}", 116),
    ("PageDown", "\u{f72d}", 121),
    ("ArrowUp", "\u{f700}", 126),
    ("ArrowDown", "\u{f701}", 125),
    ("ArrowLeft", "\u{f702}", 123),
    ("ArrowRight", "\u{f703}", 124),
];

/// The places of the keys that write a character, plain and with Shift.
pub(super) const WRITTEN: [(char, char, u16); 47] = [
    ('a', 'A', 0),
    ('s', 'S', 1),
    ('d', 'D', 2),
    ('f', 'F', 3),
    ('h', 'H', 4),
    ('g', 'G', 5),
    ('z', 'Z', 6),
    ('x', 'X', 7),
    ('c', 'C', 8),
    ('v', 'V', 9),
    ('b', 'B', 11),
    ('q', 'Q', 12),
    ('w', 'W', 13),
    ('e', 'E', 14),
    ('r', 'R', 15),
    ('y', 'Y', 16),
    ('t', 'T', 17),
    ('1', '!', 18),
    ('2', '@', 19),
    ('3', '#', 20),
    ('4', '$', 21),
    ('6', '^', 22),
    ('5', '%', 23),
    ('=', '+', 24),
    ('9', '(', 25),
    ('7', '&', 26),
    ('-', '_', 27),
    ('8', '*', 28),
    ('0', ')', 29),
    (']', '}', 30),
    ('o', 'O', 31),
    ('u', 'U', 32),
    ('[', '{', 33),
    ('i', 'I', 34),
    ('p', 'P', 35),
    ('l', 'L', 37),
    ('j', 'J', 38),
    ('\'', '"', 39),
    ('k', 'K', 40),
    (';', ':', 41),
    ('\\', '|', 42),
    (',', '<', 43),
    ('/', '?', 44),
    ('n', 'N', 45),
    ('m', 'M', 46),
    ('.', '>', 47),
    ('`', '~', 50),
];

/// Reads a key such as `Enter`, `a`, `Shift+Tab` or `Control+Alt+ArrowLeft`. Command is Combine's
/// and the system's: a key with it would go past the page.
pub fn parse_key(text: &str) -> Result<Key, String> {
    let mut key = Key::default();
    let mut rest = text;
    while let Some((flag, after)) = rest.split_once('+').filter(|(_, after)| !after.is_empty()) {
        match flag {
            "Shift" => key.shift = true,
            "Control" => key.control = true,
            "Alt" => key.option = true,
            "Meta" => {
                return Err("keys with Meta (Command) are Combine's and the system's, so no page gets them from an agent".to_owned());
            }
            _ => break,
        }
        rest = after;
    }
    if let Some((_, characters, code)) = NAMED.iter().find(|(name, _, _)| *name == rest) {
        key.characters = (*characters).to_owned();
        key.plain = (*characters).to_owned();
        key.code = *code;
        return Ok(key);
    }
    let mut characters = rest.chars();
    let (Some(wanted), None) = (characters.next(), characters.next()) else {
        return Err(format!(
            "no key has the name {rest:?}. Use Enter, Tab, Space, Backspace, Delete, Escape, Home, End, PageUp, PageDown, an Arrow key or one character, with Shift+, Control+ or Alt+ before it"
        ));
    };
    let found = WRITTEN
        .iter()
        .find(|(plain, shifted, _)| *plain == wanted || *shifted == wanted);
    let Some((plain, shifted, code)) = found else {
        return Err(format!("{wanted:?} has no key of its own: use type"));
    };
    key.shift |= *shifted == wanted;
    let typed = if key.shift { *shifted } else { *plain };
    key.plain = typed.to_string();
    // As a keyboard gives it: a control character with Control.
    key.characters = match typed.to_ascii_lowercase() {
        letter @ 'a'..='z' if key.control => char::from(letter as u8 - b'a' + 1).to_string(),
        _ => typed.to_string(),
    };
    key.code = *code;
    Ok(key)
}

/// Whether a step's key may be told to who looks on: one that the page gets under a name and that writes no
/// character, whatever is held with it. What is no key at all may be a part of a secret too.
pub(super) fn is_open(key: &str) -> bool {
    parse_key(key)
        .is_ok_and(|key| key.plain != " " && NAMED.iter().any(|(_, _, code)| *code == key.code))
}

impl Key {
    /// Whether it opens the menu of a list that has the focus.
    fn opens(&self) -> bool {
        matches!(self.code, 36 | 49 | 125 | 126)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::needs::Need;
    use super::*;

    // Two apps started in the same second, or one after the other: neither starts where the
    // other does, so an old number is refused and names nothing else.
    #[test]
    fn each_app_starts_its_numbers_at_a_place_of_its_own() {
        // Two of eight are side by side once in 120,000 times, and never three times in a row.
        let apart = || {
            let mut starts: Vec<u32> = (0..8).map(|_| first_number()).collect();
            starts.sort_unstable();
            for start in &starts {
                assert_eq!(start % CONTROLS_MAX, 1);
                assert!(start.checked_add(1_000_000 * CONTROLS_MAX).is_some());
            }
            starts.windows(2).all(|two| two[1] - two[0] > CONTROLS_MAX)
        };
        assert!((0..3).any(|_| apart()));

        let read = numbers();
        assert!(numbers() >= read + CONTROLS_MAX);
    }

    #[test]
    fn keys_are_read_by_their_names() {
        let key = |text| parse_key(text).unwrap();
        assert_eq!(
            (key("Enter").characters.as_str(), key("Enter").code),
            ("\r", 36)
        );
        let tab = key("Shift+Tab");
        assert!(tab.shift && tab.code == 48);
        let select = key("Control+a");
        assert_eq!(
            (select.characters.as_str(), select.plain.as_str()),
            ("\u{1}", "a")
        );
        for both in ["A", "Shift+a", "Shift+A"] {
            let big = key(both);
            assert!(
                big.shift && big.characters == "A" && big.code == 0,
                "{both}"
            );
        }
        assert!(key("+").shift && key("+").code == 24);
        assert_eq!(key("Control+Alt++").code, 24);
        for bad in [
            "",
            "Meta+k",
            "Shift+Meta+k",
            "é",
            "Return",
            "ab",
            "Hyper+a",
            "Shift+",
        ] {
            assert!(parse_key(bad).is_err(), "{bad:?}");
        }
    }

    /// Combine's shortcuts, by the names a step gives them.
    const OURS: [&str; 4] = ["Meta+k", "Meta+,", "Shift+Meta+[", "Shift+Meta+]"];

    /// Presses `key` in a view with these `commands`, and gives what the engine was asked to make.
    fn pressed(key: &str, commands: CommandKeys) -> (Vec<Input>, Result<bool, Trouble>) {
        let made = Arc::new(Mutex::new(Vec::new()));
        let told = Arc::clone(&made);
        let held = Held {
            pages: PagesHandle::new(move |need| match need {
                Need::Script(_, _, _, answer) => answer(Some(r#"{"ok":{}}"#.to_owned())),
                Need::Input(_, input, _, made) => {
                    told.lock().unwrap().push(input);
                    made(Ok(()));
                }
                _ => {}
            }),
            page: super::super::testing::page("p"),
            view: ViewId(1),
            hold: Arc::new(Hold::default()),
            until: Instant::now() + Duration::from_secs(60),
            in_vain: Cell::default(),
            commands,
            signs: None,
        };
        let step = PageStep::Key {
            key: key.to_owned(),
        };
        let done = held.act(&step, &mut Duration::default());
        let made = made.lock().unwrap().clone();
        (made, done)
    }

    #[test]
    fn a_view_gets_no_command_key_unless_it_says_so() {
        assert_eq!(CommandKeys::default(), CommandKeys::Refused);
        for key in OURS.into_iter().chain(["Meta+c", "Meta+q", "Meta+Enter"]) {
            let (made, done) = pressed(key, CommandKeys::default());
            assert_eq!(made, [], "{key}");
            assert!(
                matches!(&done, Err(Trouble::Step(why)) if why.contains("Command")),
                "{key}: {done:?}"
            );
        }
        let (made, done) = pressed("k", CommandKeys::default());
        assert_eq!((made.len(), done), (2, Ok(false)));
    }

    /// Every key there is, with every other modifier: what is made is Combine's list, and no more.
    #[cfg(target_os = "macos")]
    #[test]
    fn combines_own_view_takes_its_shortcuts_and_no_other_command_key() {
        let written = WRITTEN.iter().map(|(plain, _, _)| plain.to_string());
        let named = NAMED.iter().map(|(name, _, _)| (*name).to_owned());
        let mut taken = Vec::new();
        for key in written.chain(named) {
            for others in 0..8 {
                let with = |bit: usize, name| if others & bit == 0 { "" } else { name };
                let (control, alt) = (with(1, "Control+"), with(2, "Alt+"));
                let name = format!("{control}{alt}{}Meta+{key}", with(4, "Shift+"));
                if let Ok(read) = key_for(&name, CommandKeys::OfCombine) {
                    assert!(read.with_command, "{name}");
                    taken.push(name);
                }
            }
        }
        taken.sort_unstable();
        let mut ours = OURS;
        ours.sort_unstable();
        assert_eq!(taken, ours);
        assert_eq!(taken.len(), super::super::mac::shortcuts().len());

        for odd in ["Meta+", "Meta+Meta+k", "xMeta+k", "Meta+K", "Hyper+Meta+k"] {
            assert!(key_for(odd, CommandKeys::OfCombine).is_err(), "{odd}");
        }
        assert_eq!(
            key_for("Meta+Shift+[", CommandKeys::OfCombine),
            key_for("Shift+Meta+[", CommandKeys::OfCombine)
        );
        assert_eq!(key_for("k", CommandKeys::OfCombine), parse_key("k"));

        let (made, done) = pressed("Meta+k", CommandKeys::OfCombine);
        let key = Key {
            characters: "k".to_owned(),
            plain: "k".to_owned(),
            code: 40,
            with_command: true,
            ..Key::default()
        };
        assert_eq!(made, [Input::KeyDown(key.clone()), Input::KeyUp(key)]);
        assert_eq!(done, Ok(false));
        let (made, done) = pressed("Meta+c", CommandKeys::OfCombine);
        assert_eq!(made, []);
        assert!(matches!(done, Err(Trouble::Step(why)) if why.contains("no shortcut")));
    }

    /// Does `steps` in a page whose engine makes everything it is asked for, and notes it. The user
    /// presses Stop while the engine is at the `stop`th.
    fn stopped_at(stop: usize, steps: &[PageStep]) -> (Vec<String>, Result<(), Trouble>) {
        let hold = Arc::new(Hold::default());
        let made = Arc::new(Mutex::new(Vec::new()));
        let engine = {
            let (made, held) = (Arc::clone(&made), Arc::clone(&hold));
            // As the engine has it: nothing is made for a hold that ended before.
            let may = move |hold: Option<&Arc<Hold>>, what: String| {
                let mut made = made.lock().unwrap();
                let may = hold.is_none_or(|hold| hold.ended().is_none());
                if may {
                    made.push(what);
                }
                if made.len() == stop {
                    held.end(HoldEnd::Stopped);
                }
                may
            };
            move |need| match need {
                Need::Script(_, Script::Guard(what), hold, answer) => {
                    let may = may(hold.as_ref(), format!("guard {what}"));
                    answer(may.then(|| "{}".to_owned()));
                }
                Need::Script(_, Script::Find(_) | Script::Change(_), hold, answer) => {
                    let may = may(hold.as_ref(), "find".to_owned());
                    let found = r#"{"ok":{"x":1.0,"y":2.0,"empty":true,"yes":true}}"#;
                    answer(may.then(|| found.to_owned()));
                }
                Need::Input(_, input, hold, made) => {
                    let may = may(Some(&hold), format!("{input:?}"));
                    made(may.then_some(()).ok_or(NotMade::No));
                }
                _ => {}
            }
        };
        let held = Held {
            pages: PagesHandle::new(engine),
            page: super::super::testing::page("p"),
            view: ViewId(1),
            hold,
            until: Instant::now() + Duration::from_secs(60),
            in_vain: Cell::default(),
            commands: CommandKeys::default(),
            signs: None,
        };
        let mut waited = Duration::ZERO;
        let mut steps = steps.iter();
        let done = steps.try_for_each(|step| held.act(step, &mut waited).map(drop));
        let made = made.lock().unwrap().clone();
        (made, done)
    }

    #[test]
    fn nothing_at_all_is_done_in_the_page_after_a_stop() {
        let at = PageAt::Point { x: 1, y: 2 };
        let steps = [
            PageStep::Click { at: at.clone() },
            PageStep::Type {
                text: "a".to_owned(),
                at: Some(at),
                clear: false,
            },
            PageStep::Key {
                key: "Enter".to_owned(),
            },
            PageStep::Choose {
                at: PageAt::Control { control: 1 },
                value: "b".to_owned(),
            },
        ];
        let (all, done) = stopped_at(usize::MAX, &steps);
        assert_eq!(done, Ok(()));
        assert!(all.len() > 12, "{all:?}");
        // A button that is pressed is let go in the same event.
        assert_eq!(all.iter().filter(|what| what.contains("Click")).count(), 2);
        for stop in 1..=all.len() {
            let (made, done) = stopped_at(stop, &steps);
            assert_eq!(made, all[..stop], "{stop}");
            assert_eq!(done, Err(Trouble::Ended(HoldEnd::Stopped)), "{stop}");
        }
    }

    #[test]
    fn a_page_that_isnt_guarded_gets_no_step() {
        let at = PageAt::Control { control: 1 };
        let text = "a".to_owned();
        let value = "b".to_owned();
        let steps = [
            PageStep::Click { at: at.clone() },
            PageStep::Type {
                text,
                at: None,
                clear: false,
            },
            PageStep::Key {
                key: "Enter".to_owned(),
            },
            PageStep::Scroll {
                dx: 0,
                dy: 9,
                at: None,
            },
            PageStep::Choose { at, value },
        ];
        for answered in [None, Some(unguarded()), Some("no".to_owned())] {
            for step in &steps {
                let asked = Arc::new(Mutex::new(0));
                let (told, says) = (Arc::clone(&asked), answered.clone());
                let held = Held {
                    pages: PagesHandle::new(move |need| match need {
                        Need::Script(_, Script::Guard(_), _, answer) => answer(says.clone()),
                        _ => *told.lock().unwrap() += 1,
                    }),
                    page: super::super::testing::page("p"),
                    view: ViewId(1),
                    hold: Arc::new(Hold::default()),
                    until: Instant::now() + Duration::from_secs(60),
                    in_vain: Cell::default(),
                    commands: CommandKeys::default(),
                    signs: None,
                };
                let done = held.act(step, &mut Duration::default());
                assert_eq!(done, Err(Trouble::Step(UNGUARDED.to_owned())), "{step:?}");
                assert_eq!(*asked.lock().unwrap(), 0, "{step:?}");
            }
        }
        assert!(guards(r#"{"on":true}"#));
        assert!(!guards(r#"{"on":false}"#) && !guards(""));
    }

    #[test]
    fn a_page_leaves_a_value_alone_before_the_app_gives_up_on_it() {
        assert!(CHOOSES_WITHIN < ANSWERS_WITHIN);
        let asked = Arc::new(Mutex::new(Value::Null));
        let told = Arc::clone(&asked);
        let held = Held {
            pages: PagesHandle::new(move |need| match need {
                Need::Script(_, Script::Change(call), _, answer) => {
                    *told.lock().unwrap() = serde_json::from_str(&call).unwrap();
                    answer(Some(r#"{"ok":{}}"#.to_owned()));
                }
                Need::Script(_, _, _, answer) => answer(Some("{}".to_owned())),
                _ => {}
            }),
            page: super::super::testing::page("p"),
            view: ViewId(1),
            hold: Arc::new(Hold::default()),
            until: Instant::now() + Duration::from_secs(60),
            in_vain: Cell::default(),
            commands: CommandKeys::default(),
            signs: None,
        };
        let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let before = now() + CHOOSES_WITHIN;
        let step = PageStep::Choose {
            at: PageAt::Text {
                text: "Size".to_owned(),
            },
            value: "b".to_owned(),
        };
        assert_eq!(held.act(&step, &mut Duration::default()), Ok(false));
        let after = now() + CHOOSES_WITHIN;
        let asked = asked.lock().unwrap();
        let until = u128::from(asked["until"].as_u64().unwrap());
        assert!((before.as_millis()..=after.as_millis()).contains(&until));
        assert_eq!(
            (&asked["text"], &asked["value"]),
            (&json!("Size"), &json!("b"))
        );
    }

    #[test]
    fn a_text_waits_for_its_click_and_not_for_ever() {
        let typed = |lands_at: Option<usize>, at: Option<PageAt>| {
            let written = Arc::new(Mutex::new(false));
            let (wrote, looks) = (Arc::clone(&written), Mutex::new(0));
            let held = Held {
                pages: PagesHandle::new(move |need| match need {
                    Need::Script(_, Script::Change(call), _, answer) => {
                        let call: Value = serde_json::from_str(&call).unwrap();
                        let mut looks = looks.lock().unwrap();
                        *looks += usize::from(call["what"] == json!("writable"));
                        let landed = lands_at.is_some_and(|at| *looks >= at);
                        answer(Some(match (call["what"].as_str(), landed) {
                            (Some("press"), _) => r#"{"ok":{"x":1.0,"y":2.0}}"#.to_owned(),
                            (_, true) => r#"{"ok":{"empty":true}}"#.to_owned(),
                            _ if !call["press"].is_null() && call["last"] == json!(false) => {
                                r#"{"ok":{"waits":true}}"#.to_owned()
                            }
                            _ => r#"{"error":"no field"}"#.to_owned(),
                        }));
                    }
                    Need::Script(_, _, _, answer) => answer(Some("{}".to_owned())),
                    Need::Input(_, input, _, made) => {
                        if matches!(input, Input::Text(_)) {
                            *wrote.lock().unwrap() = true;
                        }
                        made(Ok(()));
                    }
                    _ => {}
                }),
                page: super::super::testing::page("p"),
                view: ViewId(1),
                hold: Arc::new(Hold::default()),
                until: Instant::now() + Duration::from_secs(60),
                in_vain: Cell::default(),
                commands: CommandKeys::default(),
                signs: None,
            };
            let step = PageStep::Type {
                text: "a".to_owned(),
                at,
                clear: false,
            };
            let began = Instant::now();
            let done = held.act(&step, &mut Duration::default());
            let written = *written.lock().unwrap();
            (done, written, began.elapsed())
        };
        let at = || Some(PageAt::Control { control: 1 });
        let (done, written, _) = typed(Some(4), at());
        assert_eq!((done, written), (Ok(false), true));
        let no_field = Err(Trouble::Step("no field".to_owned()));
        let (done, written, took) = typed(None, at());
        assert_eq!((done, written), (no_field.clone(), false));
        assert!(took >= LANDS_WITHIN, "{took:?}");
        // Without a click there is nothing to wait for.
        let (done, written, took) = typed(None, None);
        assert_eq!((done, written), (no_field, false));
        assert!(took < LANDS_WITHIN, "{took:?}");
    }

    #[test]
    fn a_text_is_told_only_once_the_page_says_that_its_field_never_was_for_a_secret() {
        let told = |step: &PageStep, covers: &'static str| {
            let heard = Arc::new(Mutex::new(Vec::new()));
            let (hears, log) = (Arc::clone(&heard), Arc::clone(&heard));
            let held = Held {
                pages: PagesHandle::new(move |need| match need {
                    Need::Script(_, Script::Change(call), _, answer) => {
                        let call: Value = serde_json::from_str(&call).unwrap();
                        let covering = call["what"] == json!("covers");
                        let says = if covering {
                            covers
                        } else {
                            r#"{"ok":{"empty":true,"secret":false}}"#
                        };
                        answer(Some(says.to_owned()));
                    }
                    Need::Script(_, _, _, answer) => answer(Some("{}".to_owned())),
                    Need::Input(_, input, _, made) => {
                        log.lock().unwrap().push(format!("{input:?}"));
                        made(Ok(()));
                    }
                    _ => {}
                }),
                page: super::super::testing::page("p"),
                view: ViewId(1),
                hold: Arc::new(Hold::default()),
                until: Instant::now() + Duration::from_secs(60),
                in_vain: Cell::default(),
                commands: CommandKeys::default(),
                signs: Some(Box::new(move |sign| {
                    hears.lock().unwrap().push(format!("{sign:?}"));
                })),
            };
            assert_eq!(held.act(step, &mut Duration::default()), Ok(false));
            drop(held);
            Arc::into_inner(heard).unwrap().into_inner().unwrap()
        };
        let text = "a".to_owned();
        let typed = PageStep::Type {
            text,
            at: None,
            clear: false,
        };
        let at = PageAt::Control { control: 1 };
        let chosen = PageStep::Choose {
            at,
            value: "a".to_owned(),
        };
        // After the text is in, and not before.
        let (open, wrote) = ("NoSecret(\"a\")", "Text(\"a\")");
        assert_eq!(told(&typed, r#"{"ok":{"yes":false}}"#), [wrote, open]);
        assert_eq!(told(&chosen, r#"{"ok":{"yes":false}}"#), [open]);
        for covers in [r#"{"ok":{"yes":true}}"#, r#"{"error":"it is gone"}"#, "no"] {
            assert_eq!(told(&typed, covers), [wrote], "{covers}");
            assert!(told(&chosen, covers).is_empty(), "{covers}");
        }
    }

    #[test]
    fn a_page_that_hangs_in_a_click_is_waited_for_once() {
        let hangs = Arc::new(Mutex::new(false));
        let is_hung = Arc::clone(&hangs);
        // What it is asked is kept, as WebKit does.
        let kept = Mutex::new(Vec::new());
        let held = Held {
            pages: PagesHandle::new(move |need| match need {
                Need::Script(_, _, _, answer) if *is_hung.lock().unwrap() => {
                    kept.lock().unwrap().push(answer);
                }
                Need::Script(_, Script::Guard(_), _, answer) => answer(Some("{}".to_owned())),
                Need::Script(_, _, _, answer) => {
                    answer(Some(r#"{"ok":{"x":1.0,"y":2.0,"yes":true}}"#.to_owned()));
                }
                Need::Input(_, input, _, made) => {
                    *is_hung.lock().unwrap() |= matches!(input, Input::Click { .. });
                    made(Ok(()));
                }
                _ => {}
            }),
            page: super::super::testing::page("p"),
            view: ViewId(1),
            hold: Arc::new(Hold::default()),
            until: Instant::now() + Duration::from_secs(60),
            in_vain: Cell::default(),
            commands: CommandKeys::default(),
            signs: None,
        };
        let click = PageStep::Click {
            at: PageAt::Control { control: 1 },
        };
        let began = Instant::now();
        assert_eq!(held.act(&click, &mut Duration::default()), Ok(false));
        assert!(began.elapsed() < ANSWERS_WITHIN);
        let next = held.act(&click, &mut Duration::default());
        assert!(matches!(next, Err(Trouble::Step(why)) if why.contains("doesn't answer")));
        let took = began.elapsed();
        assert!(took >= ANSWERS_WITHIN, "{took:?}");
        assert!(took < ANSWERS_WITHIN + LANDS_WITHIN, "{took:?}");

        // Once it answers, it has the whole time again.
        *hangs.lock().unwrap() = false;
        held.in_vain.set(LANDS_WITHIN);
        assert_eq!(held.guard(), Ok(()));
        assert_eq!(held.in_vain.get(), Duration::ZERO);
    }

    #[test]
    fn a_page_that_is_never_there_is_given_up_with_the_step() {
        let hold = Arc::new(Hold::default());
        let waits = Mutex::new(Vec::new());
        let held = Held {
            pages: PagesHandle::new(move |need| {
                if let Need::Go(_, _, _, answer) = need {
                    waits.lock().unwrap().push(answer);
                }
            }),
            page: super::super::testing::page("p"),
            view: ViewId(1),
            hold: Arc::clone(&hold),
            until: Instant::now() + Duration::from_millis(100),
            in_vain: Cell::default(),
            commands: CommandKeys::default(),
            signs: None,
        };
        let path = "/slow".to_owned();
        let step = held.act(&PageStep::Go { path }, &mut Duration::default());
        assert!(matches!(step, Err(Trouble::Step(why)) if why.contains("in time")));
        assert_eq!(hold.ended(), Some(HoldEnd::PageGone));
    }

    #[test]
    fn every_place_is_one_key() {
        let mut places: Vec<u16> = WRITTEN.iter().map(|(_, _, code)| *code).collect();
        places.extend(NAMED.iter().map(|(_, _, code)| *code));
        places.sort_unstable();
        let all = places.len();
        places.dedup();
        assert_eq!(places.len(), all);
    }
}
