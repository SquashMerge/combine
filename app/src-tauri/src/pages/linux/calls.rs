//! The way a page asks Combine for something (`pages/sdk.rs`, `pages/calls.rs`). WebKitGTK doesn't
//! say which frame asks, so the message handler is only in a world of Combine's own, where a script
//! in the page's main document passes on what the page asks there by events.

use std::rc::Rc;

use gtk::glib;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use javascriptcore::{Context, Value, ValueExt};
use webkit2gtk::{
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime,
};
use webkit2gtk_sys as sys;

use super::super::calls::{Asked, Calls, Reply, Sent};
use super::super::engine::{EngineEvent, ViewEvent};
use super::super::gesture::Gestures;
use super::super::results::News;
use super::super::sdk::{bridge, script, Feed, Saves, Way, HANDLER};
use super::super::service::EngineReports;
use super::border::answer;

const WORLD: &str = "combine.bridge";

/// WebKit's way to answer one call.
#[derive(Clone)]
pub struct Answered {
    /// Holds the `WebKitScriptMessageReply`.
    reply: glib::Value,
    context: Context,
}

impl Reply for Answered {
    fn give(&self, text: &str) {
        // As bytes, since a text may have a NUL in it.
        let bytes = glib::Bytes::from(text.as_bytes());
        let text = Value::new_string_from_bytes(&self.context, Some(&bytes));
        // SAFETY: `reply` holds what the signal says is a WebKitScriptMessageReply, and `text` lives
        // over the call. WebKit takes the first answer only.
        unsafe {
            let reply = glib::gobject_ffi::g_value_get_boxed(self.reply.to_glib_none().0);
            sys::webkit_script_message_reply_return_value(reply.cast(), text.to_glib_none().0);
        }
    }
}

/// What a script sent with a message, and the way to answer it, from the values of WebKit's signal.
pub fn asked(values: &[glib::Value]) -> Option<(Value, Answered)> {
    let asked = values.get(1)?.get::<Value>().ok()?;
    let to = Answered {
        reply: values.get(2)?.clone(),
        context: asked.context()?,
    };
    Some((asked, to))
}

fn sent(asked: &Value) -> Option<Sent<impl FnOnce() -> String>> {
    let bytes = asked
        .is_string()
        .then(|| asked.to_string_as_bytes())
        .flatten()?;
    // The bridge lets nothing through that is too long to be copied.
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    Some(Sent {
        units: text.encode_utf16().count(),
        read: move || text,
    })
}

/// Gives the page whose gestures these are its `window.combine`.
pub fn give(
    gestures: Gestures,
    saves: Saves,
    theme: News,
    (feed, news, selection): (Feed, News, News),
    content: &UserContentManager,
    reports: EngineReports,
) -> Rc<Calls<Answered>> {
    let (frames, start) = (
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
    );
    let of_page = script(&theme.1, feed, Way::Bridge);
    content.add_script(&UserScript::for_world(
        &bridge(),
        frames,
        start,
        WORLD,
        &[],
        &[],
    ));
    content.add_script(&UserScript::new(&of_page, frames, start, &[], &[]));
    let calls = Rc::new(Calls::new(saves, theme, news, selection));
    let (own, view) = (Rc::clone(&calls), gestures.view());
    let signal = format!("script-message-with-reply-received::{HANDLER}");
    content.connect_local(&signal, false, move |values| {
        answer(view, &reports, (), || {
            let Some((asked, to)) = asked(values) else {
                return;
            };
            let event = match own.asked(|| sent(&asked), &to) {
                Some(Asked::Data(call, ask)) => ViewEvent::Asked { call, ask },
                // The user's input arrives on this thread too, and before what the page makes of it.
                Some(Asked::Act(act)) => ViewEvent::Acts {
                    act,
                    document: gestures.document(),
                    watch: reports.watch(),
                    gesture: gestures.now(),
                },
                None => return,
            };
            reports.send(EngineEvent::View(view, event));
        });
        Some(true.to_value())
    });
    content.register_script_message_handler_with_reply(HANDLER, Some(WORLD));
    calls
}
