//! Who has the keyboard. WebKitGTK gives it to a view only for a press, never for a page's
//! `focus()`. What is left to do here: a page gives it back when it is hidden or ends, and with
//! Escape when it has no use for that key; Combine's own shortcuts work while a page has it; and Tab
//! never leads from one view to another.
//!
//! It looks at the keys of Combine's window only, and only while a page is open or a key
//! is still held from then.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gdk::{keys, EventKey, EventType, ModifierType};
use gtk::gio::Cancellable;
use gtk::glib::object::ObjectType;
use gtk::glib::translate::{from_glib_none, ToGlibPtr};
use gtk::glib::{self, Propagation, SignalHandlerId, WeakRef};
use gtk::prelude::*;
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::gesture::Gestures;
use super::super::hold::{Hold, HoldEnd};
use super::super::service::EngineReports;
use super::border::caught;
use super::clipboard::Shield;
use super::input::is_making;

/// A shortcut of Combine's (`app/web/src/shell/useGlobalShortcut.ts`), always with Control: the
/// character, the key's place on the keyboard where that counts too, and whether Shift is part of
/// it.
struct Shortcut {
    key: &'static str,
    code: Option<u16>,
    shift: bool,
    /// The key counts by its place alone.
    by_place: bool,
}

const SHORTCUTS: [Shortcut; 4] = [
    Shortcut {
        key: "k",
        code: Some(45),
        shift: false,
        by_place: false,
    },
    Shortcut {
        key: ",",
        code: None,
        shift: false,
        by_place: false,
    },
    Shortcut {
        key: "BracketLeft",
        code: Some(34),
        shift: true,
        by_place: true,
    },
    Shortcut {
        key: "BracketRight",
        code: Some(35),
        shift: true,
        by_place: true,
    },
];

/// The shortcuts, as the webview's own test reads them.
#[cfg(test)]
pub fn shortcuts() -> Vec<(&'static str, bool)> {
    SHORTCUTS.iter().map(|one| (one.key, one.shift)).collect()
}

pub fn is_shortcut(typed: Option<char>, code: u16, held: ModifierType) -> bool {
    let shift = held.contains(ModifierType::SHIFT_MASK);
    if held - ModifierType::SHIFT_MASK != ModifierType::CONTROL_MASK {
        return false;
    }
    let typed = typed.map(|typed| typed.to_lowercase().to_string());
    SHORTCUTS.iter().any(|one| {
        let by_key = !one.by_place && typed.as_deref() == Some(one.key);
        one.shift == shift && (by_key || one.code == Some(code))
    })
}

/// How often it is told that the user scrolls over a page: every turn of a wheel is many events.
const SCROLL_EVERY: Duration = Duration::from_millis(500);

/// Leaves the focus of Combine's page where a key types nothing: at a tab, or nowhere.
const REST: &str = "{
  const at = document.activeElement;
  if (at !== null && at.getAttribute('role') !== 'tab') at.blur();
}";

/// A widget's address in memory. Compared, never read through.
fn address(widget: &impl IsA<gtk::Widget>) -> usize {
    widget.upcast_ref::<gtk::Widget>().as_ptr() as usize
}

/// The time of a key for [`Gestures::key`]. Its event's own may be the same for all of a held key's,
/// and comes from the clock of whatever keyboard sent it. A key that comes again is known before.
fn now() -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let now = glib::monotonic_time() as f64;
    now
}

/// Whether a key does nothing by itself, such as Shift: X11's `IsModifierKey`. GDK says it of the
/// event too, but its Rust binding reads that from the wrong place.
fn only_changes_others(keyval: u32) -> bool {
    matches!(keyval, 0xffe1..=0xffee | 0xfe01..=0xfe13 | 0xff7e | 0xff7f)
}

fn button(number: u32) -> isize {
    isize::try_from(number).unwrap_or(0)
}

/// A page as the keyboard knows it.
pub struct Page {
    /// Its view, which isn't kept alive here.
    at: usize,
    view: WeakRef<WebView>,
    id: ViewId,
    reports: EngineReports,
    shield: Rc<Shield>,
    /// What the page may take for the user's input.
    gestures: Gestures,
    /// The agent that uses it.
    hold: RefCell<Option<Arc<Hold>>>,
    /// When the user last used it.
    used: Cell<Option<Instant>>,
    /// When they last clicked or typed in it.
    user_in: Cell<Option<Instant>>,
    /// When it was last told that they scroll over it.
    scrolled: Cell<Option<Instant>>,
}

impl Page {
    pub fn new(
        web: &WebView,
        gestures: Gestures,
        shield: Rc<Shield>,
        reports: EngineReports,
    ) -> Page {
        Page {
            at: address(web),
            view: web.downgrade(),
            id: gestures.view(),
            reports,
            shield,
            gestures,
            hold: RefCell::default(),
            used: Cell::default(),
            user_in: Cell::default(),
            scrolled: Cell::default(),
        }
    }

    /// The user is in the page now. The clipboard is theirs there again before the page hears of
    /// what they do, which may be to paste.
    fn taken_over(&self) {
        self.is_used();
        self.user_in.set(Some(Instant::now()));
        if let Some(hold) = &*self.hold.borrow() {
            hold.end(HoldEnd::UserTookOver);
        }
        self.shield.release();
        // Also between an agent's calls.
        self.say(ViewEvent::UserIn);
    }

    fn say(&self, event: ViewEvent) {
        self.reports.send(EngineEvent::View(self.id, event));
    }

    fn is_used(&self) {
        self.used.set(Some(Instant::now()));
    }
}

/// In the place of a view's address.
const NOBODY: usize = 0;

/// The keyboard of one window.
pub struct Keyboard {
    window: gtk::Window,
    /// The view of Combine's own page.
    app: WebView,
    pages: RefCell<Vec<Rc<Page>>>,
    /// What it hears of the window by, while a page is open.
    listens: RefCell<Vec<SignalHandlerId>>,
    /// The widget that has it, whether the window is in front or not.
    holder: Cell<usize>,
    /// How often it has moved, or the window lost it.
    stretch: Cell<u64>,
    /// The keys the user holds down, each with the view it was pressed in.
    held: RefCell<BTreeMap<u16, usize>>,
    given: RefCell<Given>,
    /// The views that may still wait for a key which came back and wasn't known any more.
    unsure: RefCell<BTreeSet<usize>>,
    /// A key has come from a source that has GDK's name.
    gdk_is_known: Cell<bool>,
}

/// WebKit sends a key again that a page did nothing with, however late. It isn't the keyboard's
/// then: GDK hands out all of the keyboard's keys from an event source of its own, those of a held
/// key and of an input method too. Their times don't tell, since a held key's may all be the same,
/// and a keyboard on the screen has its own clock.
fn is_from_keyboard() -> bool {
    glib::main_current_source().is_some_and(|source| {
        // SAFETY: the source lives, and its name is a C string or null.
        let name: Option<glib::GString> =
            unsafe { from_glib_none(glib::ffi::g_source_get_name(source.to_glib_none().0)) };
        name.is_some_and(|name| name.starts_with("GDK "))
    })
}

/// The keys each view got and may send again.
#[derive(Default)]
struct Given(BTreeMap<usize, VecDeque<Key>>);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    time: u32,
    code: u16,
    /// How often the keyboard had moved when it was pressed.
    stretch: u64,
}

impl Key {
    /// Whether it is the same press.
    fn is(&self, other: &Key) -> bool {
        (self.time, self.code) == (other.time, other.code)
    }
}

/// Of a key that no user pressed.
const NO_STRETCH: u64 = u64::MAX;

/// The view that got a key, and the stretch it was in.
#[derive(Debug, PartialEq)]
struct Origin {
    to: usize,
    stretch: u64,
}

impl Given {
    /// Keys a page did something with never come again, so the oldest are forgotten. One that comes
    /// all the same goes nowhere.
    const MOST: usize = 1000;

    fn put(&mut self, to: usize, key: Key) {
        let keys = self.0.entry(to).or_default();
        keys.push_back(key);
        if keys.len() > Self::MOST {
            keys.pop_front();
        }
    }

    fn has(&self, key: &Key) -> bool {
        self.0.values().flatten().any(|one| one.is(key))
    }

    /// Where this key was given before. A view sends keys in the order it got them, so none from
    /// before this one comes any more.
    fn again(&mut self, key: &Key) -> Option<Origin> {
        self.0.iter_mut().find_map(|(to, keys)| {
            let at = keys.iter().position(|one| one.is(key))?;
            let stretch = keys.drain(..=at).next_back()?.stretch;
            Some(Origin { to: *to, stretch })
        })
    }
}

impl Keyboard {
    /// `ground` is what all the views lie in.
    pub fn of(app: &WebView, ground: &gtk::Overlay) -> Result<Rc<Keyboard>, String> {
        let window = app.toplevel().and_then(|top| top.downcast().ok());
        let window: gtk::Window = window.ok_or("Combine's view is in no window")?;
        let this = Rc::new(Keyboard {
            window,
            listens: RefCell::default(),
            holder: Cell::default(),
            app: app.clone(),
            pages: RefCell::default(),
            stretch: Cell::default(),
            held: RefCell::default(),
            given: RefCell::default(),
            unsure: RefCell::default(),
            gdk_is_known: Cell::default(),
        });
        // At the end of a page WebKit asks for the next view. There is none: Tab stays in the page.
        let own = Rc::downgrade(&this);
        ground.connect_focus(move |_, _| {
            caught(|| {
                if let Some(own) = own
                    .upgrade()
                    .filter(|own| own.window.focused_widget().is_none())
                {
                    own.app.grab_focus();
                }
            });
            Propagation::Stop
        });
        let own = Rc::downgrade(&this);
        app.connect_button_press_event(move |_, _| {
            caught(|| {
                if let Some(own) = own.upgrade() {
                    own.all_but(NOBODY);
                }
            });
            Propagation::Proceed
        });
        Ok(this)
    }

    /// Hears of the window's keys from now on, before the window does anything with them.
    fn listen(self: &Rc<Self>) {
        let window = &self.window;
        self.holder
            .set(window.focused_widget().as_ref().map_or(NOBODY, address));
        let own = Rc::downgrade(self);
        let moves = window.connect_set_focus(move |_, widget| {
            if let Some(own) = own.upgrade() {
                caught(|| own.moved_to(widget.map_or(NOBODY, address)));
            }
        });
        let own = Rc::downgrade(self);
        let presses = window.connect_key_press_event(move |_, event| {
            let own = own.upgrade();
            let look = || own.map(|own| own.pressed(event));
            caught(look).flatten().unwrap_or(Propagation::Proceed)
        });
        let own = Rc::downgrade(self);
        let releases = window.connect_key_release_event(move |_, event| {
            let own = own.upgrade();
            let look = || own.map(|own| own.released(event));
            caught(look).flatten().unwrap_or(Propagation::Proceed)
        });
        // It doesn't hear of a key that is let go in another window. GTK leaves the keyboard where it
        // is in this one, but what comes back later is from before the user went away. What they did in
        // a page counts no more either: they are at something else.
        let own = Rc::downgrade(self);
        let leaves = window.connect_focus_out_event(move |_, _| {
            caught(|| {
                if let Some(own) = own.upgrade() {
                    own.held.take();
                    own.stretch.set(own.stretch.get() + 1);
                    own.all_but(NOBODY);
                    own.may_stop();
                }
            });
            Propagation::Proceed
        });
        *self.listens.borrow_mut() = vec![moves, presses, releases, leaves];
    }

    /// Hears of keys no more once no page is open, no key is held, and Combine's own view waits for
    /// none. A key held in Combine's view counts too: a new page could have the keyboard before it is
    /// let go.
    fn may_stop(&self) {
        let is_awaited =
            !self.held.borrow().is_empty() || self.unsure.borrow().contains(&address(&self.app));
        if is_awaited || !self.pages.borrow().is_empty() {
            return;
        }
        for one in self.listens.take() {
            self.window.disconnect(one);
        }
        self.given.take();
    }

    /// Whether WebKit sent this key again. Should GDK's source ever have another name, only a key
    /// that a view was given counts as such, since any other could be the user's.
    fn is_again(&self, event: &EventKey) -> bool {
        if is_from_keyboard() {
            if !self.gdk_is_known.replace(true) {
                // One of them may have come back as the first page opened, and is never let go.
                self.held.take();
            }
            return false;
        }
        self.gdk_is_known.get() || self.given.borrow().has(&self.key(event))
    }

    fn page(&self, at: usize) -> Option<Rc<Page>> {
        self.pages
            .borrow()
            .iter()
            .find(|page| page.at == at)
            .cloned()
    }

    /// The user does something in the view at this address, so what they did in a page before counts
    /// no more in any other.
    fn all_but(&self, at: usize) {
        for page in self.pages.borrow().iter().filter(|page| page.at != at) {
            page.gestures.elsewhere();
        }
    }

    /// The view at this address, if it is Combine's own or that of a page.
    fn view(&self, at: usize) -> Option<WebView> {
        if at == address(&self.app) {
            return Some(self.app.clone());
        }
        self.page(at)?.view.upgrade()
    }

    /// A page that got the keyboard or lost it is told of, and what was done in one that lost it counts
    /// no more.
    fn moved_to(&self, at: usize) {
        let before = self.holder.replace(at);
        if before == at {
            return;
        }
        self.stretch.set(self.stretch.get() + 1);
        for (at, has) in [(before, false), (at, true)] {
            if let Some(page) = self.page(at) {
                page.is_used();
                if !has {
                    page.gestures.elsewhere();
                }
                page.say(ViewEvent::Keyboard(has));
            }
        }
    }

    /// Looks at a key that is pressed, before any view gets it.
    fn pressed(&self, event: &EventKey) -> Propagation {
        let view = self.window.focused_widget();
        let at = view.as_ref().map_or(NOBODY, address);
        let code = event.hardware_keycode();
        let page = self.page(at);
        let held = event.state() & gtk::accelerator_get_default_mod_mask();
        if self.is_again(event) {
            // Also when nothing has the keyboard: the view that sent it waits for it.
            return self.came_back(event, page.as_deref(), held);
        }
        if view.is_none() {
            return Propagation::Proceed;
        }
        self.all_but(at);
        let down_in = self.held.borrow().get(&code).copied();
        if down_in.is_some_and(|from| from != at) {
            // The user still holds it from before the keyboard moved.
            return Propagation::Stop;
        }
        let mut to = at;
        if let Some(page) = page {
            page.taken_over();
            if is_shortcut(event.keyval().to_unicode(), code, held) {
                self.take_back();
                to = address(&self.app);
            } else if !only_changes_others(*event.keyval()) {
                page.gestures.key(now(), down_in.is_some());
            }
        }
        self.held.borrow_mut().insert(code, to);
        self.given.borrow_mut().put(to, self.key(event));
        let is_unsure = self.unsure.borrow_mut().remove(&to);
        if let Some(view) = self.view(to).filter(|_| is_unsure) {
            // A view that waits takes this key for the one it sent and does nothing with it. If GTK
            // has a use for it, as for the Menu key, that isn't seen, and the page misses this one.
            if !view.event(event) {
                view.event(event);
            }
            return Propagation::Stop;
        }
        Propagation::Proceed
    }

    /// A key that a page did nothing with is there again. When the keyboard has moved on since, if
    /// only away and back, it wasn't meant for where the user is now.
    fn came_back(&self, event: &EventKey, page: Option<&Page>, held: ModifierType) -> Propagation {
        // The view that sent it waits for it, and would take its next key for it.
        let settle = |view: Option<WebView>| view.map(|view| view.event(event));
        let from = self.given.borrow_mut().again(&self.key(event));
        let Some(from) = from else {
            let pages = self.pages.borrow();
            let all = pages.iter().map(|page| page.at);
            *self.unsure.borrow_mut() = all.chain([address(&self.app)]).collect();
            return Propagation::Stop;
        };
        if from.stretch != self.stretch.get() {
            settle(self.view(from.to));
            return Propagation::Stop;
        }
        let is_escape = event.keyval() == keys::constants::Escape && held.is_empty();
        if let Some(page) = page.filter(|_| is_escape) {
            settle(self.view(page.at));
            self.take_back();
            page.say(ViewEvent::LeftByKey);
            return Propagation::Stop;
        }
        Propagation::Proceed
    }

    /// A key that is let go is let go in the view it was pressed in.
    fn released(&self, event: &EventKey) -> Propagation {
        let from = self.held.borrow_mut().remove(&event.hardware_keycode());
        self.may_stop();
        let Some(from) = from.filter(|from| *from != self.holder.get()) else {
            return Propagation::Proceed;
        };
        if let Some(view) = self.view(from) {
            view.event(event);
        }
        Propagation::Stop
    }

    /// An agent's key goes to a page. When the page has no use for it, it belongs to nobody.
    pub fn made(&self, view: &WebView, event: &EventKey) {
        let key = Key {
            stretch: NO_STRETCH,
            ..self.key(event)
        };
        let at = address(view);
        if self.page(at).is_some() {
            self.given.borrow_mut().put(at, key);
        }
    }

    fn key(&self, event: &EventKey) -> Key {
        Key {
            time: event.time(),
            code: event.hardware_keycode(),
            stretch: self.stretch.get(),
        }
    }

    /// A page's view is in the window.
    pub fn add(self: &Rc<Self>, view: &WebView, page: Page) {
        let at = page.at;
        if self.listens.borrow().is_empty() {
            self.listen();
        }
        self.pages.borrow_mut().push(Rc::new(page));
        let own = Rc::downgrade(self);
        view.connect_button_press_event(move |_, event| {
            if is_making() {
                return Propagation::Proceed;
            }
            caught(|| {
                let Some(own) = own.upgrade() else {
                    return;
                };
                own.all_but(at);
                // A second click soon after is told again as a double one.
                let is_one = event.event_type() == EventType::ButtonPress;
                if let Some(page) = own.page(at).filter(|_| is_one) {
                    page.taken_over();
                    page.gestures.press(button(event.button()));
                    page.say(ViewEvent::Pressed);
                }
            });
            Propagation::Proceed
        });
        // It comes here also when the button is let go outside the page.
        let own = Rc::downgrade(self);
        view.connect_button_release_event(move |_, event| {
            if is_making() {
                return Propagation::Proceed;
            }
            caught(|| {
                if let Some(page) = own.upgrade().and_then(|own| own.page(at)) {
                    page.gestures.release(button(event.button()));
                }
            });
            Propagation::Proceed
        });
        let own = Rc::downgrade(self);
        view.connect_scroll_event(move |_, _| {
            if is_making() {
                return Propagation::Proceed;
            }
            caught(|| {
                if let Some(page) = own.upgrade().and_then(|own| own.page(at)) {
                    page.is_used();
                    let last = page.scrolled.get();
                    if last.is_none_or(|last| last.elapsed() >= SCROLL_EVERY) {
                        page.scrolled.set(Some(Instant::now()));
                        page.say(ViewEvent::Used);
                    }
                }
            });
            Propagation::Proceed
        });
    }

    /// An agent uses a page, or none does any more. A page the user was in for the last `alone`
    /// stays theirs: a click that comes while the agent takes it is one of a page nobody held yet.
    pub fn hold(&self, view: &WebView, hold: Option<Arc<Hold>>, alone: Duration) {
        let Some(page) = self.page(address(view)) else {
            return;
        };
        let theirs = page.user_in.get().is_some_and(|at| at.elapsed() < alone);
        if let Some(hold) = hold.as_ref().filter(|_| theirs) {
            hold.end(HoldEnd::UserTookOver);
        } else if hold.is_some() {
            // From here on what the page does may come of the agent's input.
            page.gestures.forget();
        }
        if hold.is_none() {
            page.shield.release();
        }
        page.hold.replace(hold);
    }

    /// Whether an agent uses a page the user has open.
    pub fn is_held(&self, view: &WebView) -> bool {
        self.page(address(view)).is_some_and(|page| {
            let hold = page.hold.borrow();
            hold.as_ref().is_some_and(|hold| hold.ended().is_none())
        })
    }

    /// Whether the user is done with a page: it doesn't have the keyboard, and they haven't used it
    /// for this long.
    pub fn rests(&self, view: &WebView, long: Duration) -> bool {
        let at = address(view);
        let used = self.page(at).and_then(|page| page.used.get());
        self.holder.get() != at && used.is_none_or(|used| used.elapsed() >= long)
    }

    /// Gives the keyboard to Combine's own page. It brings no window to the front.
    pub fn give_app(&self) {
        self.app.grab_focus();
    }

    /// The same, but only from this page, and so not from what the user went on to.
    pub fn give_app_from(&self, view: &WebView) {
        if self.holder.get() == address(view) {
            self.give_app();
        }
    }

    /// Gives the keyboard back from a page. What the user goes on typing was meant for the page, so
    /// it mustn't get to the terminal that had the focus before. The tile moves the focus to the
    /// page's tab as soon as it hears of the press; this holds also before that. WebKit takes the
    /// script to the page ahead of any key that comes after it.
    fn take_back(&self) {
        self.app
            .evaluate_javascript(REST, None, None, Cancellable::NONE, |_| {});
        self.give_app();
    }

    /// A page can't be typed in any more, since it is hidden or about to go.
    pub fn take_from(&self, view: &WebView) {
        if self.holder.get() == address(view) {
            self.take_back();
        }
    }

    pub fn remove(&self, view: &WebView) {
        self.take_from(view);
        let at = address(view);
        self.pages.borrow_mut().retain(|page| page.at != at);
        self.given.borrow_mut().0.remove(&at);
        self.unsure.borrow_mut().remove(&at);
        for from in self.held.borrow_mut().values_mut() {
            if *from == at {
                *from = NOBODY;
            }
        }
        self.may_stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_comes_again_is_known_with_the_view_that_got_it() {
        let mut given = Given::default();
        let key = |time, stretch| Key {
            time,
            code: 38,
            stretch,
        };
        let from = |to, stretch| Some(Origin { to, stretch });
        given.put(1, key(100, 0));
        given.put(1, key(120, 0));
        given.put(2, key(140, 1));
        assert_eq!(given.again(&key(120, 9)), from(1, 0));
        assert_eq!(given.again(&key(100, 9)), None, "it comes before the other");
        assert_eq!(given.again(&key(140, 9)), from(2, 1));
        // A page that takes long keeps its own, however many others got since.
        given.put(1, key(200, 2));
        for time in 0..=Given::MOST as u32 {
            given.put(2, key(1000 + time, 3));
        }
        assert_eq!(given.again(&key(200, 9)), from(1, 2));
        assert_eq!(given.again(&key(1000, 9)), None);
        assert_eq!(given.again(&key(1001, 9)), from(2, 3));
    }

    #[test]
    fn combines_shortcuts_go_by_the_letter_or_its_place() {
        let control = ModifierType::CONTROL_MASK;
        let shift = ModifierType::SHIFT_MASK;
        assert!(is_shortcut(Some('k'), 45, control));
        assert!(is_shortcut(Some(','), 59, control));
        // With Caps Lock, on a keyboard where it lies elsewhere, and on one with other letters.
        for (typed, code) in [('K', 45), ('k', 31), ('\u{43b}', 45)] {
            assert!(is_shortcut(Some(typed), code, control), "{typed}");
        }
        assert!(is_shortcut(Some('{'), 34, control | shift));
        assert!(is_shortcut(None, 35, control | shift));
        for held in [
            ModifierType::empty(),
            shift,
            control | shift,
            control | ModifierType::MOD1_MASK,
            control | ModifierType::SUPER_MASK,
        ] {
            assert!(!is_shortcut(Some('k'), 45, held), "{held:?}");
        }
        // The comma's key where it writes something else, as on Dvorak.
        assert!(!is_shortcut(Some('w'), 59, control));
        assert!(is_shortcut(Some(','), 25, control));
        assert!(!is_shortcut(Some('['), 34, control));
        assert!(!is_shortcut(Some('j'), 44, control));
    }
}
