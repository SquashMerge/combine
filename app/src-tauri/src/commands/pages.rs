//! Tauri commands and the event for web pages, and what the pages need of the rest of the app:
//! the host connections, the window, and the folders.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use combine_protocol::{
    AllowPageChanges, ApprovePage, ClientMessage, HostId, PageVersion, ReadPageFile, RequestId,
    RevokePage,
};
use tauri::{AppHandle, Emitter, Runtime, State};

use crate::hosts::outbound::{Outbound, RequestKind};
use crate::hosts::web_pages::PageTraffic;
use crate::pages::address::PageRef;
use crate::pages::apps::{is_app, AppsService};
use crate::pages::engine::{AppEngine, Go, NoEngine, Place};
use crate::pages::fetch::Ask;
use crate::pages::service::{
    Decision, EngineReports, FromHost, HostReports, Link, PageEvent, PageSink, PagesDirs,
    PagesQueue, PagesService,
};

/// The event the webview listens on for everything about its open pages.
pub const WEB_PAGE_EVENT: &str = "web-page";

struct HostsLink(Arc<Outbound>);

fn message(ask: &Ask, request: RequestId) -> ClientMessage {
    match ask.clone() {
        Ask::Version { page, version } => ClientMessage::PageVersion(PageVersion {
            request,
            space: page.space,
            panel: page.panel,
            version,
        }),
        Ask::File {
            page,
            version,
            path,
        } => ClientMessage::ReadPageFile(ReadPageFile {
            request,
            space: page.space,
            panel: page.panel,
            version,
            path,
        }),
    }
}

impl Link for HostsLink {
    fn ask(&self, ask: &Ask) -> Option<RequestId> {
        let (Ask::Version { page, .. } | Ask::File { page, .. }) = ask;
        self.0
            .send(&page.host, RequestKind::Page, |request| {
                message(ask, request)
            })
            .ok()
    }

    fn decide(&self, page: &PageRef, decision: &Decision) -> Option<RequestId> {
        self.0
            .send(&page.host, RequestKind::Page, |request| {
                decided(page, decision, request)
            })
            .ok()
    }
}

fn decided(page: &PageRef, decision: &Decision, request: RequestId) -> ClientMessage {
    let (space, panel) = (page.space.clone(), page.panel.clone());
    match decision.clone() {
        Decision::Approve {
            version,
            changes: false,
        } => ClientMessage::ApprovePage(ApprovePage {
            request,
            space,
            panel,
            version,
        }),
        Decision::Approve {
            version,
            changes: true,
        } => ClientMessage::AllowPageChanges(AllowPageChanges {
            request,
            space,
            panel,
            version,
        }),
        Decision::Revoke => ClientMessage::RevokePage(RevokePage {
            request,
            space,
            panel,
        }),
    }
}

pub(super) struct TauriPageSink<R: Runtime>(pub(super) AppHandle<R>);

impl<R: Runtime> PageSink for TauriPageSink<R> {
    fn page(&self, event: PageEvent) {
        if let Err(err) = self.0.emit(WEB_PAGE_EVENT, event) {
            eprintln!("could not emit {WEB_PAGE_EVENT}: {err}");
        }
    }
}

/// Hands a host's page traffic to the pages.
pub fn report(pages: &HostReports, host_id: &HostId, native_session: u64, traffic: PageTraffic) {
    let said = match traffic {
        PageTraffic::Connected => FromHost::Connected,
        PageTraffic::Disconnected => FromHost::Disconnected,
        PageTraffic::Changed(change) => FromHost::Changed(change),
        PageTraffic::Files(files) => FromHost::Files(files),
        PageTraffic::Problem(problem) => FromHost::Problem(problem),
        PageTraffic::Data(data) => FromHost::Data(data),
        PageTraffic::Decided(request) => FromHost::Decided(request),
        PageTraffic::Error {
            request,
            code,
            message,
        } => FromHost::Error {
            request,
            code,
            message,
        },
    };
    pages.send(host_id, native_session, said);
}

/// The engine that draws pages over the main window, or one that says there is none.
#[cfg(target_os = "macos")]
pub(super) fn engine(
    app: &AppHandle,
    reports: EngineReports,
    rules: PathBuf,
) -> Box<dyn AppEngine> {
    use crate::pages::mac::{MacEngine, Needs};
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSView;
    use tauri::Manager;

    let (tx, rx) = std::sync::mpsc::channel();
    let main = app.clone();
    let needs = Needs::new(rules);
    // This runs in Tauri's setup, on the main thread, where `with_webview` calls at once.
    let asked = app.get_webview_window("main").map(|window| {
        window.with_webview(move |webview| {
            let view: *mut NSView = webview.inner().cast();
            // SAFETY: on macOS `inner` is the live WKWebView Combine's page is drawn in.
            let view = unsafe { Retained::retain(view) };
            if let (Some(view), Some(mtm)) = (view, MainThreadMarker::new()) {
                let on_main = Box::new(move |call| {
                    // Once the app ends nothing is run any more, and nothing needs to be.
                    let _ = main.run_on_main_thread(call);
                });
                let _ = tx.send(MacEngine::new(view, needs, reports, on_main, mtm));
            }
        })
    });
    match (asked, rx.try_recv()) {
        (Some(Ok(())), Ok(engine)) => Box::new(engine),
        _ => {
            eprintln!("web pages don't work: the main window has no view");
            Box::new(NoEngine)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn engine(_: &AppHandle, _: EngineReports, _: PathBuf) -> Box<dyn AppEngine> {
    Box::new(NoEngine)
}

/// Starts the pages. `queue` is the one the host connections already report to.
pub fn start(
    app: &AppHandle,
    queue: PagesQueue,
    outbound: Arc<Outbound>,
    data_dir: &Path,
    cache_dir: &Path,
) -> PagesService {
    let cache = cache_dir.join("pages");
    let engine = engine(app, queue.engine(), cache.join("rules"));
    PagesService::start(
        queue,
        &PagesDirs {
            cache: cache.join("files"),
            stores: data_dir.join("pages").join("stores.json"),
        },
        Box::new(HostsLink(outbound)),
        Box::new(TauriPageSink(app.clone())),
        engine,
    )
}

fn page(host_id: String, space: String, panel: String) -> PageRef {
    PageRef {
        host: HostId(host_id),
        space,
        panel,
    }
}

/// Opens a panel's page in the tile `opened` names. What becomes of it is told by `web-page`
/// events with that number.
#[tauri::command]
pub fn open_page(
    pages: State<'_, PagesService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    place: Place,
    visible: bool,
) {
    pages.open(page(host_id, space, panel), opened, place, visible);
}

/// Moves a page's view, in the CSS pixels of Combine's own page.
#[tauri::command]
pub fn place_page(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    place: Place,
) {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.place(page, opened, place);
    } else {
        pages.place(page, opened, place);
    }
}

#[tauri::command]
pub fn show_page(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    visible: bool,
) {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.show(page, opened, visible);
    } else {
        pages.show(page, opened, visible);
    }
}

/// Loads a page's newest version from its start.
#[tauri::command]
pub fn reload_page(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
) {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.go(page, opened, Go::Reload);
    } else {
        pages.reload(page, opened);
    }
}

/// Ends a page. Its data stays.
#[tauri::command]
pub fn drop_page(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
) {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.drop_page(page, opened);
    } else {
        pages.drop_page(page, opened);
    }
}

/// Deletes what a page stored in this app, whether it is open or not. An error says why it is all
/// still there, or that this isn't known yet. Not on the main thread, since it waits for the disk.
#[tauri::command(async)]
pub fn clear_page_data(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
) -> Result<(), String> {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.clear(page)
    } else {
        pages.clear(page)
    }
}

/// Gives a page the keyboard, as the user asked with a key.
#[tauri::command]
pub fn focus_page(
    pages: State<'_, PagesService>,
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
) {
    let page = page(host_id, space, panel);
    if is_app(&page) {
        apps.focus(page, opened);
    } else {
        pages.focus(page, opened);
    }
}

/// Gives Combine's own page the keyboard back, for a question the user asked for.
#[tauri::command]
pub fn focus_app(pages: State<'_, PagesService>) {
    pages.focus_app();
}

/// Sends the host what the user decided about a page. A `decided` event answers it.
#[tauri::command]
pub fn decide_page(
    pages: State<'_, PagesService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    decision: Decision,
) {
    pages.decide(page(host_id, space, panel), opened, decision);
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::pages::console::{ConsoleLine, Level};
    use crate::pages::engine::NotSupported;
    use crate::pages::service::{PageState, Problem};

    fn contract() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn the_events_are_the_ones_the_webview_reads() {
        let contract = contract();
        assert_eq!(contract["webPageEvent"], WEB_PAGE_EVENT);
        let version = || "v2".to_owned();
        let states = [
            PageState::Waiting,
            PageState::NotAllowed,
            PageState::Loading {
                version: version(),
                hosts: None,
            },
            PageState::Loading {
                version: version(),
                hosts: Some(Vec::new()),
            },
            PageState::Loaded {
                version: version(),
                hosts: vec!["a.example".to_owned()],
            },
            PageState::Newer { version: version() },
            PageState::Failed {
                problem: Problem::NotSupported {
                    why: NotSupported::Platform,
                },
            },
            PageState::Failed {
                problem: Problem::NotSupported {
                    why: NotSupported::System { needs: 14, has: 13 },
                },
            },
            PageState::Failed {
                problem: Problem::NotEnforced {
                    text: "no rules".to_owned(),
                },
            },
            PageState::Failed {
                problem: Problem::Page {
                    text: "no file".to_owned(),
                },
            },
            PageState::Title {
                title: "Board".to_owned(),
            },
            PageState::Console {
                line: ConsoleLine::new(
                    Level::Refused,
                    "no".to_owned(),
                    Some("a.js".to_owned()),
                    Some(3),
                ),
            },
            PageState::Console {
                line: ConsoleLine::new(Level::Log, "hello".to_owned(), None, None),
            },
            PageState::Link {
                address: "https://example.com/".to_owned(),
            },
            PageState::Crashed,
            PageState::Cleared,
            PageState::Hangs { hangs: true },
            PageState::Pressed,
            PageState::Left,
            PageState::Decided { problem: None },
            PageState::Decided {
                problem: Some("changed".to_owned()),
            },
        ];
        let events: Vec<Value> = states
            .into_iter()
            .map(|event| {
                let event = PageEvent {
                    host: "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c".to_owned(),
                    space: "/work".to_owned(),
                    panel: "board".to_owned(),
                    opened: 3,
                    event,
                };
                serde_json::to_value(event).expect("JSON")
            })
            .collect();
        assert_eq!(Value::Array(events), contract["webPageEvents"]);
    }

    #[test]
    fn the_webviews_place_is_read() {
        let args = contract()["openPageInvoke"]["args"].clone();
        let place: Place = serde_json::from_value(args["place"].clone()).expect("a place");
        let expected = Place {
            x: 1.5,
            y: 40.0,
            width: 480.0,
            height: 320.0,
            under: true,
        };
        assert_eq!(place, expected);
        assert!(serde_json::from_value::<Place>(json!({"x": 1})).is_err());
    }

    #[test]
    fn a_decision_is_the_daemons_message() {
        let page = page("h".to_owned(), "/s".to_owned(), "p".to_owned());
        let decisions: Vec<Decision> =
            serde_json::from_value(contract()["decidePageInvokes"].clone()).expect("decisions");
        let sent: Vec<Value> = decisions
            .iter()
            .map(|decision| {
                serde_json::to_value(decided(&page, decision, RequestId(4))).expect("JSON")
            })
            .collect();
        let named = |kind: &str| json!({"type": kind, "request": 4, "space": "/s", "panel": "p"});
        let mut wanted = [
            named("approve_page"),
            named("allow_page_changes"),
            named("revoke_page"),
        ];
        for message in &mut wanted[..2] {
            message["version"] = json!("v2");
        }
        assert_eq!(sent, wanted);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn combines_shortcuts_are_the_webviews() {
        let ours = crate::pages::mac::shortcuts();
        assert_eq!(json!(ours), contract()["appShortcuts"]);
    }

    #[test]
    fn an_ask_is_the_daemons_message() {
        let page = page("h".to_owned(), "/s".to_owned(), "p".to_owned());
        let ask = Ask::File {
            page: page.clone(),
            version: "v".to_owned(),
            path: "a.js".to_owned(),
        };
        let ClientMessage::ReadPageFile(read) = message(&ask, RequestId(4)) else {
            panic!("not a read");
        };
        let said = (
            read.request.0,
            read.space,
            read.panel,
            read.version,
            read.path,
        );
        let wanted = (4, "/s", "p", "v", "a.js");
        assert_eq!((said.0, &*said.1, &*said.2, &*said.3, &*said.4), wanted);
        let ask = Ask::Version {
            page,
            version: "v".to_owned(),
        };
        assert!(matches!(
            message(&ask, RequestId(5)),
            ClientMessage::PageVersion(PageVersion {
                request: RequestId(5),
                ..
            })
        ));
    }
}
