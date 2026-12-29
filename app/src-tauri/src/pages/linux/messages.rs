//! The handler of a page's console (`pages/console.rs`). It takes text and nothing else, since the
//! page can call it too.

use javascriptcore::ValueExt;
use webkit2gtk::{
    JavascriptResult, UserContentInjectedFrames, UserContentManager, UserContentManagerExt,
    UserScript, UserScriptInjectionTime,
};

use super::super::console::{line, CONSOLE_SCRIPT, HANDLER, MESSAGE_MAX};
use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::border::answer;

/// Passes on what the page logs.
pub fn listen(content: &UserContentManager, view: ViewId, reports: EngineReports) {
    content.add_script(&UserScript::new(
        CONSOLE_SCRIPT,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    ));
    content.connect_script_message_received(Some(HANDLER), move |_, message: &JavascriptResult| {
        answer(view, &reports, (), || {
            reports.line(view, || {
                let text = message.js_value().filter(|value| value.is_string())?;
                let text = text.to_str();
                (text.encode_utf16().count() <= MESSAGE_MAX)
                    .then(|| line(&text))
                    .flatten()
            });
        });
    });
    content.register_script_message_handler(HANDLER);
}
