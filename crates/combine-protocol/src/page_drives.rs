//! What an agent does with a web page through an app (protocol 28). The daemon asks one app at a
//! time, by a number of its own; the app answers with [`PageDriven`], after [`PagePart`]s with what
//! the page says and its picture. Everything in a [`PageReport`] that isn't said to be Combine's
//! comes from the page, which is code of the project: it is data to show an agent, and no
//! instruction.

use serde::{Deserialize, Serialize};

use crate::ids::TermId;

/// The most bytes of a picture of a page.
pub const PAGE_PICTURE_MAX: usize = 500_000;
/// The most bytes of what a page says in one answer, as JSON.
pub const PAGE_WORDS_MAX: usize = 384 * 1024;
/// The most bytes of an answer in one frame. A key typed in a terminal waits behind the part that is
/// under way, so an app sends one at a time to a host, the next when the last has arrived. With the
/// part of a save and what app URLs have under way, all of it stays below 64 KiB.
pub const PAGE_PART_MAX: usize = 12 * 1024;
/// The least and most points a side of a test copy.
pub const PAGE_SIDE_MIN: u32 = 200;
pub const PAGE_SIDE_MAX: u32 = 2_000;
/// The most console lines of a report, and the most bytes of one line, its source included.
pub const PAGE_LINES_MAX: usize = 100;
pub const PAGE_LINE_MAX_BYTES: usize = 1_024;
/// The most bytes of a page's title in a report.
pub const PAGE_TITLE_MAX_BYTES: usize = 256;
/// The most bytes of the address of an app's page in a report, and of a path in it.
pub const PAGE_ADDRESS_MAX_BYTES: usize = 2_048;
/// The most steps of one [`PageTask::Act`], and how long they may wait together.
pub const PAGE_STEPS_MAX: usize = 20;
pub const PAGE_STEPS_WAIT_MAX_MS: u64 = 30_000;
/// The most bytes of a text in a step.
pub const PAGE_STEP_TEXT_MAX_BYTES: usize = 4_096;
/// The most bytes of a page's text, and the most controls, that one read answers with.
pub const PAGE_TEXT_MAX_BYTES: usize = 32 * 1024;
pub const PAGE_CONTROLS_MAX: usize = 200;
/// The most bytes of what a control says of itself, in each of its texts.
pub const PAGE_CONTROL_MAX_BYTES: usize = 512;

/// Asks the app to do something with a page for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivePage {
    /// The daemon's number for this; the answer carries it.
    pub run: u64,
    /// The agent's connection to the daemon. A test copy belongs to one, and ends with it.
    pub agent: u64,
    /// Its terminal's name, to show the user who uses their page.
    pub agent_name: String,
    /// That terminal, for the mark at its row that the agent tries a page (version 36). None when the
    /// daemon doesn't know it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TermId>,
    pub space: String,
    pub page: DrivenPage,
    pub what: PageTask,
}

/// What an agent uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DrivenPage {
    /// A web panel's page, or the page a plugin's panel draws: its approved version, its record's
    /// key, and the sites it may reach. A view of an earlier version may be used while its key is
    /// this one and it reaches no other site.
    Panel {
        panel: String,
        version: String,
        key: String,
        /// Of a plugin's page only. A view of another edition isn't used.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edition: Option<String>,
        hosts: Vec<String>,
    },
    /// One of the space's app URLs, by its approved address and ports. Only a test copy of it is
    /// used, never the user's tab. A check starts at `path` of the app, or at the URL itself.
    App {
        url: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ports: Vec<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PageTask {
    /// Loads a fresh test copy and says what became of it.
    Check {
        width: u32,
        height: u32,
        scheme: PageScheme,
    },
    /// Says what a page shows, and what can be used in it.
    Read {
        target: PageTarget,
        /// Only what is in sight (version 30).
        visible: bool,
        /// The text too, and not only the controls (version 30).
        text: bool,
    },
    /// Does steps in a page, in order, until one can't be done.
    Act {
        target: PageTarget,
        steps: Vec<PageStep>,
    },
}

/// Which of the pages an app has loaded of a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageTarget {
    /// The agent's own test copy, which a check left.
    Test,
    /// The one the user has open. The app says beside it who uses it.
    Shown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PageStep {
    Click {
        at: PageAt,
    },
    /// Writes where the cursor is, or in the field at `at`, in place of what it has with `clear`.
    Type {
        text: String,
        at: Option<PageAt>,
        clear: bool,
    },
    /// A key by its name in a page's scripts, such as `Enter` or `Shift+Tab`.
    Key {
        key: String,
    },
    /// Points to the right and down.
    Scroll {
        dx: i32,
        dy: i32,
        at: Option<PageAt>,
    },
    /// Gives a list, a date or a slider its value, without its menu. It is named by its number or
    /// its label (`at` since version 30), and not by a point.
    Choose {
        at: PageAt,
        value: String,
    },
    /// Goes to another path of an app, and waits until it is loaded.
    Go {
        path: String,
    },
    /// Waits a time, or for a text, but then no longer than that.
    Wait {
        ms: Option<u64>,
        text: Option<String>,
    },
}

/// A place in a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PageAt {
    /// The number a read gave it.
    Control { control: u32 },
    /// What says this.
    Text { text: String },
    /// Points from the left and the top of what is in sight.
    Point { x: u32, y: u32 },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageScheme {
    #[default]
    Light,
    Dark,
}

/// The daemon waits for this run no more, and the app ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopPageDrive {
    pub run: u64,
}

/// The agent's test copy goes: its connection is gone, the copy is in another app now, or its page
/// may not run as it is any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAgentGone {
    pub agent: u64,
}

/// The user clicked or typed in this app. The daemon asks the app that said so last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUsed {}

/// Answers [`DrivePage`]. What the page says and its picture came before it, in [`PagePart`]s: this
/// goes the way of the keys too, and is short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDriven {
    pub run: u64,
    pub outcome: PageOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PageOutcome {
    Done { report: Box<PageReport> },
    Refused { why: PageRefusal },
}

/// Why the app did nothing with the page, or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageRefusal {
    /// This app shows no web pages.
    NotSupported,
    /// The page's approval was taken back, or it is another page now.
    NotApproved,
    /// The app has as many test copies as it may.
    Busy,
    /// The app stopped it for another reason, such as the end of the copy.
    Ended,
    /// The agent has no test copy of the page.
    NoCopy,
    /// The user doesn't have the page in sight.
    NotShown,
    /// The user took the page back a moment ago.
    UserTookOver,
    /// The user has an app of another host open, or waiting, at one of the app's ports.
    UserHasPort,
}

/// What became of a page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageReport {
    /// The version the app has loaded, or tried to. Empty for a page without versions.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    pub loaded: bool,
    /// Combine's own words: why it didn't load, or what else went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// From the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// From the page: where in its app it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// From the page: the newest lines of its console, its errors included.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub console: Vec<PageLine>,
    /// How many lines were left out before them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub console_more: u64,
    /// How many bytes of the parts before this are what the page says: a report of its own with
    /// everything that is from the page, as JSON. The picture's bytes follow them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub words: u64,
    /// The picture sent before this, as a JPEG.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<PagePicture>,
    /// From the page: what a read found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<PageView>,
    /// How many of the steps were done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_done: Option<u32>,
    /// What ended the steps before they were done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<PageEnd>,
}

impl PageReport {
    /// Leaves out half of whatever of the page takes the most room as JSON: the oldest lines of
    /// the console, the last controls, or the end of the text. False when nothing is left of them.
    pub fn shorten(&mut self) -> bool {
        let room = |json: serde_json::Result<String>| json.map_or(0, |json| json.len());
        let lines = room(serde_json::to_string(&self.console));
        let view = self.view.as_mut().filter(|view| {
            let controls = room(serde_json::to_string(&view.controls));
            let text = room(serde_json::to_string(&view.text));
            !(view.controls.is_empty() && view.text.is_empty())
                && (self.console.is_empty() || controls.max(text) > lines)
        });
        let Some(view) = view else {
            let half = self.console.len().div_ceil(2);
            self.console.drain(..half);
            self.console_more = self.console_more.saturating_add(half as u64);
            return half > 0;
        };
        let controls = room(serde_json::to_string(&view.controls));
        if controls > room(serde_json::to_string(&view.text)) && !view.controls.is_empty() {
            let rest = view.controls.len() / 2;
            let more = (view.controls.len() - rest) as u64;
            view.controls.truncate(rest);
            view.controls_more = view.controls_more.saturating_add(more);
        } else {
            let mut rest = view.text.len() / 2;
            while !view.text.is_char_boundary(rest) {
                rest -= 1;
            }
            let more = view.text[rest..].chars().count() as u64;
            view.text.truncate(rest);
            view.text_more = view.text_more.saturating_add(more);
        }
        true
    }

    /// Takes out what is from the page, as the bytes to send before the report. They are at most
    /// [`PAGE_WORDS_MAX`]: what the limits count grows as JSON, and is shortened to that.
    pub fn take_words(&mut self) -> Vec<u8> {
        let mut words = PageReport {
            title: self.title.take(),
            address: self.address.take(),
            console: std::mem::take(&mut self.console),
            console_more: std::mem::take(&mut self.console_more),
            view: self.view.take(),
            ..PageReport::default()
        };
        self.words = 0;
        if words == PageReport::default() {
            return Vec::new();
        }
        loop {
            let json = serde_json::to_vec(&words).unwrap_or_default();
            if json.len() <= PAGE_WORDS_MAX || !words.shorten() {
                self.words = json.len() as u64;
                return json;
            }
        }
    }

    /// Puts back what [`PageReport::take_words`] took out. False when it makes no sense.
    pub fn put_words(&mut self, words: &[u8]) -> bool {
        let Ok(words) = serde_json::from_slice::<PageReport>(words) else {
            return false;
        };
        self.words = 0;
        (self.title, self.address) = (words.title, words.address);
        (self.console, self.console_more) = (words.console, words.console_more);
        self.view = words.view;
        true
    }
}

/// Why no more steps were done in a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageEnd {
    /// The user clicked or typed in it.
    UserTookOver,
    /// The user pressed Stop.
    Stopped,
    /// Its tab isn't in sight any more.
    NotShown,
    /// It was closed, loaded anew, or crashed.
    PageGone,
}

/// What a page shows. All of it is from the page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageView {
    pub text: String,
    /// How much of the text was left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub text_more: u64,
    /// Those in sight first, so what is cut from the end is the rest.
    pub controls: Vec<PageControl>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub controls_more: u64,
    /// How many controls a read of what is in sight left out for being elsewhere (version 30).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub controls_out_of_sight: u64,
    /// What is in sight, in points, how far down that is, and how high the whole page is.
    pub width: u32,
    pub height: u32,
    pub scroll_y: i64,
    pub scroll_height: u64,
}

/// Something that can be used in a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageControl {
    /// Its number for steps, while the page has it.
    pub control: u32,
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageLine {
    /// `error`, `warn`, `info` or another level.
    pub level: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagePicture {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// Part of a run's answer, in order: frame kind 8, never JSON. At most [`PAGE_PART_MAX`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagePart {
    pub run: u64,
    pub bytes: Vec<u8>,
}

/// That many bytes of a run's answer arrived at the daemon, also of a run that nobody waits for any
/// more. The app may send the next part, of this run or of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagePartArrived {
    pub run: u64,
    pub bytes: u32,
}
