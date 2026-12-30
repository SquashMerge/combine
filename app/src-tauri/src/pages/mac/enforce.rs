//! What holds a page to its sites besides the policy in its files' headers: the engine's features
//! that go past it are switched off, and the engine checks every request against a list of rules.

use std::path::Path;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{class, msg_send, sel, MainThreadMarker};
use objc2_foundation::{ns_string, NSArray, NSError, NSNumber, NSString, NSURL};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKPreferences};

use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::super::switches::Switches;
use super::border::{answer, error_text, text};

/// Features that would show something of the system over the page or do something after it ended.
/// Off where the engine has them; a refusal is behind each.
const ALSO_OFF: [&str; 7] = [
    "WebShareEnabled",
    "WebShareFileAPIEnabled",
    "WebAuthenticationEnabled",
    "WebAuthenticationASEnabled",
    "SpeechRecognitionEnabled",
    "ScreenWakeLockAPIEnabled",
    "PrivateClickMeasurementEnabled",
];

/// Switches off the features `needed`, and those `if_there` where the engine has them. Says which
/// one it couldn't.
pub fn switch_off(
    preferences: &WKPreferences,
    needed: &[&str],
    if_there: &[&str],
) -> Result<(), String> {
    let mut switches = Switches::new(needed, if_there);
    // SAFETY: each private call is made only when the engine has it, with the types it takes: a
    // list of features, a feature's name, and a feature's switch.
    unsafe {
        let class = class!(WKPreferences);
        let lists: bool = msg_send![class, respondsToSelector: sel!(_features)];
        if !lists
            || !preferences.respondsToSelector(sel!(_setEnabled:forFeature:))
            || !preferences.respondsToSelector(sel!(_isEnabledForFeature:))
        {
            // It has none of these switches.
            return if needed.is_empty() {
                Ok(())
            } else {
                Err("this macOS doesn't let Combine switch off web features".to_owned())
            };
        }
        let features: Retained<NSArray<AnyObject>> = msg_send![class, _features];
        for feature in &features {
            let key: Retained<NSString> = msg_send![&*feature, key];
            let key = text(&key, 256);
            if !switches.has(&key) && !ALSO_OFF.contains(&key.as_str()) {
                continue;
            }
            let _: () = msg_send![preferences, _setEnabled: false, forFeature: &*feature];
            let on: bool = msg_send![preferences, _isEnabledForFeature: &*feature];
            switches.seen(&key, on);
        }
    }
    let ended = switches.end();
    ended.map_err(|name| format!("this macOS can't switch off {name} for a page"))
}

/// Undoes what wry switches on for every view.
pub fn quiet(preferences: &WKPreferences) {
    // SAFETY: a public setter, and a key wry itself has just set.
    unsafe {
        preferences.setElementFullscreenEnabled(false);
        let no = NSNumber::numberWithBool(false);
        let _: () = msg_send![
            preferences,
            setValue: &*no,
            forKey: ns_string!("allowsPictureInPictureMediaPlayback")
        ];
    }
}

/// Has the engine compile `rules`, and hands the list on, or why there is none.
pub fn compile(
    folder: &Path,
    view: ViewId,
    rules: &str,
    reports: EngineReports,
    mtm: MainThreadMarker,
    then: impl FnOnce(Result<Retained<WKContentRuleList>, String>) + 'static,
) {
    if let Err(error) = std::fs::create_dir_all(folder) {
        return then(Err(format!("the page's rules can't be kept: {error}")));
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
    // SAFETY: called on the main thread; null for a folder the engine can't use.
    let Some(store) = (unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }) else {
        return then(Err("the page's rules can't be kept".to_owned()));
    };
    let name = NSString::from_str(&format!("page-{}", view.0));
    let then = std::cell::Cell::new(Some(then));
    let (kept, named) = (store.clone(), name.clone());
    let done =
        RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
            answer(view, &reports, (), || {
                let Some(then) = then.take() else { return };
                // SAFETY: WebKit passes null or a list that lives for the call; `retain` keeps it.
                let list = unsafe { Retained::retain(list) };
                // The list lives on in the view; the file isn't read again.
                let nothing = RcBlock::new(|_: *mut NSError| {});
                // SAFETY: on the main thread, with the block type WebKit calls.
                unsafe {
                    kept.removeContentRuleListForIdentifier_completionHandler(
                        Some(&named),
                        Some(&nothing),
                    );
                }
                then(list.ok_or_else(|| {
                    format!("the page's rules weren't taken: {}", error_text(error))
                }));
            });
        });
    // SAFETY: on the main thread, with the block type WebKit calls.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&name),
            Some(&NSString::from_str(rules)),
            Some(&done),
        );
    }
}
