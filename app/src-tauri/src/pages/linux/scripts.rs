//! Our own scripts in a page (`steps/`).

use std::rc::Rc;

use gtk::gio;
use gtk::glib::VariantDict;
use webkit2gtk::{UserContentManager, UserContentManagerExt, WebView, WebViewExt};

use super::super::engine::{InputMade, NotMade, Script};
use super::super::gesture::Gestures;
use super::super::steps::{AGENT_WORLD, ANSWER_MAX, FIND, GUARD, GUARD_ON};
use super::border::caught;
use super::clipboard::Shield;
use super::text;

/// How often a page is guarded anew for one event, when frames come all the time.
const GUARDS_MAX: u8 = 3;

/// Hears that a text is about to go into an agent's copy.
const WRITES: &str = "combineWrites";

/// Writes at the cursor of the document that has the focus, as an input method does. In an agent's
/// copy it says so just before, if that document takes a text there.
const WRITE: &str = "
  const at = (here) => {
    let inner = null;
    try { inner = here.activeElement?.contentDocument ?? null; } catch { /* another site's */ }
    return inner === null ? here : at(inner);
  };
  const to = at(document);
  if (to.queryCommandEnabled('insertText')) window.webkit?.messageHandlers?.combineWrites?.postMessage('');
  to.execCommand('insertText', false, text);
";

/// Has a text that goes into an agent's copy count there as the user's. What the page asks as it
/// gets the text comes after the word of it, so that counts already. To be called before the view
/// loads anything.
pub fn count(content: &UserContentManager, gestures: Gestures) {
    content.connect_script_message_received(Some(WRITES), move |_, _| {
        caught(|| gestures.made());
    });
    content.register_script_message_handler_in_world(WRITES, AGENT_WORLD);
}

/// Writes a text into the page. `made` hears when the page couldn't be asked.
pub fn write(web: &WebView, text: &str, made: InputMade) {
    let told = VariantDict::new(None);
    told.insert("text", text);
    web.call_async_javascript_function(
        WRITE,
        Some(&told.end()),
        Some(AGENT_WORLD),
        None,
        gio::Cancellable::NONE,
        move |said| {
            caught(|| made(said.map(|_| ()).map_err(|_| NotMade::No)));
        },
    );
}

/// Runs a script as the body of a function that gets what it is told as `call`.
pub fn run(web: &WebView, script: &Script, answer: impl FnOnce(Option<String>) + 'static) {
    let (body, call, world) = match script {
        Script::Find(call) | Script::Change(call) => (FIND, call, Some(AGENT_WORLD)),
        Script::Guard(call) => (GUARD, call, None),
    };
    let told = VariantDict::new(None);
    told.insert("call", call);
    web.call_async_javascript_function(
        body,
        Some(&told.end()),
        world,
        None,
        gio::Cancellable::NONE,
        move |said| {
            caught(|| answer(said.ok().and_then(|value| text(&value, ANSWER_MAX))));
        },
    );
}

/// Whether an agent's event may go to a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// All that a step can reach is guarded.
    Guarded,
    /// It is the page that was guarded, but something in it can't be.
    Not,
    /// Another page is there, or it is the user's again.
    Replaced,
}

/// `then` hears it. All is guarded before most steps. A frame that came since is guarded first, but
/// not another page in its place: the step wasn't for that.
pub fn guarded(
    web: &WebView,
    shield: &Rc<Shield>,
    may: impl Fn() -> bool + 'static,
    then: impl FnOnce(Kept) + 'static,
) {
    guard_anew(web.clone(), Rc::clone(shield), may, GUARDS_MAX, then);
}

/// Guards what came since, without waiting for it: what is sent to the page after this comes after
/// it there too. Says whether it is still the page that was guarded.
pub fn guard_ahead(web: &WebView, shield: &Rc<Shield>) -> bool {
    if !shield.is_same_page() {
        return false;
    }
    if !shield.is_guarded() {
        let (documents, shield) = (shield.documents(), Rc::clone(shield));
        run(web, &Script::Guard(GUARD_ON.to_owned()), move |said| {
            if said.is_some() {
                shield.guards(documents);
            }
        });
    }
    true
}

fn guard_anew(
    web: WebView,
    shield: Rc<Shield>,
    may: impl Fn() -> bool + 'static,
    left: u8,
    then: impl FnOnce(Kept) + 'static,
) {
    if shield.is_guarded() {
        return then(Kept::Guarded);
    }
    if !shield.is_same_page() {
        return then(Kept::Replaced);
    }
    if left == 0 || !may() {
        return then(Kept::Not);
    }
    let documents = shield.documents();
    let guard = Script::Guard(GUARD_ON.to_owned());
    run(&web.clone(), &guard, move |said| {
        if !may() {
            return then(Kept::Not);
        }
        if said.is_some() {
            shield.guards(documents);
        } else if shield.is_same_page() {
            return then(Kept::Not);
        }
        guard_anew(web, shield, may, left - 1, then);
    });
}
