//! An agent's step belongs to the document that was in the view as it began. What the step found
//! there says nothing of a later one, so nothing is done in that.

use std::cell::Cell;
use std::rc::Rc;

use objc2::MainThreadMarker;
use objc2_web_kit::WKWebView;

use super::super::engine::{Input, InputMade, NotMade, Script, ScriptAnswer};
use super::super::gesture::Gestures;
use super::super::steps;
use super::{input, scripts};

/// The document that a view's last step began in. Its clones are the same.
#[derive(Clone)]
pub struct Fence {
    /// Counts the view's documents.
    gestures: Gestures,
    guarded: Rc<Cell<Option<u64>>>,
}

impl Fence {
    pub fn of(gestures: Gestures) -> Fence {
        Fence {
            gestures,
            guarded: Rc::default(),
        }
    }

    fn is_same(&self) -> bool {
        self.guarded.get() == Some(self.gestures.document())
    }

    /// Runs a script of ours in `web`. A step begins as the page is guarded.
    pub fn script(
        &self,
        web: &WKWebView,
        script: &Script,
        answer: ScriptAnswer,
        mtm: MainThreadMarker,
    ) {
        match script {
            Script::Guard(call) if steps::guards(call) => {
                self.guarded.set(Some(self.gestures.document()));
            }
            Script::Change(_) if !self.is_same() => return answer(Some(steps::replaced())),
            _ => {}
        }
        scripts::run(web, script, answer, mtm);
    }

    /// Makes an event in `web`. In `copy`, if it is one, that counts as the user's.
    pub fn input(&self, web: &WKWebView, input: &Input, copy: Option<&Gestures>, made: InputMade) {
        if self.is_same() {
            input::make(web, input, copy, made);
        } else {
            made(Err(NotMade::Replaced));
        }
    }
}
