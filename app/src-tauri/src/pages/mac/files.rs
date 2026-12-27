//! Answers a page's own addresses from the files of its version. wry has a handler for that too,
//! but one that ends the app at a request it can't read, and that answers some by itself, without
//! the policy that holds the page to its sites.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_foundation::{
    ns_string, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol,
    NSString,
};
use objc2_web_kit::{WKURLSchemeHandler, WKURLSchemeTask};

use super::super::address::PageKey;
use super::super::engine::ViewId;
use super::super::serve::PageFolder;
use super::super::service::EngineReports;
use super::border::{answer, text};

pub struct Ivars {
    view: ViewId,
    files: PageFolder,
    key: PageKey,
    policy: String,
    reports: EngineReports,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageFiles"]
    #[ivars = Ivars]
    pub struct Files;

    unsafe impl NSObjectProtocol for Files {}

    unsafe impl WKURLSchemeHandler for Files {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _: *const AnyObject, task: Option<&ProtocolObject<dyn WKURLSchemeTask>>) {
            let Ivars { view, reports, .. } = self.ivars();
            answer(*view, reports, (), || {
                if let Some(task) = task {
                    self.respond(task);
                }
            });
        }

        /// Every answer is whole before `start` returns, so there is nothing to stop.
        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _: *const AnyObject, _: *const AnyObject) {}
    }
);

impl Files {
    pub fn new(
        view: ViewId,
        files: PageFolder,
        key: PageKey,
        policy: String,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            view,
            files,
            key,
            policy,
            reports,
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn respond(&self, task: &ProtocolObject<dyn WKURLSchemeTask>) {
        let Ivars {
            files, key, policy, ..
        } = self.ivars();
        let whole = |string: Retained<NSString>| text(&string, usize::MAX);
        // SAFETY: a getter of a live task. What a page sends along is never read.
        let request = unsafe { task.request() };
        let url = request.URL();
        let address = url.as_ref().and_then(|url| url.absoluteString()).map(whole);
        let (Some(url), Some(address)) = (url, address) else {
            // `NSURLErrorBadURL`.
            let error = NSError::new(-1000, ns_string!("NSURLErrorDomain"));
            // SAFETY: a call on a live task, which ends it.
            unsafe { task.didFailWithError(&error) };
            return;
        };
        let method = request.HTTPMethod().map(whole).unwrap_or_default();
        let range = request.valueForHTTPHeaderField(ns_string!("Range"));
        let answer = files.answer(key, &method, &address, range.map(whole).as_deref());
        let length = answer.body.len().to_string();
        let mut headers = vec![
            ("Content-Type", answer.kind),
            ("Content-Length", &length),
            ("Content-Security-Policy", policy),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Cache-Control", "no-store"),
            ("Accept-Ranges", "bytes"),
        ];
        if let Some(range) = &answer.range {
            headers.push(("Content-Range", range));
        }
        let names: Vec<Retained<NSString>> = headers
            .iter()
            .map(|(name, _)| NSString::from_str(name))
            .collect();
        let values: Vec<Retained<NSString>> = headers
            .iter()
            .map(|(_, value)| NSString::from_str(value))
            .collect();
        let names: Vec<&NSString> = names.iter().map(|name| &**name).collect();
        let headers = NSDictionary::from_retained_objects(&names, &values);
        let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            isize::try_from(answer.status).unwrap_or(500),
            Some(ns_string!("HTTP/1.1")),
            Some(&headers),
        );
        // SAFETY: calls on a live task, in the order it wants them.
        unsafe {
            match response {
                Some(response) => {
                    task.didReceiveResponse(&response);
                    if !answer.body.is_empty() {
                        task.didReceiveData(&NSData::from_vec(answer.body));
                    }
                    task.didFinish();
                }
                None => {
                    // `NSURLErrorCannotParseResponse`.
                    let error = NSError::new(-1017, ns_string!("NSURLErrorDomain"));
                    task.didFailWithError(&error);
                }
            }
        }
    }
}
