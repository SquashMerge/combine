//! Tauri commands and the event for web pages, and what the pages need of the rest of the app:
//! the host connections, the window, and the folders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use combine_protocol::{
    AllowPageChanges, AppUsed, ApprovePage, ClientMessage, GetPanelResult, HostId, LoadPageData,
    PageDataPart, PageDriven, PagePart, PageVersion, PanelRefreshProvenance, ReadPageFile,
    RequestId, RequestPanelRefresh, RevokePage, SavePageData,
};
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Emitter, Runtime, State};

use crate::hosts::outbound::{Outbound, RequestKind};
use crate::hosts::service::HostsService;
use crate::hosts::web_pages::PageTraffic;
use crate::pages::address::{PageRef, Record};
use crate::pages::apps::{is_app, AppsQueue, AppsService, Ways};
use crate::pages::drive::watch::{Look, Looked, Over, Tests};
use crate::pages::drive::{CopySlot, DriveLink, Drives, PageHosts, Times};
use crate::pages::engine::{AppEngine, Go, InSight, NoEngine, Place, ViewId};
use crate::pages::fetch::Ask;
use crate::pages::needs::PagesHandle;
use crate::pages::results::{Pull, Refresh};
use crate::pages::sdk;
use crate::pages::service::{
    Decision, EngineReports, FromHost, Link, PageEvent, PageSink, PagesDirs, PagesQueue,
    PagesService, Undone,
};

/// The event the webview listens on for everything about its open pages.
pub const WEB_PAGE_EVENT: &str = "web-page";
/// The event with the agents' test copies, all of them, whenever one changes.
pub const AGENT_TESTS_EVENT: &str = "agent-tests";

#[derive(Clone)]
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

    fn data(
        &self,
        page: &PageRef,
        session: u64,
        record: &Record,
        ask: &sdk::Ask,
    ) -> Option<RequestId> {
        self.0
            .ask_in(&page.host, session, RequestKind::Page, |request| {
                data(page, record, ask, request)
            })
            .ok()
    }

    fn result(&self, page: &PageRef, pull: &Pull) -> Option<RequestId> {
        self.0
            .ask_in(&page.host, pull.session, RequestKind::Page, |request| {
                ClientMessage::GetPanelResult(GetPanelResult {
                    request,
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    result_id: pull.result,
                })
            })
            .ok()
    }

    fn refresh(&self, page: &PageRef, refresh: &Refresh) -> Option<RequestId> {
        self.0
            .ask_in(&page.host, refresh.session, RequestKind::Page, |request| {
                ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                    request,
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    result_id: Some(refresh.result),
                    revision: None,
                    target_generation: refresh.target,
                    provenance: PanelRefreshProvenance::Automatic,
                })
            })
            .ok()
    }

    fn part(&self, host: &HostId, session: u64, request: RequestId, bytes: Vec<u8>) -> bool {
        let part = ClientMessage::PageDataPart(PageDataPart { request, bytes });
        self.0.send_in(host, session, part).is_ok()
    }
}

fn data(page: &PageRef, record: &Record, ask: &sdk::Ask, request: RequestId) -> ClientMessage {
    let (space, panel) = (page.space.clone(), page.panel.clone());
    let Record { key, edition } = record.clone();
    match ask {
        sdk::Ask::Load => ClientMessage::LoadPageData(LoadPageData {
            request,
            space,
            panel,
            key,
            edition,
        }),
        sdk::Ask::Save(text) => ClientMessage::SavePageData(SavePageData {
            request,
            space,
            panel,
            key,
            edition,
            size: text.len() as u64,
        }),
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

/// The way back to the hosts for what agents do with pages.
struct AgentsLink {
    outbound: Arc<Outbound>,
    is_local: Box<dyn Fn(&HostId) -> bool + Send>,
}

impl DriveLink for AgentsLink {
    fn part(&self, host: &HostId, session: u64, part: PagePart) -> bool {
        let part = ClientMessage::PagePart(part);
        self.outbound.send_in(host, session, part).is_ok()
    }

    fn driven(&self, host: &HostId, session: u64, driven: PageDriven) {
        let sent = self
            .outbound
            .send_in(host, session, ClientMessage::PageDriven(driven));
        if let Err(error) = sent {
            eprintln!("an agent's page: its answer wasn't sent: {error}");
        }
    }

    fn opens_ports(&self, host: &HostId) -> bool {
        !(self.is_local)(host)
    }
}

/// Starts the agents' test copies of pages, each a page of a service of its own, beside `shown`,
/// the pages the user has open. There are as many copies as `apps` has queues, for the hidden
/// pages of apps, which get their ways from `ways`. `engine` gives an engine with its folder.
pub fn start_drives(
    engine: &dyn Fn(EngineReports, PathBuf) -> Box<dyn AppEngine>,
    drives: &Drives,
    shown: PagesHandle,
    hosts: &HostsService,
    apps: Vec<AppsQueue>,
    ways: &(impl Ways + Clone + 'static),
    cache_dir: &Path,
) {
    let link = HostsLink(hosts.outbound());
    let slots = apps.into_iter().enumerate().map(|(slot, app_queue)| {
        let queue = PagesQueue::default();
        let hosts = queue.hosts();
        let cache = cache_dir.join("page-copies").join(slot.to_string());
        let drawn = engine(queue.engine(), cache.join("rules"));
        let dirs = PagesDirs {
            cache: cache.join("files"),
            stores: None,
        };
        let sink = Box::new(drives.sink(slot));
        let service = PagesService::start(queue, &dirs, Box::new(link.clone()), sink, drawn);
        let drawn = engine(app_queue.engine(), cache.join("app-rules"));
        let (ways, sink) = (Box::new(ways.clone()), Box::new(drives.sink(slot)));
        CopySlot {
            service,
            hosts,
            apps: Some(AppsService::start(app_queue, None, ways, sink, drawn)),
        }
    });
    let agents = AgentsLink {
        outbound: hosts.outbound(),
        is_local: Box::new(hosts.is_local()),
    };
    drives.start(slots.collect(), shown, Box::new(agents), Times::default());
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
pub fn report(pages: &PageHosts, host_id: &HostId, native_session: u64, traffic: PageTraffic) {
    let said = match traffic {
        PageTraffic::Drive(ask) => return pages.drives.ask(host_id, native_session, ask),
        PageTraffic::StopDrive(run) => return pages.drives.stop_run(host_id, run),
        PageTraffic::AgentGone(agent) => return pages.drives.agent_gone(host_id, agent),
        PageTraffic::PartArrived(run) => return pages.drives.arrived(host_id, native_session, run),
        PageTraffic::Connected => FromHost::Connected,
        PageTraffic::Disconnected => FromHost::Disconnected,
        PageTraffic::Changed(change) => FromHost::Changed(change),
        PageTraffic::Files(files) => FromHost::Files(files),
        PageTraffic::Problem(problem) => FromHost::Problem(problem),
        PageTraffic::Data(data) => FromHost::Data(data),
        PageTraffic::Result(result) => FromHost::Result(result),
        PageTraffic::Decided(request) => FromHost::Decided(request),
        PageTraffic::Arrived(request) => FromHost::Arrived(request),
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

/// The lists of the pages' stores and of the app URLs', in the pages' folder.
const PAGE_STORES: &str = "stores.json";
pub(super) const APP_STORES: &str = "app-stores.json";

/// The folder of the app's data that says which store each page has, and on Linux has the stores.
pub struct PagesFolder {
    path: PathBuf,
    /// This Combine's right to it, or why it hasn't got it. macOS keeps the stores by itself.
    #[cfg(target_os = "linux")]
    owned: Result<crate::pages::linux::owner::Owned, String>,
}

impl PagesFolder {
    /// To be kept for as long as the app runs.
    pub fn take(data_dir: &Path) -> PagesFolder {
        let path = data_dir.join("pages");
        PagesFolder {
            #[cfg(target_os = "linux")]
            owned: crate::pages::linux::owner::own(&path, std::time::Duration::from_secs(3))
                .inspect(|owned| owned.tidy(&[PAGE_STORES, APP_STORES]))
                .inspect_err(|why| eprintln!("web pages don't work: {why}")),
            path,
        }
    }

    /// Where a list of stores is. None when it isn't this Combine's to read.
    pub(super) fn list(&self, name: &str) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        let is_ours = self.owned.is_ok();
        #[cfg(target_os = "macos")]
        let is_ours = true;
        is_ours.then(|| self.path.join(name))
    }

    /// The engine of a Combine that hasn't got the folder.
    #[cfg(target_os = "linux")]
    fn refusing(&self, reports: &EngineReports) -> Option<Box<dyn AppEngine>> {
        let why = self.owned.as_ref().err()?.clone();
        let reports = reports.clone();
        Some(Box::new(crate::pages::linux::owner::Refusing {
            why,
            reports,
        }))
    }
}

/// The engine that draws pages over the main window, or one that says there is none.
#[cfg(target_os = "macos")]
pub(super) fn engine(
    app: &AppHandle,
    reports: EngineReports,
    rules: PathBuf,
    _: &PagesFolder,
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

#[cfg(target_os = "linux")]
pub(super) fn engine(
    app: &AppHandle,
    reports: EngineReports,
    rules: PathBuf,
    folder: &PagesFolder,
) -> Box<dyn AppEngine> {
    use crate::pages::linux::{LinuxEngine, Needs};
    use tauri::Manager;

    if let Some(refusing) = folder.refusing(&reports) {
        return refusing;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let main = app.clone();
    let needs = Needs::new(folder.path.clone(), rules);
    // This runs in Tauri's setup, on the main thread, where `with_webview` calls at once.
    let asked = app.get_webview_window("main").map(|window| {
        window.with_webview(move |webview| {
            let on_main = Box::new(move |call| {
                // Once the app ends nothing is run any more, and nothing needs to be.
                let _ = main.run_on_main_thread(call);
            });
            let _ = tx.send(LinuxEngine::new(&webview.inner(), needs, reports, on_main));
        })
    });
    match (asked, rx.try_recv()) {
        (Some(Ok(())), Ok(Ok(engine))) => Box::new(engine),
        (_, Ok(Err(why))) => {
            eprintln!("web pages don't work: {why}");
            Box::new(NoEngine)
        }
        _ => {
            eprintln!("web pages don't work: the main window has no view");
            Box::new(NoEngine)
        }
    }
}

/// Starts the pages. `queue` is the one the host connections already report to.
pub fn start(
    app: &AppHandle,
    queue: PagesQueue,
    outbound: Arc<Outbound>,
    folder: &PagesFolder,
    cache_dir: &Path,
) -> PagesService {
    let cache = cache_dir.join("pages");
    let engine = engine(app, queue.engine(), cache.join("rules"), folder);
    let sink = Box::new(TauriPageSink(app.clone()));
    start_drawn(queue, outbound, folder, &cache, sink, engine)
}

fn start_drawn(
    queue: PagesQueue,
    outbound: Arc<Outbound>,
    folder: &PagesFolder,
    cache: &Path,
    sink: Box<dyn PageSink>,
    engine: Box<dyn AppEngine>,
) -> PagesService {
    let dirs = PagesDirs {
        cache: cache.join("files"),
        stores: folder.list(PAGE_STORES),
    };
    PagesService::start(queue, &dirs, Box::new(HostsLink(outbound)), sink, engine)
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

/// Tells the pages how Combine looks.
#[tauri::command]
pub fn page_theme(pages: State<'_, PagesService>, drives: State<'_, Drives>, theme: sdk::Theme) {
    drives.theme(&theme);
    pages.theme(theme);
}

/// Tells the plugins' pages what is selected in a space now, as JSON by key. Each hears of the keys
/// it follows alone.
#[tauri::command]
pub fn page_selection(
    pages: State<'_, PagesService>,
    host_id: String,
    space: String,
    values: BTreeMap<String, String>,
    number: u64,
) {
    pages.selection(HostId(host_id), space, values, number);
}

/// The window watches another space, or the same one anew.
#[tauri::command]
pub fn page_watch(pages: State<'_, PagesService>, number: u64) {
    pages.watch(number);
}

/// Answers a `select` or `ask` event of a page: nothing, or why it came to nothing.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn page_acted(
    pages: State<'_, PagesService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    view: u64,
    call: u64,
    problem: Option<Undone>,
) {
    let done = problem.map_or(Ok(()), Err);
    pages.acted(
        page(host_id, space, panel),
        opened,
        ViewId(view),
        call,
        done,
    );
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

/// The same, but only from this view of a page, which asked for something the user goes on with there.
#[tauri::command]
pub fn unfocus_page(
    pages: State<'_, PagesService>,
    host_id: String,
    space: String,
    panel: String,
    opened: u32,
    view: u64,
) {
    pages.unfocus(page(host_id, space, panel), opened, ViewId(view));
}

/// The user clicked or typed in Combine. An agent that tries a page asks the app used last.
#[tauri::command]
pub fn app_used(hosts: State<'_, HostsService>) {
    hosts
        .outbound()
        .tell_all(&ClientMessage::AppUsed(AppUsed {}));
}

/// Ends what an agent does in the page the user has open. It leaves the page alone for a while.
#[tauri::command]
pub fn stop_page_drive(drives: State<'_, Drives>, host_id: String, space: String, panel: String) {
    drives.stop_shown(&page(host_id, space, panel));
}

/// Tells the webview of the agents' test copies from now on.
pub fn tell_of_tests<R: Runtime>(app: AppHandle<R>, drives: &Drives) {
    drives.watched_by(move |tests| {
        if let Err(err) = app.emit(AGENT_TESTS_EVENT, tests) {
            eprintln!("could not emit {AGENT_TESTS_EVENT}: {err}");
        }
    });
}

/// The agents' test copies there are now.
#[tauri::command]
pub fn agent_tests(drives: State<'_, Drives>) -> Tests {
    drives.tests()
}

/// Has a picture of an agent's test copy taken, for the window that shows it, and waits for it. Nothing
/// else has one taken to be shown, so without that window there is none. The answer begins with what
/// came of it, one byte ([`LookedAt`]), and for how many milliseconds there is no other, four bytes with
/// the highest first. A picture's number follows, four bytes too, and its JPEG.
#[tauri::command]
pub async fn look_at_test(
    drives: State<'_, Drives>,
    test: u32,
    seen: u32,
) -> Result<Response, String> {
    let drives = drives.inner().clone();
    let looked = tauri::async_runtime::spawn_blocking(move || drives.look_at(test, seen));
    looked
        .await
        .map(|look| Response::new(framed(look)))
        .map_err(|err| err.to_string())
}

/// Combine's own page loads anew. The copy it showed is hidden at once, in this step of the main thread: the
/// new page knows nothing of it, and may have a hole there for a page of the user's.
pub fn app_loaded(drives: &Drives) {
    let turn = drives.app_loaded();
    #[cfg(target_os = "macos")]
    crate::pages::mac::hide_live_now(turn);
    #[cfg(not(target_os = "macos"))]
    let _ = turn;
}

/// Shows an agent's test copy itself at a place of Combine's page, or none any more. `done` gets one
/// word, once the view is moved: whether that copy is at that very place. Until then it may be where it
/// was. When not, there is none, unless a later call has it so. On the main thread, so that the calls
/// keep their order, which waiting for the answer here would not.
#[tauri::command]
pub fn watch_test(
    drives: State<'_, Drives>,
    test: Option<u32>,
    place: Option<Place>,
    done: Channel<bool>,
) {
    let in_sight = InSight::new(move |live| {
        // A page that is gone hears nothing.
        let _ = done.send(live);
    });
    drives.watch(test.zip(place.filter(Place::is_sound)), in_sight);
}

#[repr(u8)]
enum LookedAt {
    Same,
    Picture,
    Nothing,
    Over,
}

fn framed(look: Result<Look, Over>) -> Vec<u8> {
    let Ok(Look { what, again }) = look else {
        return vec![LookedAt::Over as u8, 0, 0, 0, 0];
    };
    let again = u32::try_from(again.as_micros().div_ceil(1000)).unwrap_or(u32::MAX);
    let kind = match what {
        Looked::Same => LookedAt::Same,
        Looked::Picture(_) => LookedAt::Picture,
        Looked::Nothing => LookedAt::Nothing,
    };
    let mut bytes = vec![kind as u8];
    bytes.extend(again.to_be_bytes());
    if let Looked::Picture((number, jpeg)) = what {
        bytes.extend(number.to_be_bytes());
        bytes.extend(jpeg.iter());
    }
    bytes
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
    use crate::pages::service::{Asker, PageState, Problem};

    fn contract() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    /// The pages the user has open and the agents' copies, started as the app starts them.
    #[cfg(target_os = "linux")]
    mod started {
        use super::*;
        use crate::commands::terminals::TauriTerminalSink;
        use crate::hosts::model::HostsSnapshot;
        use crate::hosts::service::{ServiceDeps, SnapshotSink};
        use crate::hosts::session::LayoutSink;
        use crate::hosts::spawn::{SpawnReply, SpawnSink};
        use combine_protocol::{AppUrl, ErrorCode, LayoutSnapshot};
        use std::fs;

        struct Ignore;
        impl PageSink for Ignore {
            fn page(&self, _: PageEvent) {}
        }
        impl LayoutSink for Ignore {
            fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
            fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
            fn layout_disconnected(&self, _: &HostId) {}
        }
        impl SpawnSink for Ignore {
            fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
        }
        impl SnapshotSink for Ignore {
            fn publish(&self, _: &HostsSnapshot) {}
        }
        #[derive(Clone)]
        struct NoWays;
        impl Ways for NoWays {
            fn open(&self, _: &PageRef, _: &AppUrl) -> u64 {
                0
            }
            fn close(&self, _: u64) {}
            fn left(&self, _: u64) {}
        }

        pub struct Started {
            pub pages: PagesService,
            _drives: Drives,
            _hosts: HostsService,
        }

        type Draws<'a> = &'a dyn Fn(EngineReports, PathBuf) -> Box<dyn AppEngine>;

        pub fn start(data: &Path, folder: &PagesFolder, engine: Draws) -> Started {
            let deps = ServiceDeps::system(
                Arc::new(Ignore),
                Arc::new(Ignore),
                Arc::new(TauriTerminalSink::default()),
            );
            let hosts = HostsService::start(data, deps, Arc::new(Ignore));
            let cache = data.join("cache");
            let queue = PagesQueue::default();
            let drawn = engine(queue.engine(), PathBuf::new());
            let shown = cache.join("pages");
            let sink = Box::new(Ignore);
            let pages = start_drawn(queue, hosts.outbound(), folder, &shown, sink, drawn);
            let drives = Drives::default();
            let apps = vec![AppsQueue::default()];
            let handle = pages.handle();
            start_drives(engine, &drives, handle, &hosts, apps, &NoWays, &cache);
            Started {
                pages,
                _drives: drives,
                _hosts: hosts,
            }
        }

        /// Files that a Combine that runs is writing: of a page the user has open, and of a copy.
        pub fn unfinished(data: &Path) -> [PathBuf; 2] {
            let name = format!("{}.new", "a".repeat(64));
            ["pages/files", "page-copies/0/files"].map(|folder| {
                let folder = data.join("cache").join(folder);
                fs::create_dir_all(&folder).expect("a folder");
                let file = folder.join(&name);
                fs::write(&file, "half").expect("a file");
                file
            })
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_combine_without_the_pages_leaves_the_files_of_the_one_that_has_them() {
        let data = combined::testing::ShortTempDir::new();
        let [shown, copies] = started::unfinished(data.path());
        let start = |folder: &PagesFolder| {
            // One that has the folder draws nothing here, which is no matter to the files.
            let draws = |reports: EngineReports, _: PathBuf| {
                let refusing = folder.refusing(&reports);
                refusing.unwrap_or_else(|| Box::new(NoEngine) as Box<dyn AppEngine>)
            };
            started::start(data.path(), folder, &draws)
        };
        let page = page("h".to_owned(), "/s".to_owned(), "p".to_owned());

        let first = PagesFolder::take(data.path());
        let second = PagesFolder::take(data.path());
        assert!(first.owned.is_ok() && second.owned.is_err());
        let refused = start(&second);
        // Its answer comes after all it does at its start.
        let why = refused.pages.clear(page).expect_err("it says why");
        assert!(why.starts_with("Another Combine is running"), "{why}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(shown.exists() && copies.exists());
        drop(refused);

        let has = start(&first);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while shown.exists() || copies.exists() {
            assert!(std::time::Instant::now() < end, "the owner tidies up");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(has);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_start_deletes_what_was_left_unless_another_combine_runs() {
        use crate::pages::address::PageKey;
        use crate::pages::linux::owner::{copies, folder_of};
        use crate::pages::stores::Stores;

        let temp = combined::testing::ShortTempDir::new();
        let pages = temp.path().join("pages");
        // Each list has a store that is used and one that is to go.
        let leave = |round: u32| {
            let mut stays = Vec::new();
            let mut goes = vec![copies(&pages).join("0")];
            for list in [PAGE_STORES, APP_STORES] {
                let mut stores = Stores::load(&pages.join(list));
                let page = page("host".to_owned(), "/space".to_owned(), list.to_owned());
                let key = PageKey::new(&page, &format!("record {round}"));
                let old = stores.of(&page, &key, false).expect("a store");
                stores.renew(&page).expect("a new one");
                let new = stores.of(&page, &key, false).expect("a store");
                goes.push(folder_of(&pages, old));
                stays.push(folder_of(&pages, new));
            }
            for folder in goes.iter().chain(&stays) {
                std::fs::create_dir_all(folder.join("data")).expect("a folder");
            }
            (goes, stays)
        };
        let there = |folders: &[PathBuf]| folders.iter().filter(|one| one.exists()).count();
        let (goes, stays) = leave(1);
        let first = PagesFolder::take(temp.path());
        assert_eq!((there(&goes), there(&stays)), (0, 2));

        let (goes, stays) = leave(2);
        let second = PagesFolder::take(temp.path());
        assert!(second.list(PAGE_STORES).is_none());
        assert_eq!((there(&goes), there(&stays)), (3, 2));
        drop((first, second));
        PagesFolder::take(temp.path());
        assert_eq!((there(&goes), there(&stays)), (0, 2));
    }

    #[test]
    fn the_agents_tests_are_the_ones_the_webview_reads() {
        use crate::pages::drive::watch::{
            Doing, Point, StepKind, Test, TestPage, TestState, TestStep,
        };
        use combine_protocol::TermId;
        let contract = contract();
        assert_eq!(contract["agentTestsEvent"], AGENT_TESTS_EVENT);
        assert_eq!(contract["commands"]["agentTests"], stringify!(agent_tests));
        assert_eq!(contract["commands"]["lookAtTest"], stringify!(look_at_test));
        assert_eq!(contract["commands"]["watchTest"], stringify!(watch_test));
        let host_id = || HostId("6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c".to_owned());
        let since = 1_800_000_000_000;
        let panel = Test {
            id: 7,
            host_id: host_id(),
            space: "/work".to_owned(),
            connection: 3.to_string(),
            agent: 9.to_string(),
            terminal: Some(TermId("hc:t3k".to_owned())),
            agent_name: "builder".to_owned(),
            page: TestPage::Panel {
                panel: "board".to_owned(),
            },
            title: Some("Board".to_owned()),
            width: 1000,
            height: 700,
            live: true,
            doing: Doing {
                state: TestState::Working,
                step: Some(TestStep {
                    number: 2,
                    of: 3,
                    kind: StepKind::Click,
                    on: Some("Save".to_owned()),
                    text: None,
                    characters: None,
                }),
                clicked: Some(Point { x: 10.5, y: 20.0 }),
                since,
            },
        };
        let app = Test {
            id: 8,
            host_id: host_id(),
            space: "/work".to_owned(),
            connection: u64::MAX.to_string(),
            agent: u64::MAX.to_string(),
            terminal: None,
            agent_name: "an agent".to_owned(),
            page: TestPage::App {
                url: "http://localhost:3000/".to_owned(),
            },
            title: None,
            width: 390,
            height: 844,
            live: false,
            doing: Doing {
                since: since + 1,
                ..Doing::default()
            },
        };
        let tests = Tests {
            number: 4,
            tests: vec![panel, app],
        };
        assert_eq!(
            serde_json::to_value(tests).expect("JSON"),
            contract["agentTests"]
        );
    }

    #[test]
    fn what_came_of_a_look_goes_before_the_picture() {
        let look = |what| {
            let again = std::time::Duration::from_millis(900);
            framed(Ok(Look { what, again }))
        };
        assert_eq!(look(Looked::Same), [0, 0, 0, 3, 132]);
        let picture = Looked::Picture((258, std::sync::Arc::new(vec![7, 8])));
        assert_eq!(look(picture), [1, 0, 0, 3, 132, 0, 0, 1, 2, 7, 8]);
        assert_eq!(look(Looked::Nothing), [2, 0, 0, 3, 132]);
        assert_eq!(framed(Err(Over)), [3, 0, 0, 0, 0]);
    }

    #[test]
    fn the_events_are_the_ones_the_webview_reads() {
        let contract = contract();
        assert_eq!(contract["webPageEvent"], WEB_PAGE_EVENT);
        let version = || "v2".to_owned();
        let by = Asker {
            view: 4,
            document: 2,
            watch: 7,
        };
        let states = [
            PageState::Waiting,
            PageState::NotAllowed,
            PageState::Loading {
                version: version(),
                hosts: None,
                view: None,
            },
            PageState::Loading {
                version: version(),
                hosts: Some(Vec::new()),
                view: Some(4),
            },
            PageState::Loaded {
                version: version(),
                hosts: vec!["a.example".to_owned()],
                unsandboxed: false,
            },
            PageState::Loaded {
                version: version(),
                hosts: Vec::new(),
                unsandboxed: true,
            },
            PageState::Newer { version: version() },
            PageState::NotNewer,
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
                problem: Problem::Slow,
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
            PageState::Driven {
                agent: Some("builder".to_owned()),
            },
            PageState::Driven { agent: None },
            PageState::Unsettled { unsettled: true },
            PageState::Select {
                by,
                call: 5,
                key: "issue".to_owned(),
                value: Some(r#"{"id":18446744073709551615}"#.to_owned()),
            },
            PageState::Select {
                by,
                call: 6,
                key: "issue".to_owned(),
                value: None,
            },
            PageState::Refresh { by },
            PageState::Document {
                view: 4,
                document: 2,
            },
            PageState::Ask {
                by,
                call: 7,
                label: "LayoutStore.save".to_owned(),
                text: "calls\nwrite".to_owned(),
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

    #[test]
    fn a_pages_load_and_save_are_the_daemons_messages() {
        let page = page("h".to_owned(), "/s".to_owned(), "p".to_owned());
        let (space, panel, key) = ("/s".to_owned(), "p".to_owned(), "k".to_owned());
        let request = RequestId(4);
        let load = ClientMessage::LoadPageData(LoadPageData {
            request,
            space: space.clone(),
            panel: panel.clone(),
            key: key.clone(),
            edition: Some("e".to_owned()),
        });
        let record = Record {
            key: key.clone(),
            edition: Some("e".to_owned()),
        };
        assert_eq!(data(&page, &record, &sdk::Ask::Load, request), load);
        let save = ClientMessage::SavePageData(SavePageData {
            request,
            space,
            panel,
            key,
            edition: Some("e".to_owned()),
            size: 3,
        });
        let ask = sdk::Ask::Save("[1]".to_owned());
        assert_eq!(data(&page, &record, &ask, request), save);
    }

    #[test]
    fn the_webviews_theme_is_read() {
        let args = contract()["pageThemeInvoke"]["args"].clone();
        let theme: sdk::Theme = serde_json::from_value(args["theme"].clone()).expect("a theme");
        assert!(theme.light);
        let names: Vec<&str> = theme.colors.keys().map(String::as_str).collect();
        let mut wanted = sdk::COLOURS;
        wanted.sort_unstable();
        assert_eq!(names, wanted);
        assert!(theme.other.keys().eq(theme.colors.keys()));
        for (name, value) in &theme.colors {
            assert!(theme.told(1).contains(&format!("\"{name}\":\"{value}\"")));
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn combines_shortcuts_are_the_webviews() {
        #[cfg(target_os = "macos")]
        let ours = crate::pages::mac::shortcuts();
        #[cfg(target_os = "linux")]
        let ours = crate::pages::linux::shortcuts();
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

    /// Everything there is that sends much to a host at once, over a connection that takes nothing:
    /// a key typed then has at most 64 KiB ahead of it, all of them and what is around them counted.
    #[test]
    fn a_typed_key_waits_behind_at_most_64_kib_whoever_sends() {
        use std::io::Write;
        use std::net::TcpStream;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use combine_protocol::{AppUrl, AttachmentId, Input, StreamData, WireMessage};

        use super::super::app_urls::Connections;
        use crate::forward::service::{ForwardQueue, ForwardService, FromHost as FromApps, Way};
        use crate::hosts::outbound::Outgoing;
        use crate::pages::engine::{Picture, ViewEvent};
        use crate::pages::sdk::Ask as FromPage;
        use crate::pages::testing::{page as page_of, DriveRig, Rig, LONG_TIMES};

        const WAIT: Duration = Duration::from_secs(10);
        const MOST: usize = 64 * 1024;

        let host = page_of("p").host;
        let outbound = Arc::new(Outbound::default());
        let (tx, queued) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let next = || match queued.recv_timeout(WAIT).expect("a message") {
            Outgoing::Message(message) => message,
            _ => panic!("no message"),
        };

        // An app URL of the host, open on this Mac.
        let queue = ForwardQueue::default();
        let reports = queue.hosts();
        let (said_tx, said) = mpsc::channel();
        let connections = Connections {
            outbound: Arc::clone(&outbound),
            is_local: Box::new(|_| false),
        };
        let sink = Box::new(move |_, way| drop(said_tx.send(way)));
        let forwards = ForwardService::start(queue, Arc::new(connections), sink);
        reports.send(&host, 1, FromApps::Connected);
        let port = crate::forward::listen::free_port();
        let app = AppUrl::parse("App", &format!("http://localhost:{port}"), &[]).unwrap();
        forwards.open(host.clone(), "/s".to_owned(), app);
        let ClientMessage::StartForward(start) = next() else {
            panic!("no forward");
        };
        reports.send(&host, 1, FromApps::Started(start.request));
        while said.recv_timeout(WAIT).expect("news of the way") != Way::Open {}
        // A page in a tile, and the test copies of two agents.
        let mut rig = Rig::saving(Box::new(HostsLink(Arc::clone(&outbound))));
        let shown = rig.shown("one", &[]);
        let agents = AgentsLink {
            outbound: Arc::clone(&outbound),
            is_local: Box::new(|_| false),
        };
        // They give up on the picture while all of it waits, and still say what was done.
        let times = Times {
            all: Duration::from_secs(2),
            ..LONG_TIMES
        };
        let drives = DriveRig::over(times, Box::new(agents));

        // One of them writes a few bytes at a time, each of which is a frame, with a header of its
        // own.
        std::thread::spawn(move || {
            let mut tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = tab.set_nodelay(true);
            for _ in 0..500 {
                let _ = tab.write_all(b"7");
                std::thread::sleep(Duration::from_micros(200));
            }
            let _ = tab.write_all(&vec![7; 1_000_000]);
        });
        for _ in 0..3 {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                let mut tab = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let _ = tab.write_all(&vec![7; 1_000_000]);
            });
        }
        let ask = FromPage::Save(format!("\"{}\"", "x".repeat(900_000)));
        rig.view(shown, ViewEvent::Asked { call: 1, ask });
        for (slot, run) in [(0, 1), (1, 2)] {
            drives.ask(run, run, "copy", &[]);
            let (view, _) = drives.fetched(slot, "copy", &[]);
            for _ in 0..200 {
                let line = ConsoleLine {
                    level: Level::Log,
                    text: "x".repeat(1_000),
                    source: None,
                    line: None,
                };
                drives.view(slot, view, ViewEvent::Console(line));
            }
            drives.view(slot, view, ViewEvent::Loaded);
            drives.wants_picture(slot)(Some(Picture {
                width: 400,
                height: 300,
                jpeg: vec![7; 500_000],
            }));
        }

        let bytes = |message: &ClientMessage| message.encode().unwrap().len();
        let mut ahead = Vec::new();
        let (mut streams, mut saved, mut answers, mut told) = (0, 0, 0, 0);
        let (mut talks, mut receipts) = (false, 0);
        let mut quiet = Instant::now();
        // Until all of them have sent what they may, and a while longer.
        while told < 2 || quiet.elapsed() < Duration::from_millis(500) {
            assert!(quiet.elapsed() < WAIT, "{streams} {saved} {answers} {told}");
            let message = match queued.recv_timeout(Duration::from_millis(50)) {
                Ok(Outgoing::Message(message)) => message,
                Ok(Outgoing::Receipts) => {
                    receipts += 1;
                    continue;
                }
                _ => continue,
            };
            quiet = Instant::now();
            match &message {
                ClientMessage::StreamData(_) => streams += bytes(&message),
                ClientMessage::PageDataPart(part) => saved += part.bytes.len(),
                ClientMessage::PagePart(part) => answers += part.bytes.len(),
                ClientMessage::PageDriven(_) => told += 1,
                // And its program says as much, a byte at a time.
                ClientMessage::OpenStream(open) if !talks => {
                    talks = true;
                    for _ in 0..2_000 {
                        let bytes = vec![7];
                        let stream = open.stream;
                        let data = StreamData { stream, bytes };
                        reports.send(&host, 1, FromApps::Data(data));
                    }
                }
                _ => {}
            }
            ahead.push(message);
        }
        let key = ClientMessage::Input(Input {
            attachment: AttachmentId(1),
            bytes: b"x".to_vec(),
        });
        outbound.send_untracked(&host, key.clone()).unwrap();
        loop {
            match next() {
                message if message == key => break,
                message => ahead.push(message),
            }
        }
        let all: usize = ahead.iter().map(bytes).sum();
        // Each of them had as much on its way as it may.
        let most = combine_protocol::STREAMS_UP_MAX as usize;
        // A frame carries something, so its header alone doesn't fill the last bytes.
        assert!((most - 13..=most).contains(&streams), "{streams}");
        assert_eq!(saved, combine_protocol::PAGE_SAVE_PART);
        assert_eq!(answers, combine_protocol::PAGE_PART_MAX);
        // What this app says of the bytes that came is one item, of which the writer sends at most
        // two groups of 1 KiB before the key.
        assert_eq!(receipts, 1);
        assert!(all + 2 * 1024 <= MOST, "{all} bytes are ahead of the key");
    }

    /// A tab opens and closes between the host's new connection and the word of it: the new one hears
    /// of its app URL only when the way is stopped in it as well.
    #[test]
    fn an_app_url_is_asked_for_in_the_connection_that_hears_of_its_end() {
        use std::sync::mpsc;
        use std::time::Duration;

        use combine_protocol::AppUrl;

        use super::super::app_urls::Connections;
        use crate::forward::service::{ForwardQueue, ForwardService, FromHost as FromApps, Way};
        use crate::hosts::outbound::Outgoing;

        const WAIT: Duration = Duration::from_secs(10);

        let host = HostId("h".to_owned());
        let outbound = Arc::new(Outbound::default());
        let queue = ForwardQueue::default();
        let reports = queue.hosts();
        let (said_tx, said) = mpsc::channel();
        let connections = Connections {
            outbound: Arc::clone(&outbound),
            is_local: Box::new(|_| false),
        };
        let sink = Box::new(move |way, what| drop(said_tx.send((way, what))));
        let forwards = ForwardService::start(queue, Arc::new(connections), sink);
        let port = crate::forward::listen::free_port();
        let app = AppUrl::parse("App", &format!("http://localhost:{port}"), &[]).unwrap();
        let open = || {
            let way = forwards.open(host.clone(), "/s".to_owned(), app.clone());
            assert_eq!(said.recv_timeout(WAIT), Ok((way, Way::Waiting)));
            way
        };

        let (tx, first) = mpsc::channel();
        let _before = outbound.register(&host, tx);
        reports.send(&host, 1, FromApps::Connected);
        let (tx, second) = mpsc::channel();
        let _after = outbound.register(&host, tx);
        forwards.close(open());
        let stays = open();
        assert_eq!(first.try_iter().count(), 0);
        assert_eq!(second.try_iter().count(), 0);

        reports.send(&host, 2, FromApps::Connected);
        while said.recv_timeout(WAIT).expect("news of the way") != (stays, Way::Waiting) {}
        let asked = second.recv_timeout(WAIT).expect("the way is asked for");
        let Outgoing::Message(ClientMessage::StartForward(start)) = asked else {
            panic!("no forward: {asked:?}");
        };
        forwards.close(stays);
        let Ok(Outgoing::Message(ClientMessage::StopForward(stop))) = second.recv_timeout(WAIT)
        else {
            panic!("not stopped");
        };
        assert_eq!(stop.forward, start.request);
        assert_eq!(second.try_iter().count(), 0);
    }

    /// The host is back before the pages' and the forwards' threads heard that it was away.
    #[test]
    fn nothing_of_a_connection_goes_through_the_one_after_it() {
        use combine_protocol::{AppUrl, PageOutcome, PageRefusal, StreamEnd};
        use std::sync::mpsc;

        use super::super::app_urls::Connections;
        use crate::forward::service::Hosts;
        use crate::hosts::outbound::Outgoing;

        let host = HostId("h".to_owned());
        let outbound = Arc::new(Outbound::default());
        let agents = AgentsLink {
            outbound: Arc::clone(&outbound),
            is_local: Box::new(|_| false),
        };
        let forwards = Connections {
            outbound: Arc::clone(&outbound),
            is_local: Box::new(|_| false),
        };
        let pages = HostsLink(Arc::clone(&outbound));
        let shown = page("h".to_owned(), "/s".to_owned(), "p".to_owned());
        let app = AppUrl::parse("App", "http://localhost:3000", &[]).unwrap();
        // Which of them the connection took, but for what is told of a run.
        let send = |session| {
            let text = sdk::Ask::Save("1".to_owned());
            let record = Record {
                key: "key".to_owned(),
                edition: None,
            };
            let bytes = vec![7];
            let part = PagePart { run: 1, bytes };
            let why = PageRefusal::Busy;
            let outcome = PageOutcome::Refused { why };
            agents.driven(&host, session, PageDriven { run: 1, outcome });
            let end = ClientMessage::StreamEnd(StreamEnd { stream: 1 });
            [
                agents.part(&host, session, part),
                Link::part(&pages, &host, session, RequestId(1), vec![7]),
                forwards.send(&host, session, end),
                // What the part is of, and what the stream is.
                pages.data(&shown, session, &record, &text).is_some(),
                forwards.start(&host, session, "/s", &app).is_some(),
            ]
        };
        let (tx, first) = mpsc::channel();
        let before = outbound.register(&host, tx);
        assert_eq!(send(1), [true; 5]);
        assert_eq!(first.try_iter().count(), 6);
        // Another took its place, and the first is still to be told that it is over.
        let (tx, second) = mpsc::channel();
        let _after = outbound.register(&host, tx);
        assert_eq!(send(1), [false; 5]);
        assert_eq!(second.try_iter().count(), 0);
        drop(before);
        assert_eq!(send(2), [true; 5]);
        let went: Vec<Outgoing> = second.try_iter().collect();
        assert_eq!(went.len(), 6);
        assert_eq!(first.try_iter().count(), 0);
    }
}
