//! Answers a page's own addresses from the files of its version, and before that those of the check
//! that the page's filter is there.

use std::rc::Rc;

use gtk::{gio, glib};
use soup::{MessageHeaders, MessageHeadersType};
use webkit2gtk::{
    URISchemeRequest, URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt, WebContext,
    WebContextExt,
};

use super::super::address::{PageKey, SCHEME};
use super::super::engine::ViewId;
use super::super::serve::PageFolder;
use super::super::service::EngineReports;
use super::border::answer;
use super::check::{self, Check};

struct Files {
    folder: PageFolder,
    key: PageKey,
    policy: String,
    check: Rc<Check>,
}

pub fn serve(
    context: &WebContext,
    view: ViewId,
    folder: PageFolder,
    key: PageKey,
    policy: String,
    check: Rc<Check>,
    reports: EngineReports,
) {
    let files = Files {
        folder,
        key,
        policy,
        check,
    };
    context.register_uri_scheme(SCHEME, move |request| {
        answer(view, &reports, (), || files.respond(request));
    });
}

impl Files {
    fn respond(&self, request: &URISchemeRequest) {
        let address = request.uri().map(String::from).unwrap_or_default();
        if !self.check.has_passed() {
            return self.respond_to_check(request, &address);
        }
        let method = request.http_method().map(String::from).unwrap_or_default();
        let range = request
            .http_headers()
            .and_then(|headers| headers.one("Range"));
        let answer = self
            .folder
            .answer(&self.key, &method, &address, range.as_deref());
        let headers = answer.headers(&self.policy);
        finish(request, answer.status, answer.kind, &headers, &answer.body);
    }

    fn respond_to_check(&self, request: &URISchemeRequest, address: &str) {
        let html = "text/html; charset=utf-8";
        if address == self.check.address() {
            let headers = [
                ("Content-Type", html.to_owned()),
                ("Content-Security-Policy", check::policy()),
                ("Cache-Control", "no-store".to_owned()),
            ];
            finish(request, 200, html, &headers, b"<!doctype html>");
        } else if self.check.hears(address) {
            // Nothing but the filter may be what refuses it.
            let headers = [("Access-Control-Allow-Origin", "*".to_owned())];
            finish(request, 200, "text/plain", &headers, b"");
        } else {
            finish(request, 403, "text/plain", &[], b"");
        }
    }
}

fn finish(
    request: &URISchemeRequest,
    status: u16,
    kind: &str,
    headers: &[(&str, String)],
    body: &[u8],
) {
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body));
    let size = i64::try_from(body.len()).unwrap_or(-1);
    let response = URISchemeResponse::new(&stream, size);
    let list = MessageHeaders::new(MessageHeadersType::Response);
    for (name, value) in headers {
        list.append(name, value);
    }
    response.set_status(u32::from(status), None);
    response.set_content_type(kind);
    response.set_http_headers(list);
    request.finish_with_response(&response);
}
