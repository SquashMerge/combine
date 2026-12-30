//! Our own scripts in a page (`steps/`).

use gtk::gio;
use gtk::glib::VariantDict;
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::{InputMade, NotMade, Script};
use super::super::steps::{AGENT_WORLD, ANSWER_MAX, FIND, GUARD};
use super::border::caught;
use super::text;

/// Writes at the cursor of the document that has the focus, as an input method does.
const WRITE: &str = "
  const at = (here) => {
    let inner = null;
    try { inner = here.activeElement?.contentDocument ?? null; } catch { /* another site's */ }
    return inner === null ? here : at(inner);
  };
  at(document).execCommand('insertText', false, text);
";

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
