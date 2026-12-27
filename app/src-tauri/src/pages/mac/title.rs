//! A page's title. wry reads it with a conversion that ends the app at a title that isn't
//! Unicode, so it isn't asked to.

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{
    ns_string, NSKeyValueObservingOptions, NSObject, NSObjectNSKeyValueObserverRegistration,
    NSObjectProtocol,
};
use objc2_web_kit::WKWebView;

use super::super::engine::{ViewEvent, ViewId};
use super::super::service::EngineReports;
use super::border::{answer, text};

/// More than is kept of a title.
const TITLE_MAX: usize = 1024;

pub struct Ivars {
    view: ViewId,
    web: Retained<WKWebView>,
    reports: EngineReports,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageTitle"]
    #[ivars = Ivars]
    struct Observer;

    unsafe impl NSObjectProtocol for Observer {}

    impl Observer {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _: *const AnyObject,
            _: *const AnyObject,
            _: *const AnyObject,
            _: *mut c_void,
        ) {
            let Ivars { view, web, reports } = self.ivars();
            answer(*view, reports, (), || {
                reports.said(*view, || {
                    // SAFETY: a getter of a live view.
                    let title = unsafe { web.title() };
                    let title = title.map(|title| text(&title, TITLE_MAX));
                    ViewEvent::Title(title.unwrap_or_default())
                });
            });
        }
    }
);

/// Reports a view's title each time it changes, until it is dropped.
pub struct Title(Retained<Observer>);

impl Title {
    pub fn of(
        view: ViewId,
        web: Retained<WKWebView>,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Title {
        let observer = Observer::alloc(mtm).set_ivars(Ivars { view, web, reports });
        // SAFETY: `init` of NSObject.
        let observer: Retained<Observer> = unsafe { msg_send![super(observer), init] };
        // SAFETY: the observer has the method this calls, and `drop` ends it before the observer.
        unsafe {
            let web = &observer.ivars().web;
            web.addObserver_forKeyPath_options_context(
                &observer,
                ns_string!("title"),
                NSKeyValueObservingOptions::empty(),
                std::ptr::null_mut(),
            );
        }
        Title(observer)
    }
}

impl Drop for Title {
    fn drop(&mut self) {
        // SAFETY: `of` added it.
        unsafe {
            let web = &self.0.ivars().web;
            web.removeObserver_forKeyPath(&self.0, ns_string!("title"));
        }
    }
}
