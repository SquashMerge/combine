//! Our own scripts in a page (`steps/`).

use gtk::gio;
use gtk::glib::VariantDict;
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::{Script, ScriptAnswer};
use super::super::steps::{AGENT_WORLD, ANSWER_MAX, FIND, GUARD};
use super::border::caught;
use super::text;

/// Runs a script as the body of a function that gets what it is told as `call`.
pub fn run(web: &WebView, script: &Script, answer: ScriptAnswer) {
    let (body, call, world) = match script {
        Script::Find(call) => (FIND, call, Some(AGENT_WORLD)),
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
