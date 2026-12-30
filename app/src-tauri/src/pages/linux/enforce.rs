//! What holds a page to its sites besides the policy in its files' headers: the engine's features
//! that go past it are switched off, and the engine checks every request against a filter.

use std::ffi::{c_void, CStr, CString};
use std::path::Path;
use std::ptr::null_mut;

use gtk::gio;
use gtk::glib::translate::ToGlibPtr;
use gtk::glib::{self, gobject_ffi};
use webkit2gtk::{Settings, SettingsExt, UserContentManager};
use webkit2gtk_sys as sys;

use super::border::caught;

/// Features that connect past both kinds of rules. Off for a page that is held to its sites, where
/// the engine has them; the names differ by version.
pub const PAST_THE_RULES: [&str; 8] = [
    "LinkPreconnect",
    "WebSocket",
    "LinkPreconnectEarlyHints",
    "LinkDNSPrefetch",
    "LinkPrefetch",
    "SpeculationRulesPrefetch",
    "WebTransport",
    "PeerConnection",
];

/// Features that show something of the system over the page, or that the engine grants without a
/// question. Off for every page.
const OFF: [&str; 7] = [
    "ScreenWakeLockAPI",
    "SpeechRecognition",
    "SpeechSynthesisAPI",
    "WebShare",
    "WebShareFileAPI",
    "WebAuthentication",
    "PrivateClickMeasurement",
];

/// The settings of a page's view, with `also` off besides. An error when one of `needed` isn't
/// there, or one that has to be off stays on.
pub fn settings(also: &[&str], needed: &[&str]) -> Result<Settings, String> {
    let settings = Settings::new();
    // Off by itself in this engine, for an app's page too.
    settings.set_enable_webrtc(false);
    settings.set_enable_media_stream(false);
    settings.set_enable_developer_extras(false);
    settings.set_enable_fullscreen(false);
    // The document of the check must not come back whole.
    settings.set_enable_page_cache(false);
    // It asks, and is refused with a line in its console.
    settings.set_javascript_can_open_windows_automatically(true);
    if settings.enables_webrtc() {
        return Err("this WebKitGTK can't switch off WebRTC for a page".to_owned());
    }
    let mut missing: Vec<&str> = needed.to_vec();
    // SAFETY: calls of WebKitGTK 2.42 with what they take. The list is freed once, and what it
    // holds isn't used afterwards.
    unsafe {
        let raw: *mut sys::WebKitSettings = settings.to_glib_none().0;
        let all = sys::webkit_settings_get_all_features();
        let mut stays = None;
        for at in 0..sys::webkit_feature_list_get_length(all) {
            let feature = sys::webkit_feature_list_get(all, at);
            let name = CStr::from_ptr(sys::webkit_feature_get_identifier(feature));
            let Some(name) = name
                .to_str()
                .ok()
                .filter(|name| OFF.contains(name) || also.contains(name) || needed.contains(name))
            else {
                continue;
            };
            sys::webkit_settings_set_feature_enabled(raw, feature, glib::ffi::GFALSE);
            if sys::webkit_settings_get_feature_enabled(raw, feature) != glib::ffi::GFALSE {
                stays = Some(name.to_owned());
            }
            missing.retain(|other| *other != name);
        }
        sys::webkit_feature_list_unref(all);
        match stays.as_deref().or(missing.first().copied()) {
            Some(name) => Err(format!("this WebKitGTK can't switch off {name} for a page")),
            None => Ok(settings),
        }
    }
}

/// A compiled filter.
pub struct Filter(*mut sys::WebKitUserContentFilter);

impl Filter {
    pub fn add_to(&self, content: &UserContentManager) {
        // SAFETY: both are live; the manager takes a reference of its own.
        unsafe { sys::webkit_user_content_manager_add_filter(content.to_glib_none().0, self.0) }
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        // SAFETY: the one reference this holds.
        unsafe { sys::webkit_user_content_filter_unref(self.0) }
    }
}

type Compiled = Box<dyn FnOnce(Result<Filter, String>)>;

struct Compile {
    name: CString,
    then: Compiled,
}

/// Has the engine compile `rules`, and hands the filter on, or why there is none. `folder` is only
/// for the way: once the filter is there the engine doesn't read it again.
pub fn compile(
    folder: &Path,
    name: String,
    rules: &str,
    then: impl FnOnce(Result<Filter, String>) + 'static,
) {
    let kept = std::fs::create_dir_all(folder).map_err(|error| error.to_string());
    let path = folder.to_str().and_then(|folder| CString::new(folder).ok());
    let (path, name) = match (kept, path, CString::new(name)) {
        (Ok(()), Some(path), Ok(name)) => (path, name),
        (Err(error), ..) => return then(Err(format!("the page's rules can't be kept: {error}"))),
        _ => return then(Err("the page's rules can't be kept".to_owned())),
    };
    let rules = glib::Bytes::from(rules.as_bytes());
    let job = Box::new(Compile {
        name,
        then: Box::new(then),
    });
    // SAFETY: calls with live strings and bytes, which WebKit copies or takes references to. `saved`
    // is called once and gets the job back. The store lives until then by itself.
    unsafe {
        let store = sys::webkit_user_content_filter_store_new(path.as_ptr());
        let name = job.name.as_ptr();
        sys::webkit_user_content_filter_store_save(
            store,
            name,
            rules.to_glib_none().0,
            null_mut(),
            Some(saved),
            Box::into_raw(job).cast(),
        );
        gobject_ffi::g_object_unref(store.cast());
    }
}

/// SAFETY: WebKit calls it once for a `save` of [`compile`], with the store and the job of it.
unsafe extern "C" fn saved(
    store: *mut gobject_ffi::GObject,
    result: *mut gio::ffi::GAsyncResult,
    job: *mut c_void,
) {
    let _ = caught(|| {
        // SAFETY: as above. The error, if any, is freed once.
        let (job, filter) = unsafe {
            let job = Box::from_raw(job.cast::<Compile>());
            let store: *mut sys::WebKitUserContentFilterStore = store.cast();
            let mut error = null_mut();
            let filter =
                sys::webkit_user_content_filter_store_save_finish(store, result, &mut error);
            let filter = if filter.is_null() {
                let error: Option<glib::Error> = glib::translate::from_glib_full(error);
                let text = error.map_or_else(String::new, |error| error.message().to_owned());
                Err(format!("the page's rules weren't taken: {text}"))
            } else {
                let name = job.name.as_ptr();
                sys::webkit_user_content_filter_store_remove(
                    store,
                    name,
                    null_mut(),
                    Some(removed),
                    null_mut(),
                );
                Ok(Filter(filter))
            };
            (job, filter)
        };
        (job.then)(filter);
    });
}

/// WebKit wants to tell someone. What stays in the folder is cleared when Combine starts.
unsafe extern "C" fn removed(
    _: *mut gobject_ffi::GObject,
    _: *mut gio::ffi::GAsyncResult,
    _: *mut c_void,
) {
}
