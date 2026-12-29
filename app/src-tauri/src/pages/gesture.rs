//! What counts as the user's input in a page (#554): a press of a button, its release, or a key. An
//! engine notes it here where the input arrives, on the thread the page's messages arrive on too,
//! and asks here what a message came just after. So a page can't make one up, whatever its script
//! says of its events.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use super::engine::{Gesture, ViewId, GESTURE};

struct Last {
    number: u64,
    at: Instant,
}

#[derive(Default)]
struct State {
    /// How many there were.
    count: u64,
    last: Option<Last>,
    /// The button that is down since it was pressed in this page, and the gesture that made.
    down: Option<(isize, u64)>,
    /// The key pressed last, by the time its event has.
    key: Option<f64>,
    /// How many documents were in the view.
    documents: u64,
}

impl State {
    fn start(&mut self, at: Instant) -> u64 {
        self.count += 1;
        let number = self.count;
        self.last = Some(Last { number, at });
        number
    }
}

/// The user's input in one view. Its clones are the same.
#[derive(Clone)]
pub struct Gestures {
    view: ViewId,
    state: Rc<RefCell<State>>,
}

impl Gestures {
    pub fn of(view: ViewId) -> Gestures {
        Gestures {
            view,
            state: Rc::default(),
        }
    }

    pub fn view(&self) -> ViewId {
        self.view
    }

    /// A button was pressed in the page. A press that only brings the window to the front is none.
    pub fn press(&self, button: isize) {
        let mut state = self.state.borrow_mut();
        let number = state.start(Instant::now());
        state.down = Some((button, number));
    }

    /// The user pressed a button or a key that isn't for this page: they went on to something else,
    /// and what they did here before counts no more.
    pub fn elsewhere(&self) {
        self.forget();
    }

    /// A button was let go, wherever that was. It belongs to its press, which counts from now on
    /// again.
    pub fn release(&self, button: isize) {
        self.release_at(button, Instant::now());
    }

    fn release_at(&self, button: isize, at: Instant) {
        let mut state = self.state.borrow_mut();
        if let Some((_, number)) = state.down.take_if(|(down, _)| *down == button) {
            // Unless a key was pressed meanwhile, which is newer.
            if state.count == number {
                state.last = Some(Last { number, at });
            }
        }
    }

    /// A key was pressed while the page has the keyboard. `time` is its event's own: one that comes
    /// again, since the page did nothing with it, has the same.
    pub fn key(&self, time: f64, held_down: bool) {
        let mut state = self.state.borrow_mut();
        if held_down || state.key.is_some_and(|last| time <= last) {
            return;
        }
        state.key = Some(time);
        state.start(Instant::now());
    }

    /// Input an agent made in a copy of its own, where it counts as the user's.
    pub fn made(&self) {
        self.state.borrow_mut().start(Instant::now());
    }

    /// What was done before counts no more, as when an agent has the page from now on.
    pub fn forget(&self) {
        let mut state = self.state.borrow_mut();
        (state.last, state.down) = (None, None);
    }

    /// Another document is in the view, of which what was done before doesn't count. Gives its number.
    pub fn another(&self) -> u64 {
        self.forget();
        let mut state = self.state.borrow_mut();
        state.documents += 1;
        state.documents
    }

    /// The number of the document in the view now.
    pub fn document(&self) -> u64 {
        self.state.borrow().documents
    }

    /// The gesture that what the page asks now comes just after.
    pub fn now(&self) -> Option<Gesture> {
        self.at(Instant::now())
    }

    fn at(&self, now: Instant) -> Option<Gesture> {
        let state = self.state.borrow();
        let last = state.last.as_ref()?;
        let fresh = now.saturating_duration_since(last.at) <= GESTURE;
        fresh.then_some(Gesture {
            number: last.number,
            view: self.view,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn number(gestures: &Gestures) -> Option<u64> {
        gestures.now().map(|gesture| gesture.number)
    }

    #[test]
    fn a_press_and_its_release_are_one_gesture_that_lasts_a_second() {
        let page = Gestures::of(ViewId(3));
        assert_eq!(page.now(), None);
        page.press(0);
        let pressed = page.now().expect("a gesture");
        assert_eq!((pressed.number, pressed.view), (1, ViewId(3)));
        let late = Instant::now() + GESTURE + Duration::from_millis(1);
        assert_eq!(page.at(late), None);
        // Held for longer than that, and let go, wherever.
        page.release_at(0, late);
        assert_eq!(page.at(late + GESTURE), Some(pressed));
        assert_eq!(page.at(late + GESTURE + Duration::from_millis(1)), None);
        // There is one release to a press.
        page.release_at(0, late + GESTURE * 2);
        assert_eq!(page.at(late + GESTURE * 2), None);
    }

    #[test]
    fn a_release_counts_only_for_the_same_button_pressed_in_this_page() {
        let page = Gestures::of(ViewId(1));
        page.release(0);
        assert_eq!(page.now(), None);
        let late = Instant::now() + GESTURE * 2;
        page.press(0);
        page.release_at(1, late);
        assert_eq!(page.at(late), None);
        // Pressed again somewhere else: the release is of that press.
        page.elsewhere();
        page.release_at(0, late);
        assert_eq!(page.at(late), None);
    }

    #[test]
    fn what_the_user_does_elsewhere_ends_it() {
        let page = Gestures::of(ViewId(1));
        page.press(0);
        page.release(0);
        assert!(page.now().is_some());
        page.elsewhere();
        assert_eq!(page.now(), None);
        page.key(1.0, false);
        assert!(page.now().is_some());
        page.elsewhere();
        assert_eq!(page.now(), None);
    }

    #[test]
    fn a_key_counts_once() {
        let page = Gestures::of(ViewId(1));
        page.key(5.0, false);
        assert_eq!(number(&page), Some(1));
        page.key(5.5, false);
        assert_eq!(number(&page), Some(2));
        for (time, held_down) in [(5.0, false), (5.5, false), (6.0, true)] {
            page.key(time, held_down);
            assert_eq!(number(&page), Some(2), "{time}");
        }
        // A button let go after it makes it no newer.
        page.press(0);
        page.key(7.0, false);
        let late = Instant::now() + GESTURE * 2;
        page.release_at(0, late);
        assert_eq!(page.at(late), None);
        assert_eq!(number(&page), Some(4));
    }

    #[test]
    fn nothing_from_before_an_agent_or_another_document_counts() {
        let page = Gestures::of(ViewId(1));
        page.press(0);
        assert_eq!((page.another(), page.document()), (1, 1));
        assert_eq!(page.now(), None);
        page.release(0);
        assert_eq!(page.now(), None);
        // The user's own press after that does, and an agent's in its copy.
        page.press(0);
        assert_eq!(number(&page), Some(2));
        page.forget();
        page.key(1.0, false);
        page.forget();
        // The key that WebKit sends again is still the one from before.
        page.key(1.0, false);
        assert_eq!(page.now(), None);
        page.made();
        assert_eq!(number(&page), Some(4));
    }
}
