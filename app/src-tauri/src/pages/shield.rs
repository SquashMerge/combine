//! Keeps the user's clipboard from a page while an agent uses it, where an agent's keys and clicks
//! would let the page read it or write to it. The script (`shield.js`) is in every frame. Here is
//! what the app knows of each: which was told that it may let go, and hasn't said since that it is
//! on again. Nothing is counted, so a frame that was never told so can't be missing.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The script, for the start of every document in every frame, in the world of `steps.rs`.
pub const SCRIPT: &str = include_str!("shield.js");
/// The name of the message handler it speaks to.
pub const HANDLER: &str = "combineShield";
/// More than any message of the script has, in UTF-16 units.
pub const MESSAGE_MAX: usize = 200;

/// What the script in one document says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Said {
    /// The document, by a number it drew.
    id: String,
    /// Whether it is the page's own document, and not a frame's.
    main: bool,
    /// Whether the page's own document can look into it: what an agent does may reach in there.
    #[serde(default)]
    near: bool,
    #[serde(default)]
    on: bool,
    /// It goes, and is on from then on.
    #[serde(default)]
    gone: bool,
}

pub fn said(message: &str) -> Option<Said> {
    serde_json::from_str(message).ok()
}

/// What a frame that asked is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Be {
    On,
    Off,
}

impl Be {
    pub fn text(self) -> &'static str {
        match self {
            Be::On => "on",
            Be::Off => "off",
        }
    }
}

struct Frame<R> {
    /// As it last said. One that was told "off" counts as off from then on.
    on: bool,
    /// Its question, while that waits for a change.
    asks: Option<R>,
}

/// The documents of one view. `R` is the engine's way to answer one of their questions.
pub struct Frames<R> {
    all: BTreeMap<String, Frame<R>>,
    main: Option<String>,
    /// Whether an agent uses the page.
    held: bool,
    /// A copy is an agent's from start to end.
    copy: bool,
}

/// The questions to answer now, and with what.
pub type Answers<R> = Vec<(R, Be)>;

impl<R> Frames<R> {
    pub fn new(copy: bool) -> Frames<R> {
        Frames {
            all: BTreeMap::new(),
            main: None,
            held: false,
            copy,
        }
    }

    fn wanted(&self) -> Be {
        if self.held || self.copy {
            Be::On
        } else {
            Be::Off
        }
    }

    /// Whether a document that an agent's step may reach into speaks for the first time.
    pub fn is_new(&self, said: &Said) -> bool {
        said.near && !said.gone && !self.all.contains_key(&said.id)
    }

    /// Hears a document. `asks` is the way to answer it.
    pub fn hear(&mut self, said: Said, asks: R) -> Answers<R> {
        if said.gone {
            self.all.remove(&said.id);
            if self.main.as_ref() == Some(&said.id) {
                self.main = None;
            }
            return Vec::new();
        }
        if said.main && self.main.as_ref() != Some(&said.id) {
            // The frames of the one before went with it.
            self.all.clear();
            self.main = Some(said.id.clone());
        }
        let wanted = self.wanted();
        let mut frame = Frame {
            on: said.on,
            asks: None,
        };
        let mut answers = Vec::new();
        if said.on == (wanted == Be::On) {
            frame.asks = Some(asks);
        } else {
            frame.on = false;
            answers.push((asks, wanted));
        }
        self.all.insert(said.id, frame);
        answers
    }

    /// An agent uses the page from now on, or none does any more.
    pub fn hold(&mut self, held: bool) -> Answers<R> {
        self.held = held;
        let wanted = self.wanted();
        let other = |frame: &&mut Frame<R>| frame.on != (wanted == Be::On);
        let waiting = self.all.values_mut().filter(other).filter_map(|frame| {
            let asks = frame.asks.take()?;
            frame.on = false;
            Some((asks, wanted))
        });
        waiting.collect()
    }

    /// The page got another document. What the ones before said is over.
    pub fn renewed(&mut self) {
        self.all.clear();
        self.main = None;
    }

    /// Whether the clipboard is safe from the page: its document is on, and so is every frame.
    pub fn is_safe(&self) -> bool {
        self.main.is_some() && self.wanted() == Be::On && self.all.values().all(|frame| frame.on)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(id: &str, on: bool) -> Said {
        Said {
            id: id.to_owned(),
            main: id.starts_with("main"),
            near: false,
            on,
            gone: false,
        }
    }

    fn gone(id: &str) -> Said {
        Said {
            gone: true,
            ..say(id, false)
        }
    }

    #[test]
    fn a_frame_is_let_go_and_taken_back() {
        let mut frames = Frames::new(false);
        assert_eq!(frames.hear(say("main", true), 1), [(1, Be::Off)]);
        // It is off, and its question stays open until an agent comes.
        assert_eq!(frames.hear(say("main", false), 2), []);
        assert_eq!(frames.hear(say("a", true), 3), [(3, Be::Off)]);
        assert!(!frames.is_safe());
        assert_eq!(frames.hold(true), [(2, Be::On)]);
        assert!(!frames.is_safe(), "nobody said so yet");
        assert_eq!(frames.hear(say("main", true), 4), []);
        // This one heard "off" just before.
        assert!(!frames.is_safe(), "a frame may be off");
        assert_eq!(frames.hear(say("a", false), 5), [(5, Be::On)]);
        assert_eq!(frames.hear(say("a", true), 6), []);
        assert!(frames.is_safe());
        // One that comes meanwhile is never let go.
        assert_eq!(frames.hear(say("b", true), 7), []);
        assert!(frames.is_safe());
        let mut let_go = frames.hold(false);
        let_go.sort_by_key(|(asks, _)| *asks);
        assert_eq!(let_go, [(4, Be::Off), (6, Be::Off), (7, Be::Off)]);
        assert!(!frames.is_safe());
    }

    #[test]
    fn a_hold_that_ends_before_a_frame_said_it_is_on_lets_it_go_again() {
        let mut frames = Frames::new(false);
        frames.hear(say("main", true), 1);
        frames.hear(say("main", false), 2);
        assert_eq!(frames.hold(true), [(2, Be::On)]);
        assert_eq!(frames.hold(false), []);
        assert_eq!(frames.hear(say("main", true), 3), [(3, Be::Off)]);
        // And the other way round.
        assert_eq!(frames.hold(true), []);
        assert_eq!(frames.hear(say("main", false), 4), [(4, Be::On)]);
        assert!(!frames.is_safe());
        frames.hear(say("main", true), 5);
        assert!(frames.is_safe());
    }

    #[test]
    fn a_frame_that_is_gone_holds_nothing_up() {
        let mut frames = Frames::new(false);
        frames.hear(say("main", true), 1);
        frames.hear(say("main", false), 2);
        frames.hear(say("a", true), 3);
        frames.hold(true);
        frames.hear(say("main", true), 4);
        assert!(!frames.is_safe());
        assert_eq!(frames.hear(gone("a"), 5), []);
        assert!(frames.is_safe());
        // Without a document of its own the page isn't safe, whatever its frames say.
        frames.hear(say("b", true), 6);
        frames.hear(gone("main"), 7);
        assert!(!frames.is_safe());
        frames.hear(say("main 2", true), 8);
        assert!(frames.is_safe());
        frames.renewed();
        assert!(!frames.is_safe());
    }

    #[test]
    fn a_frame_in_reach_is_new_once() {
        let near = |id: &str, on: bool| Said {
            near: true,
            ..say(id, on)
        };
        let mut frames = Frames::new(false);
        frames.hear(say("main", true), 1);
        assert!(frames.is_new(&near("a", true)));
        frames.hear(near("a", true), 2);
        assert!(!frames.is_new(&near("a", false)));
        assert!(frames.is_new(&near("b", true)), "it took a's place");
        // Another site's frame is out of reach, and one that goes isn't new.
        assert!(!frames.is_new(&say("c", true)));
        let goes = Said {
            gone: true,
            ..near("d", true)
        };
        assert!(!frames.is_new(&goes));
    }

    #[test]
    fn another_document_takes_the_frames_of_the_last_along() {
        let mut frames = Frames::new(false);
        frames.hear(say("main", true), 1);
        frames.hear(say("a", true), 2);
        frames.hold(true);
        // Neither of the two said goodbye.
        assert_eq!(frames.hear(say("main 2", true), 3), []);
        assert!(frames.is_safe());
    }

    #[test]
    fn a_copy_is_never_let_go() {
        let mut frames = Frames::new(true);
        assert_eq!(frames.hear(say("main", true), 1), []);
        assert!(frames.is_safe());
        assert_eq!(frames.hold(true), []);
        assert_eq!(frames.hold(false), []);
        assert!(frames.is_safe());
    }

    #[test]
    fn only_the_scripts_own_words_are_read() {
        let text = r#"{"id":"1-2","main":true,"on":true}"#;
        assert!(said(text).is_some_and(|said| said.main && said.on && !said.gone));
        let text = r#"{"id":"1-2","main":false,"near":true,"gone":true}"#;
        assert!(said(text).is_some_and(|said| said.gone && said.near && !said.on));
        for text in ["", "{}", "[]", r#"{"id":1,"main":true}"#] {
            assert_eq!(said(text), None, "{text}");
        }
    }
}
