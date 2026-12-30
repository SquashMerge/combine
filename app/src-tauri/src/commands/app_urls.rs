//! Tauri commands and the event for a space's app URLs (#520), and what ties their pages, their
//! ways and the host connections together.

use std::path::Path;
use std::sync::Arc;

use combine_protocol::{
    AppUrl, AppUrlEntry, AppUrls, ApproveAppUrl, ClientMessage, ErrorCode, HostId, RequestId,
    SaveAppUrls, StartForward,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State};

use super::pages::{engine, PagesFolder, TauriPageSink, APP_STORES};
use crate::forward::service::{
    Blocked as NoWay, ForwardQueue, ForwardService, FromHost, HostReports, Hosts, Way, WayId,
};
use crate::hosts::app_urls::AppUrlTraffic;
use crate::hosts::model::DecimalU64;
use crate::hosts::outbound::{Outbound, RequestKind};
use crate::hosts::service::HostsService;
use crate::hosts::text::display_text;
use crate::pages::address::PageRef;
use crate::pages::apps::{
    app_page, AppState, AppsQueue, AppsService, Blocked, WayNews, WayReports, Ways,
};
use crate::pages::drive::{Drives, TabWays};
use crate::pages::engine::{Go, Place};

/// The event the webview listens on for the spaces' app URLs. What their pages do is told by
/// `web-page` events, as for any page.
pub const APP_URLS_EVENT: &str = "app-urls";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IpcAppUrl {
    name: String,
    url: String,
    ports: Vec<u16>,
}

impl From<IpcAppUrl> for AppUrl {
    fn from(IpcAppUrl { name, url, ports }: IpcAppUrl) -> AppUrl {
        AppUrl { name, url, ports }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcAppUrlEntry {
    #[serde(flatten)]
    app: IpcAppUrl,
    /// It may open; else it waits for the user's click.
    allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcAppUrlsEvent {
    List {
        host_id: String,
        space: String,
        urls: Vec<IpcAppUrlEntry>,
        /// Why the space's settings can't be used.
        problem: Option<String>,
    },
    Saved {
        host_id: String,
        request: DecimalU64,
        approved: bool,
    },
    Approved {
        host_id: String,
        request: DecimalU64,
    },
    Error {
        host_id: String,
        request: DecimalU64,
        code: ErrorCode,
        message: String,
    },
    Disconnected {
        host_id: String,
    },
}

fn list(host_id: String, list: AppUrls) -> IpcAppUrlsEvent {
    let entry = |AppUrlEntry { app, allowed }| IpcAppUrlEntry {
        app: IpcAppUrl {
            name: app.name,
            url: app.url,
            ports: app.ports,
        },
        allowed,
    };
    IpcAppUrlsEvent::List {
        host_id,
        space: list.space,
        // By the same rules as the daemon's: nothing else is ever drawn or opened.
        urls: list
            .urls
            .into_iter()
            .filter(|entry| entry.app.sound().as_ref() == Ok(&entry.app))
            .map(entry)
            .collect(),
        problem: list.problem.map(|problem| display_text(&problem)),
    }
}

/// Hands a host's traffic to the webview and to the ways.
pub fn report<R: Runtime>(
    app: &AppHandle<R>,
    ways: Option<&HostReports>,
    host_id: &HostId,
    native_session: u64,
    traffic: AppUrlTraffic,
) {
    let host = || host_id.0.clone();
    let way = |said| {
        if let Some(ways) = ways {
            ways.send(host_id, native_session, said);
        }
    };
    let event = match traffic {
        AppUrlTraffic::Connected => return way(FromHost::Connected),
        AppUrlTraffic::ForwardStarted(request) => return way(FromHost::Started(request)),
        AppUrlTraffic::ForwardEnded(ended) => return way(FromHost::Ended(ended)),
        AppUrlTraffic::Data(data) => return way(FromHost::Data(data)),
        AppUrlTraffic::Room(room) => return way(FromHost::Room(room)),
        AppUrlTraffic::Arrived(bytes) => return way(FromHost::Arrived(bytes)),
        AppUrlTraffic::ProgramEnded(stream) => return way(FromHost::ProgramEnded(stream)),
        AppUrlTraffic::Closed(closed) => return way(FromHost::Closed(closed)),
        AppUrlTraffic::Disconnected => {
            way(FromHost::Disconnected);
            IpcAppUrlsEvent::Disconnected { host_id: host() }
        }
        AppUrlTraffic::List(urls) => list(host(), urls),
        AppUrlTraffic::Saved { request, approved } => IpcAppUrlsEvent::Saved {
            host_id: host(),
            request: request.into(),
            approved,
        },
        AppUrlTraffic::Approved(request) => IpcAppUrlsEvent::Approved {
            host_id: host(),
            request: request.into(),
        },
        AppUrlTraffic::Error {
            request,
            code,
            message,
        } => {
            // Whose request it was tells which of the two has a use for it.
            way(FromHost::Refused {
                request,
                code,
                message: message.clone(),
            });
            IpcAppUrlsEvent::Error {
                host_id: host(),
                request: request.into(),
                code,
                message,
            }
        }
    };
    if let Err(err) = app.emit(APP_URLS_EVENT, event) {
        eprintln!("could not emit {APP_URLS_EVENT}: {err}");
    }
}

pub(super) struct Connections {
    pub(super) outbound: Arc<Outbound>,
    pub(super) is_local: Box<dyn Fn(&HostId) -> bool + Send + Sync>,
}

impl Hosts for Connections {
    fn is_this_mac(&self, host: &HostId) -> bool {
        (self.is_local)(host)
    }

    fn start(&self, host: &HostId, session: u64, space: &str, app: &AppUrl) -> Option<RequestId> {
        self.outbound
            .ask_in(host, session, RequestKind::AppUrl, |request| {
                ClientMessage::StartForward(StartForward {
                    request,
                    space: space.to_owned(),
                    url: app.url.clone(),
                    ports: app.ports.clone(),
                })
            })
            .ok()
    }

    fn send(&self, host: &HostId, session: u64, message: ClientMessage) -> bool {
        self.outbound.send_in(host, session, message).is_ok()
    }
}

/// The ways of every app URL's page: the user's tabs, and the agents' hidden pages, which share a
/// port with a tab of the same host.
#[derive(Clone)]
pub struct Forwards(Arc<ForwardService>);

impl Forwards {
    /// `queue` is the one the host connections already report to, `pages` the services that ask
    /// for ways. Each hears of all, and knows its own by their numbers.
    pub fn start(queue: ForwardQueue, hosts: &HostsService, pages: Vec<WayReports>) -> Forwards {
        let connections = Connections {
            outbound: hosts.outbound(),
            is_local: Box::new(hosts.is_local()),
        };
        Forwards(Arc::new(ForwardService::start(
            queue,
            Arc::new(connections),
            Box::new(move |WayId(way), what| {
                let what = news(what);
                for reports in &pages {
                    reports.send(way, what.clone());
                }
            }),
        )))
    }
}

impl Ways for Forwards {
    fn open(&self, page: &PageRef, app: &AppUrl) -> u64 {
        let (host, space) = (page.host.clone(), page.space.clone());
        self.0.open(host, space, app.clone()).0
    }

    fn close(&self, way: u64) {
        self.0.close(WayId(way));
    }

    fn left(&self, way: u64) {
        self.0.left(WayId(way));
    }
}

fn news(way: Way) -> WayNews {
    match way {
        Way::Waiting => WayNews::Waiting,
        Way::Open => WayNews::Open,
        Way::NobodyAnswers => WayNews::NobodyAnswers,
        Way::Blocked(why) => WayNews::Blocked(match why {
            NoWay::Taken { port, by } => Blocked::Taken(AppState::PortTaken { port, by }),
            NoWay::OtherHost { port, host, stays } => Blocked::Taken(AppState::PortOfHost {
                port,
                host: host.0,
                stays,
            }),
            NoWay::NotAllowed { port } => Blocked::For(AppState::PortNotAllowed { port }),
            NoWay::Removed => Blocked::For(AppState::Removed),
            NoWay::NotApproved => Blocked::For(AppState::NotApproved),
            NoWay::Failed(text) => Blocked::For(AppState::Failed { text }),
        }),
    }
}

/// Starts the user's tabs of app URLs.
pub fn start(
    app: &AppHandle,
    pages: AppsQueue,
    ways: Forwards,
    drives: Drives,
    folder: &PagesFolder,
    cache_dir: &Path,
) -> AppsService {
    let engine = engine(
        app,
        pages.engine(),
        cache_dir.join("pages").join("app-rules"),
        folder,
    );
    AppsService::start(
        pages,
        folder.list(APP_STORES).as_deref(),
        Box::new(TabWays { ways, drives }),
        Box::new(TauriPageSink(app.clone())),
        engine,
    )
}

/// Replaces a space's app URLs, provided the host still has the `expected` ones. What the user
/// typed may open at once. An `app-urls` event answers with the request ID this returns.
#[tauri::command]
pub fn save_app_urls(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    expected: Vec<IpcAppUrl>,
    urls: Vec<IpcAppUrl>,
) -> Result<DecimalU64, String> {
    let of = |urls: Vec<IpcAppUrl>| urls.into_iter().map(AppUrl::from).collect();
    let (expected, urls) = (of(expected), of(urls));
    ask(&service.outbound(), host_id, |request| {
        ClientMessage::SaveAppUrls(SaveAppUrls {
            request,
            space,
            expected,
            urls,
        })
    })
}

/// Lets an app URL that came with the project open, as the user saw it.
#[tauri::command]
pub fn approve_app_url(
    service: State<'_, HostsService>,
    host_id: String,
    space: String,
    url: String,
    ports: Vec<u16>,
) -> Result<DecimalU64, String> {
    ask(&service.outbound(), host_id, |request| {
        ClientMessage::ApproveAppUrl(ApproveAppUrl {
            request,
            space,
            url,
            ports,
        })
    })
}

fn ask(
    outbound: &Outbound,
    host_id: String,
    build: impl FnOnce(RequestId) -> ClientMessage,
) -> Result<DecimalU64, String> {
    outbound
        .send(&HostId(host_id), RequestKind::AppUrl, build)
        .map(Into::into)
        .map_err(|error| error.to_string())
}

/// Opens an app URL's page in the tile `opened` names. `web-page` events with that number, and
/// `app/` before the URL as their panel, tell what becomes of it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn open_app_url(
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    url: String,
    ports: Vec<u16>,
    opened: u32,
    place: Place,
    visible: bool,
) -> Result<(), String> {
    let app = AppUrl::parse("app", &url, &ports).map_err(|error| error.to_string())?;
    let page = app_page(HostId(host_id), space, &url);
    apps.open(page, app, opened, place, visible);
    Ok(())
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Back,
    Forward,
}

/// Goes back or forward in an app URL's page.
#[tauri::command]
pub fn step_app_url(
    apps: State<'_, AppsService>,
    host_id: String,
    space: String,
    url: String,
    opened: u32,
    step: Step,
) {
    let to = match step {
        Step::Back => Go::Back,
        Step::Forward => Go::Forward,
    };
    apps.go(app_page(HostId(host_id), space, &url), opened, to);
}

/// Deletes what the page of an app URL stored in this app, since the user removed the URL.
#[tauri::command]
pub fn forget_app_url(apps: State<'_, AppsService>, host_id: String, space: String, url: String) {
    apps.forget(app_page(HostId(host_id), space, &url));
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::forward::listen::free_port;
    use crate::pages::service::{PageEvent, PageState};

    fn contract() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    struct Yes;

    impl Hosts for Yes {
        fn is_this_mac(&self, host: &HostId) -> bool {
            host.0 == "here"
        }
        fn start(&self, _: &HostId, _: u64, _: &str, app: &AppUrl) -> Option<RequestId> {
            // Each way here has a further port of its own.
            Some(RequestId(u64::from(app.ports[0])))
        }
        fn send(&self, _: &HostId, _: u64, _: ClientMessage) -> bool {
            true
        }
    }

    /// Of two hosts, one of them this computer, the second doesn't get the port while the first
    /// one's page may be there, whether they are the user's tabs or agents' hidden pages.
    #[test]
    fn a_closed_page_keeps_its_port_from_another_host_until_it_is_gone() {
        for (first, second) in [("here", "a"), ("a", "here"), ("a", "b")] {
            for tabs in [[true, true], [true, false], [false, true], [false, false]] {
                kept(first, second, tabs);
            }
        }
    }

    fn kept(first: &str, second: &str, [first_tab, second_tab]: [bool; 2]) {
        let host = |name: &str| HostId(name.to_owned());
        let queue = ForwardQueue::default();
        let reports = queue.hosts();
        let (tell, told) = std::sync::mpsc::channel();
        let tell = std::sync::Mutex::new(tell);
        let sink = Box::new(move |way, what| tell.lock().unwrap().send((way, what)).unwrap());
        let ways = Forwards(Arc::new(ForwardService::start(queue, Arc::new(Yes), sink)));
        let of_tabs = TabWays {
            ways: ways.clone(),
            drives: Drives::default(),
        };
        let of = |tab: bool| -> &dyn Ways {
            if tab {
                &of_tabs
            } else {
                &ways
            }
        };
        for name in [first, second] {
            reports.send(&host(name), 1, FromHost::Connected);
        }
        let port = free_port();
        // What comes of a way: the request's number is that of a further port of its own.
        let open = |on: &str, tab: bool| {
            let further = free_port();
            let url = AppUrl::parse("app", &format!("http://localhost:{port}"), &[further]);
            let url = url.unwrap();
            let way = of(tab).open(&app_page(host(on), "/s".to_owned(), &url.url), &url);
            let next = || {
                told.recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap()
            };
            assert_eq!(next(), (WayId(way), Way::Waiting));
            let yes = FromHost::Started(RequestId(u64::from(further)));
            reports.send(&host(on), 1, yes);
            let (of, what) = next();
            assert_eq!(of, WayId(way));
            (way, what)
        };
        let case = format!("{first} (tab: {first_tab}), then {second} (tab: {second_tab})");
        let (way, what) = open(first, first_tab);
        assert_eq!(what, Way::Open, "{case}");
        of(first_tab).close(way);
        let (refused, what) = open(second, second_tab);
        let held = NoWay::OtherHost {
            port,
            host: host(first),
            stays: false,
        };
        assert_eq!(what, Way::Blocked(held), "{case}");
        of(second_tab).close(refused);
        of(first_tab).left(way);
        let (_, what) = open(second, second_tab);
        assert_eq!(what, Way::Open, "{case}");
    }

    #[test]
    fn the_events_and_arguments_are_the_ones_the_webview_has() {
        let contract = contract();
        assert_eq!(contract["appUrlsEvent"], APP_URLS_EVENT);
        let host = || "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c".to_owned();
        let entry = |name: &str, url: &str, ports: &[u16], allowed| AppUrlEntry {
            app: AppUrl {
                name: name.to_owned(),
                url: url.to_owned(),
                ports: ports.to_vec(),
            },
            allowed,
        };
        let urls = AppUrls {
            space: "/work".to_owned(),
            urls: vec![
                entry("Shop", "http://localhost:3000/", &[4000], true),
                entry("Admin", "https://127.0.0.1/", &[], false),
                // A daemon's word isn't taken for an address of another machine.
                entry("Evil", "http://example.com/", &[], true),
            ],
            problem: None,
        };
        let broken = AppUrls {
            space: "/work".to_owned(),
            urls: Vec::new(),
            problem: Some("settings.json isn't JSON".to_owned()),
        };
        let events = [
            list(host(), urls),
            list(host(), broken),
            IpcAppUrlsEvent::Saved {
                host_id: host(),
                request: DecimalU64(7),
                approved: true,
            },
            IpcAppUrlsEvent::Approved {
                host_id: host(),
                request: DecimalU64(8),
            },
            IpcAppUrlsEvent::Error {
                host_id: host(),
                request: DecimalU64(9),
                code: ErrorCode::SettingConflict,
                message: "it changed".to_owned(),
            },
            IpcAppUrlsEvent::Disconnected { host_id: host() },
        ];
        assert_eq!(json!(events), contract["appUrlsEvents"]);
        let port = 3000;
        let states = [
            AppState::NobodyAnswers,
            AppState::PortTaken {
                port,
                by: Some("node".to_owned()),
            },
            AppState::PortTaken { port, by: None },
            AppState::PortOfHost {
                port,
                host: host(),
                stays: false,
            },
            AppState::PortOfHost {
                port,
                host: host(),
                stays: true,
            },
            AppState::PortNotAllowed { port: 80 },
            AppState::Removed,
            AppState::NotApproved,
            AppState::Certificate,
            AppState::Failed {
                text: "timed out".to_owned(),
            },
            AppState::At {
                address: "http://localhost:3000/cart".to_owned(),
                back: true,
                forward: false,
            },
        ];
        let page = app_page(HostId(host()), "/work".to_owned(), "http://localhost:3000/");
        let states = states.map(|app| PageEvent {
            host: page.host.0.clone(),
            space: page.space.clone(),
            panel: page.panel.clone(),
            opened: 3,
            event: PageState::App { app },
        });
        assert_eq!(json!(states), contract["appPageEvents"]);
        let sent = &contract["saveAppUrlsInvoke"]["args"]["urls"];
        let sent: Vec<IpcAppUrl> = serde_json::from_value(sent.clone()).expect("the arguments");
        assert_eq!(sent.len(), 1);
        for step in ["back", "forward"] {
            assert!(serde_json::from_value::<Step>(json!(step)).is_ok());
        }
    }
}
