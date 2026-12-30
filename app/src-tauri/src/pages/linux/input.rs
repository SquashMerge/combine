//! Events made for one page's view and handed to that view alone, never to the window or the
//! system. The page takes them for the user's.
//!
//! WebKit sends a key that the page did nothing with back to the window, a made one too. The
//! keyboard's keeper is told of each, and gives it to nobody else.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk::keys::constants as names;
use gtk::gdk::{self, ffi, EventType, ModifierType};
use gtk::glib;
use gtk::glib::signal::signal_stop_emission_by_name;
use gtk::glib::subclass::SignalId;
use gtk::glib::translate::{from_glib_full, IntoGlib, ToGlibPtr};
use gtk::prelude::*;
use webkit2gtk::WebView;

use super::super::engine::{Input, InputMade, Key, NotMade};
use super::super::gesture::Gestures;
use super::super::steps::CLIPBOARD;
use super::keyboard::{is_shortcut, Keyboard};
use super::scripts;

thread_local! {
    static MAKING: Cell<bool> = const { Cell::new(false) };
    /// The time of the last one. Each has another, by which a key is known that comes back.
    static LAST: Cell<u32> = const { Cell::new(0) };
}

/// Whether the event a view hears of now is one that is made here. That it was sent by a program is
/// no proof: others can say so of theirs.
pub fn is_making() -> bool {
    MAKING.get()
}

/// GDK's names for the keys that write nothing, by macOS's places for them, as `steps.rs` has them.
const NAMED: [(u16, gdk::keys::Key); 14] = [
    (36, names::Return),
    (48, names::Tab),
    (49, names::space),
    (51, names::BackSpace),
    (53, names::Escape),
    (117, names::Delete),
    (115, names::Home),
    (119, names::End),
    (116, names::Page_Up),
    (121, names::Page_Down),
    (126, names::Up),
    (125, names::Down),
    (123, names::Left),
    (124, names::Right),
];

fn keyval(key: &Key) -> Option<gdk::keys::Key> {
    let named = NAMED.iter().find(|(code, _)| *code == key.code);
    if let Some((_, name)) = named {
        return Some(*name);
    }
    Some(gdk::keys::Key::from_unicode(key.plain.chars().next()?))
}

/// The keys that a page would get the clipboard by, or Combine something to do.
pub fn refused(key: &Key) -> Option<String> {
    let typed = key.plain.chars().next()?;
    let small = typed.to_ascii_lowercase();
    let cuts = key.shift && !key.control && key.code == 117;
    if cuts || (key.control && matches!(small, 'c' | 'v' | 'x')) {
        return Some(CLIPBOARD.to_owned());
    }
    let mut held = ModifierType::empty();
    for (on, one) in modifiers(key) {
        held.set(one, on);
    }
    // By the places of a US keyboard, which `Key` has another number for.
    let place = match small {
        '[' | '{' => 34,
        ']' | '}' => 35,
        _ => 0,
    };
    is_shortcut(Some(typed), place, held)
        .then(|| "that key is one of Combine's own, so no page gets it from an agent".to_owned())
}

fn modifiers(key: &Key) -> [(bool, ModifierType); 3] {
    [
        (key.shift, ModifierType::SHIFT_MASK),
        (key.control, ModifierType::CONTROL_MASK),
        (key.option, ModifierType::MOD1_MASK),
    ]
}

fn time() -> u32 {
    // By the clock that WebKit takes an event's time for, in its size.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let now = (glib::monotonic_time() / 1000) as u32;
    // It starts again after 49 days, so later is what is less than half of that ahead.
    let next = LAST.get().wrapping_add(1);
    let time = if now.wrapping_sub(next) < u32::MAX / 2 {
        now
    } else {
        next
    };
    LAST.set(time);
    time
}

/// Hands an event to a view as if it had come from the window.
fn hand(view: &WebView, event: &gdk::Event) {
    MAKING.set(true);
    view.event(event);
    MAKING.set(false);
}

/// Where a point of the page is on the screen.
fn on_screen(window: &gdk::Window, x: f64, y: f64) -> (f64, f64) {
    let (_, left, top) = window.origin();
    (f64::from(left) + x, f64::from(top) + y)
}

fn seat() -> Option<gdk::Seat> {
    gdk::Display::default()?.default_seat()
}

/// Makes an event of a kind for a view, which `fill` fills in.
fn event(
    window: &gdk::Window,
    kind: EventType,
    device: Option<&gdk::Device>,
    fill: impl FnOnce(&mut ffi::GdkEvent),
) -> gdk::Event {
    // SAFETY: GDK makes the event and frees it with the reference to the window it is given here.
    // `any` is the start of every kind. `fill` writes to the part of its kind.
    unsafe {
        let raw = ffi::gdk_event_new(kind.into_glib());
        (*raw).any.window = window.to_glib_full();
        (*raw).any.send_event = 1;
        fill(&mut *raw);
        if let Some(device) = device {
            ffi::gdk_event_set_device(raw, device.to_glib_none().0);
        }
        from_glib_full(raw)
    }
}

/// Hands events of the mouse to a page. They count in `gestures`, if there are any.
fn point(view: &WebView, x: f64, y: f64, kinds: &[EventType], gestures: Option<&Gestures>) -> bool {
    let (Some(window), Some(pointer)) = (view.window(), seat().and_then(|seat| seat.pointer()))
    else {
        return false;
    };
    let (left, top) = on_screen(&window, x, y);
    // WebKit takes the keyboard at a press, but not for a view that can't have it.
    let could = view.can_focus();
    view.set_can_focus(false);
    if let Some(gestures) = gestures {
        gestures.made();
    }
    for kind in kinds {
        let made = event(&window, *kind, Some(&pointer), |raw| {
            if *kind == EventType::MotionNotify {
                // SAFETY: the part of this kind.
                let motion = unsafe { &mut raw.motion };
                (motion.time, motion.x, motion.y) = (time(), x, y);
                (motion.x_root, motion.y_root) = (left, top);
            } else {
                // SAFETY: the part of these kinds.
                let button = unsafe { &mut raw.button };
                (button.time, button.x, button.y) = (time(), x, y);
                (button.x_root, button.y_root) = (left, top);
                button.button = 1;
                if *kind == EventType::ButtonRelease {
                    button.state = ModifierType::BUTTON1_MASK.into_glib();
                }
            }
        });
        hand(view, &made);
    }
    view.set_can_focus(could);
    true
}

/// What GTK does in a text field for a key, by its signals, and whether each has an answer.
const DOES: [(&str, bool); 17] = [
    ("copy-clipboard", false),
    ("cut-clipboard", false),
    ("paste-clipboard", false),
    ("backspace", false),
    ("delete-from-cursor", false),
    ("insert-at-cursor", false),
    ("insert-emoji", false),
    ("move-focus", false),
    ("grab-focus", false),
    ("move-cursor", false),
    ("move-viewport", false),
    ("select-all", false),
    ("set-anchor", false),
    ("toggle-cursor-visible", false),
    ("toggle-overwrite", false),
    ("popup-menu", true),
    ("show-help", true),
];

/// Whether a key is for the clipboard as GTK has it, which the user may have changed: its Emacs keys
/// paste with Control+Y. WebKit asks GTK the same way, by a text view in the page's that nobody sees.
/// Nothing is done here: the signals that a key may stand for are stopped before GTK does what they
/// say.
fn is_for_the_clipboard(view: &WebView, event: &gdk::EventKey) -> bool {
    let field = gtk::TextView::new();
    // The user's keys may be those of a text view in a window alone.
    field.set_parent(view);
    let found = Rc::new(Cell::new(false));
    for (name, answers) in DOES {
        // Some came with a later GTK 3.
        if SignalId::lookup(name, gtk::TextView::static_type()).is_none() {
            continue;
        }
        let found = Rc::clone(&found);
        field.connect_local(name, false, move |values| {
            if name.ends_with("-clipboard") {
                found.set(true);
            }
            if let Some(Ok(field)) = values.first().map(glib::Value::get::<gtk::TextView>) {
                signal_stop_emission_by_name(&field, name);
            }
            answers.then(|| true.to_value())
        });
    }
    let object: &gtk::glib::Object = field.upcast_ref();
    // SAFETY: both are there for the call, on the thread of GTK, which only reads the event.
    unsafe {
        gtk::ffi::gtk_bindings_activate_event(
            object.to_glib_none().0,
            event.to_glib_none().0.cast_mut(),
        );
    }
    field.unparent();
    found.get()
}

/// Hands a key to a page, unless it may not have it. It counts in `gestures`, if there are any.
fn key(
    view: &WebView,
    keyboard: &Keyboard,
    kind: EventType,
    key: &Key,
    gestures: Option<&Gestures>,
) -> Result<(), NotMade> {
    // `steps.rs` says why; here it is made certain that none is ever made.
    if refused(key).is_some() {
        return Err(NotMade::No);
    }
    let (Some(window), Some(keyval)) = (view.window(), keyval(key)) else {
        return Err(NotMade::No);
    };
    let mut held = ModifierType::empty();
    for (on, one) in modifiers(key) {
        held.set(one, on);
    }
    let places = gdk::Display::default()
        .and_then(|display| gdk::Keymap::for_display(&display))
        .map(|keymap| keymap.entries_for_keyval(*keyval))
        .unwrap_or_default();
    let place = places
        .iter()
        .find(|place| place.group() == 0)
        .or(places.first());
    let code = place.map_or(0, |place| place.keycode());
    let device = seat().and_then(|seat| seat.keyboard());
    let made = event(&window, kind, device.as_ref(), |raw| {
        // SAFETY: the part of these kinds.
        let key = unsafe { &mut raw.key };
        key.time = time();
        key.state = held.into_glib();
        key.keyval = *keyval;
        key.hardware_keycode = u16::try_from(code).unwrap_or(0);
    });
    let Some(pressed) = made.downcast_ref::<gdk::EventKey>() else {
        return Err(NotMade::No);
    };
    if kind == EventType::KeyPress && is_for_the_clipboard(view, pressed) {
        return Err(NotMade::Clipboard);
    }
    keyboard.made(view, pressed);
    if let Some(gestures) = gestures {
        gestures.made();
    }
    hand(view, &made);
    Ok(())
}

fn scroll(view: &WebView, x: f64, y: f64, dx: i32, dy: i32) -> bool {
    let (Some(window), Some(pointer)) = (view.window(), seat().and_then(|seat| seat.pointer()))
    else {
        return false;
    };
    let (left, top) = on_screen(&window, x, y);
    // One turn of a wheel is this far for WebKit, which takes parts of one too.
    let turns = |far: i32, long: i32| f64::from(far) / f64::from(long.max(1)).powf(2.0 / 3.0);
    let made = event(&window, EventType::Scroll, Some(&pointer), |raw| {
        // SAFETY: the part of this kind.
        let scroll = unsafe { &mut raw.scroll };
        (scroll.time, scroll.x, scroll.y) = (time(), x, y);
        (scroll.x_root, scroll.y_root) = (left, top);
        scroll.direction = ffi::GDK_SCROLL_SMOOTH;
        scroll.delta_x = turns(dx, view.allocated_width());
        scroll.delta_y = turns(dy, view.allocated_height());
    });
    hand(view, &made);
    true
}

/// Makes an event for a page. `made` hears why, when it couldn't be made. In an agent's copy, whose
/// `gestures` these are, a click and what is typed count as the user's do in theirs, from just before
/// the page gets them: one that it doesn't get counts for nothing. In the page the user has open they
/// never do.
pub fn make(
    view: &WebView,
    keyboard: &Keyboard,
    input: &Input,
    gestures: Option<&Gestures>,
    made: InputMade,
) {
    use EventType::{ButtonPress, ButtonRelease, KeyPress, KeyRelease, MotionNotify};
    let done = match input {
        Input::Move { x, y } => point(view, *x, *y, &[MotionNotify], None),
        Input::Click { x, y } => point(view, *x, *y, &[ButtonPress, ButtonRelease], gestures),
        Input::KeyDown(pressed) => return made(key(view, keyboard, KeyPress, pressed, gestures)),
        Input::KeyUp(pressed) => return made(key(view, keyboard, KeyRelease, pressed, None)),
        Input::Text(text) => {
            if let Some(gestures) = gestures {
                gestures.made();
            }
            return scripts::write(view, text, made);
        }
        Input::Scroll { x, y, dx, dy } => scroll(view, *x, *y, *dx, *dy),
    };
    made(done.then_some(()).ok_or(NotMade::No));
}

#[cfg(test)]
mod tests {
    use super::super::super::steps::{parse_key, NAMED as KEYS, WRITTEN};
    use super::*;

    #[test]
    fn every_key_of_a_step_has_its_name() {
        for (name, _, code) in KEYS {
            let key = parse_key(name).expect("a key");
            assert_eq!(key.code, code);
            let found = NAMED.iter().any(|(place, _)| *place == code);
            assert!(found && keyval(&key).is_some(), "{name}");
        }
        for (plain, shifted, _) in WRITTEN {
            for typed in [plain, shifted] {
                let key = parse_key(&typed.to_string()).expect("a key");
                let value = keyval(&key).expect("a value");
                assert_eq!(value.to_unicode(), Some(typed));
            }
        }
        // Not the name X11 has for it, which WebKit gives the page as "Unidentified".
        let back = keyval(&parse_key("Shift+Tab").expect("a key"));
        assert_eq!(back, Some(names::Tab));
    }

    #[test]
    fn the_clipboards_keys_and_combines_are_refused() {
        let refuses = |name: &str| refused(&parse_key(name).expect("a key")).is_some();
        for name in [
            "Control+c",
            "Control+x",
            "Control+v",
            "Control+Shift+v",
            "Control+C",
            "Control+Alt+x",
            "Shift+Delete",
            "Control+k",
            "Control+,",
            "Control+Shift+[",
            "Control+}",
        ] {
            assert!(refuses(name), "{name}");
        }
        for name in [
            "c",
            "Shift+v",
            "Alt+c",
            "Delete",
            "Control+Delete",
            "Control+a",
            "Control+z",
            "Control+[",
            "Control+Alt+k",
            "Enter",
        ] {
            assert!(!refuses(name), "{name}");
        }
    }
}
