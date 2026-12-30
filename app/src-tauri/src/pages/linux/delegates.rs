//! What a page asks of the app around it, and the answer, which is no: other addresses, new
//! windows, downloads, devices, dialogs, files. Each refusal is a line in the page's console. A
//! link to a site is handed on for the user to open.

use std::rc::Rc;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::DestDefaults;
use webkit2gtk::{
    AuthenticationRequestExt, ColorChooserRequestExt, DownloadExt, FileChooserRequestExt,
    GeolocationPermissionRequest, NavigationAction, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, NavigationType, NetworkError, NotificationPermissionRequest,
    OptionMenu, OptionMenuExt, PermissionRequest, PermissionRequestExt,
    PointerLockPermissionRequest, PolicyDecision, PolicyDecisionExt, PolicyDecisionType,
    PolicyError, ResponsePolicyDecision, ResponsePolicyDecisionExt, ScriptDialog, ScriptDialogType,
    URIRequestExt, UserMediaPermissionRequest, UserMediaPermissionRequestExt, WebContext,
    WebContextExt, WebView, WebViewExt,
};

use super::super::console::cut;
use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::links::{
    judge, link_or_refusal, refused, Home, Load, Where, NO_WINDOW, SHOWN_MAX_BYTES,
};
use super::super::queue::LINK_MAX_BYTES;
use super::super::service::EngineReports;
use super::border::answer;
use super::check::Check;

pub const NO_DOWNLOAD: &str = "A page can't download files.";

/// A page's way to say something, in the calls WebKit makes for it.
#[derive(Clone)]
pub struct Voice {
    pub view: ViewId,
    pub reports: EngineReports,
}

impl Voice {
    pub fn answer<T>(&self, otherwise: T, call: impl FnOnce() -> T) -> T {
        answer(self.view, &self.reports, otherwise, call)
    }

    pub fn say(&self, event: ViewEvent) {
        self.reports.send(EngineEvent::View(self.view, event));
    }

    pub fn refuse(&self, what: &str) {
        self.say(refused(what));
    }
}

/// Past what a link may have, one address is as good as another.
pub fn target(action: Option<&NavigationAction>) -> String {
    let address = action.and_then(|action| action.request()?.uri());
    cut(
        address.map(String::from).unwrap_or_default(),
        LINK_MAX_BYTES + 1,
    )
}

fn load(action: Option<&NavigationAction>, into: Where) -> Load {
    Load {
        to: target(action),
        into,
        download: false,
        pressed: action.is_some_and(|one| one.navigation_type() == NavigationType::LinkClicked),
    }
}

/// None when it may go on.
fn decide(
    home: &Home,
    refused_address: Option<&str>,
    decision: &PolicyDecision,
    kind: PolicyDecisionType,
) -> Option<ViewEvent> {
    if let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() {
        return (!response.is_mime_type_supported()).then(|| refused(NO_DOWNLOAD));
    }
    let navigation = decision.downcast_ref::<NavigationPolicyDecision>();
    let action = navigation.and_then(NavigationPolicyDecisionExt::navigation_action);
    if kind == PolicyDecisionType::NewWindowAction {
        return judge(home, &load(action.as_ref(), Where::Window));
    }
    let mut load = load(action.as_ref(), Where::Page);
    // WebKit doesn't say which frame it is for. A frame may only go to such an address, and when
    // the page itself does, that is noticed as it comes.
    if load.to.starts_with("about:") {
        load.into = Where::Frame;
    }
    if refused_address == Some(load.to.as_str()) {
        return Some(link_or_refusal(&load, "A page can't go to"));
    }
    judge(home, &load)
}

/// Whether a filter blocked it. The crate has no name for that, and `kind` calls it `Failed`.
pub fn is_blocked(error: &glib::Error) -> bool {
    error.matches(PolicyError::__Unknown(104))
}

/// Whether it was refused here.
pub fn is_refused(error: &glib::Error) -> bool {
    is_blocked(error) || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
}

/// Whether it only gave way to another load.
pub fn is_cancelled(error: &glib::Error) -> bool {
    error.matches(NetworkError::Cancelled)
}

fn permission(request: &PermissionRequest) -> &'static str {
    if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
        return match (media.is_for_video_device(), media.is_for_audio_device()) {
            (true, false) => "A page can't use the camera.",
            (false, true) => "A page can't use the microphone.",
            _ => "A page can't use the camera or the microphone.",
        };
    }
    if request.is::<GeolocationPermissionRequest>() {
        "A page can't have the location."
    } else if request.is::<NotificationPermissionRequest>() {
        "A page can't send notifications."
    } else if request.is::<PointerLockPermissionRequest>() {
        "A page can't lock the pointer."
    } else {
        "A page asked for something it can't have."
    }
}

fn dialog(dialog: &ScriptDialog) -> Option<String> {
    let kind = match dialog.dialog_type() {
        ScriptDialogType::Alert => "alert",
        ScriptDialogType::Confirm => "confirm",
        ScriptDialogType::Prompt => "prompt",
        // It would hold up what the user or Combine does with the page.
        _ => {
            dialog.confirm_set_confirmed(true);
            return None;
        }
    };
    let message = dialog.message().map(String::from).unwrap_or_default();
    let message = cut(message, SHOWN_MAX_BYTES);
    Some(format!("A page can't show dialogs: {kind}({message:?})"))
}

/// Keeps a page at the files of `home`. The address of the check is one of its own that it may not go
/// to once that is over.
pub fn stay(view: &WebView, home: Home, check: Rc<Check>, voice: &Voice) {
    let own = voice.clone();
    view.connect_decide_policy(move |_, decision, kind| {
        let nowhere = || Some(refused("A page can't go to an address that isn't told."));
        let event = own.answer(nowhere(), || {
            let refused = check.has_passed().then(|| check.address());
            decide(&home, refused, decision, kind)
        });
        let Some(event) = event else {
            // The engine goes on by itself.
            return false;
        };
        own.answer((), || decision.ignore());
        own.say(event);
        true
    });
    let own = voice.clone();
    view.connect_create(move |_, action| {
        own.answer((), || {
            own.say(link_or_refusal(
                &load(Some(action), Where::Window),
                NO_WINDOW,
            ));
        });
        None
    });
}

/// Refuses everything else that a page asks for.
pub fn refuse(view: &WebView, context: &WebContext, voice: &Voice) {
    let own = voice.clone();
    context.connect_download_started(move |_, download| {
        own.answer((), || download.cancel());
        own.refuse(NO_DOWNLOAD);
    });
    let own = voice.clone();
    view.connect_permission_request(move |_, request| {
        own.answer((), || {
            request.deny();
            own.refuse(permission(request));
        });
        true
    });
    let own = voice.clone();
    view.connect_run_file_chooser(move |_, request| {
        own.answer((), || request.cancel());
        own.refuse("A page can't pick files.");
        true
    });
    let own = voice.clone();
    view.connect_run_color_chooser(move |_, request| {
        own.answer((), || request.cancel());
        own.refuse("A page can't open the colour picker.");
        true
    });
    let own = voice.clone();
    view.connect_print(move |_, _| {
        own.refuse("A page can't print.");
        true
    });
    let own = voice.clone();
    view.connect_script_dialog(move |_, asked| {
        own.answer((), || {
            if let Some(line) = dialog(asked) {
                own.refuse(&line);
            }
        });
        true
    });
    let own = voice.clone();
    view.connect_authenticate(move |_, request| {
        own.answer((), || request.cancel());
        own.refuse("A site asked for a password or a certificate; a page has none.");
        true
    });
    let own = voice.clone();
    view.connect_show_notification(move |_, _| {
        own.refuse("A page can't send notifications.");
        true
    });
    let own = voice.clone();
    view.connect_enter_fullscreen(move |_| {
        own.refuse("A page can't fill the screen.");
        true
    });
    // It could save a file or open a window, and has nothing else that the keyboard hasn't.
    view.connect_context_menu(|_, _, _, _| true);
}

/// A list's menu is the system's, over everything. It doesn't open while `is_agents` says that an
/// agent uses the page, which chooses without it.
pub fn no_lists(view: &WebView, voice: &Voice, is_agents: impl Fn(&WebView) -> bool + 'static) {
    let own = voice.clone();
    view.connect_local("show-option-menu", false, move |values| {
        let stays = own.answer(true, || {
            let view = values[0].get::<WebView>().ok();
            let stays = view.is_none_or(|view| is_agents(&view));
            if let Some(menu) = values[1].get::<OptionMenu>().ok().filter(|_| stays) {
                menu.close();
            }
            stays
        });
        Some(stays.to_value())
    });
}

/// Files are never dropped on a page: its view takes nothing that is dragged, but for what it drags
/// within itself.
pub fn no_files(view: &WebView, voice: &Voice) {
    let own_kinds = view.drag_dest_get_target_list();
    view.drag_dest_unset();
    let own = voice.clone();
    view.connect_drag_begin(move |view, _| {
        own.answer((), || {
            let actions = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK;
            view.drag_dest_set(DestDefaults::empty(), &[], actions);
            view.drag_dest_set_target_list(own_kinds.as_ref());
        });
    });
    let own = voice.clone();
    view.connect_drag_end(move |view, _| own.answer((), || view.drag_dest_unset()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_load_is_told_from_the_others() {
        let error = |code: i32| glib::Error::new(PolicyError::__Unknown(code), "x");
        assert!(is_blocked(&error(104)) && is_refused(&error(104)));
        assert!(is_refused(&error(102)) && !is_blocked(&error(102)));
        assert!(!is_blocked(&error(199)) && !is_refused(&error(199)));
        assert!(is_cancelled(&glib::Error::new(
            NetworkError::Cancelled,
            "x"
        )));
    }
}
