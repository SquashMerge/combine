//! The pages service with a host the test plays, whatever engine draws the pages. How a view is
//! found and asked is each engine's.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use combine_app::pages::address::{page_version, sha256_hex};
use combine_app::pages::drive::{Drives, PageHosts};
use combine_app::pages::engine::{Engine, Place};
use combine_app::pages::service::{
    FromHost, PageEvent, PageSink, PageState, PagesDirs, PagesQueue, PagesService,
};
use combine_protocol::{
    PageChanged, PageHosts as Sites, PagePlugin, PageSummary, PanelLifetime, PanelState,
    PanelSummary, Panels, PluginPanel, Renderer, ResultAnnouncement, ResultMark,
};

use super::host::{host, page_ref, Host, HostPage, Saved};

/// The program's main loop.
pub trait Turns {
    /// Lets it work until `done`, or says false when that takes too long.
    fn until(&self, done: impl FnMut() -> bool) -> bool;
}

struct Sink(Sender<PageEvent>);

impl PageSink for Sink {
    fn page(&self, event: PageEvent) {
        let _ = self.0.send(event);
    }
}

/// The pages of one run of the app, with its folders.
pub struct Rig<'a, A: Turns> {
    pub app: &'a A,
    pub service: PagesService,
    pub pages: Arc<Mutex<BTreeMap<String, HostPage>>>,
    pub hosts: PageHosts,
    pub session: Arc<AtomicU64>,
    pub saved: Arc<Saved>,
    events: Receiver<PageEvent>,
    /// The events taken from the service so far, by panel.
    seen: RefCell<Vec<PageEvent>>,
}

impl<A: Turns> Drop for Rig<'_, A> {
    /// The copies' services hold the drives, and the drives them: neither goes by itself.
    fn drop(&mut self) {
        self.hosts.drives.stop();
    }
}

impl<'a, A: Turns> Rig<'a, A> {
    /// Starts the service with an engine made for `queue`.
    pub fn start(app: &'a A, dir: &Path, queue: PagesQueue, engine: Box<dyn Engine>) -> Self {
        let hosts = queue.hosts();
        let (tx, events) = mpsc::channel();
        let pages: Arc<Mutex<BTreeMap<String, HostPage>>> = Arc::default();
        let session = Arc::new(AtomicU64::new(1));
        let link = Host {
            pages: Arc::clone(&pages),
            reports: hosts.clone(),
            session: Arc::clone(&session),
            next: AtomicU64::new(1),
            saved: Arc::default(),
        };
        let saved = Arc::clone(&link.saved);
        let service = PagesService::start(
            queue,
            &PagesDirs {
                cache: dir.join("files"),
                stores: Some(dir.join("stores.json")),
            },
            Box::new(link),
            Box::new(Sink(tx)),
            engine,
        );
        hosts.send(&host(), 1, FromHost::Connected);
        service.app_loaded();
        Rig {
            app,
            service,
            pages,
            hosts: PageHosts {
                pages: hosts,
                drives: Drives::default(),
            },
            session,
            saved,
            events,
            seen: RefCell::default(),
        }
    }

    /// The page as its host has it.
    pub fn host_page(&self, panel: &str) -> HostPage {
        self.pages.lock().unwrap()[panel].clone()
    }

    pub fn say(&self, said: FromHost) {
        let session = self.session.load(Ordering::Relaxed);
        self.hosts.send(&host(), session, said);
    }

    /// The host is back, over a new connection.
    pub fn connect_again(&self) {
        self.session.fetch_add(1, Ordering::Relaxed);
        self.say(FromHost::Connected);
    }

    /// Gives the host a page that may load, or a new version of one.
    pub fn put(&self, panel: &str, hosts: &[&str], files: &[(&str, &str)]) {
        self.put_page(panel, None, hosts, files);
    }

    /// Gives the host a plugin's page that may load, or another install of it.
    pub fn put_plugins(&self, panel: &str, edition: &str, files: &[(&str, &str)]) {
        self.put_page(panel, Some(edition), &[], files);
    }

    fn put_page(&self, panel: &str, edition: Option<&str>, hosts: &[&str], files: &[(&str, &str)]) {
        let hashes: Vec<(&str, String)> = files
            .iter()
            .map(|(path, text)| (*path, sha256_hex(text.as_bytes())))
            .collect();
        let hashes: Vec<(&str, &str)> = hashes.iter().map(|(p, h)| (*p, h.as_str())).collect();
        let sites = Sites::parse(hosts).expect("sites");
        let page = HostPage {
            version: page_version(&sites, &hashes).expect("a version"),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            key: "record".to_owned(),
            edition: edition.map(str::to_owned),
            allowed: true,
            files: files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect(),
            value: None,
        };
        self.pages.lock().unwrap().insert(panel.to_owned(), page);
        self.list();
    }

    /// Gives a plugin's page the result `number` of its loader, with this value.
    pub fn give(&self, panel: &str, number: u64, value: &str) {
        let mut pages = self.pages.lock().unwrap();
        pages.get_mut(panel).expect("a page").value = Some((number, value.to_owned()));
        drop(pages);
        self.list();
    }

    pub fn remove(&self, panel: &str) {
        self.pages.lock().unwrap().remove(panel);
        self.list();
    }

    pub fn revoke(&self, panel: &str) {
        let mut pages = self.pages.lock().unwrap();
        let page = pages.get_mut(panel).expect("a page");
        page.allowed = false;
        self.say(FromHost::Changed(PageChanged {
            space: page_ref(panel).space,
            panel: panel.to_owned(),
            version: Some(page.version.clone()),
            allowed: false,
            key: Some(page.key.clone()),
            edition: page.edition.clone(),
            problem: false,
        }));
    }

    fn list(&self) {
        let pages = self.pages.lock().unwrap();
        let panels = pages.iter().map(|(id, page)| PanelSummary {
            id: id.clone(),
            title: None,
            renderer: match page.edition {
                Some(_) => Renderer::Records,
                None => Renderer::Web,
            },
            revision: 1,
            state: PanelState::Validated,
            error: None,
            created_by: None,
            lifetime: PanelLifetime::Persistent,
            plugin: page.edition.is_some().then(|| PluginPanel {
                reference: "acme@1/items".to_owned(),
                kind: None,
                refresh: None,
                manifest_hash: None,
                announcement: page.value.as_ref().map(|(number, _)| offer(*number)),
                selection_empty: false,
                failed_generation: None,
                source_approval: None,
                worktree: None,
                topics: None,
            }),
            file: None,
            page: Some(Box::new(PageSummary {
                version: Some(page.version.clone()),
                hosts: page.hosts.clone(),
                files: 1,
                bytes: 1,
                made_here: true,
                ask: None,
                new_hosts: Vec::new(),
                changed: Vec::new(),
                changed_more: 0,
                problem: None,
                key: Some(page.key.clone()),
                plugin: page.edition.clone().map(|edition| {
                    Box::new(PagePlugin {
                        edition,
                        selects: vec!["picked".to_owned()],
                        follows: vec!["picked".to_owned()],
                        without_pages: None,
                    })
                }),
            })),
        });
        self.say(FromHost::Panels(Panels {
            request: None,
            space: page_ref("").space,
            panels: panels.collect(),
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        }));
    }

    pub fn open(&self, panel: &str) {
        let place = Place {
            x: 20.0,
            y: 30.0,
            width: 400.0,
            height: 300.0,
            under: false,
        };
        self.service.open(page_ref(panel), 1, place, true);
    }

    fn collect(&self) {
        let mut seen = self.seen.borrow_mut();
        while let Ok(event) = self.events.try_recv() {
            seen.push(event);
        }
    }

    /// Waits for the first event of a page that `wanted` takes, and forgets those before it.
    #[track_caller]
    pub fn event(&self, panel: &str, wanted: impl Fn(&PageState) -> bool) -> PageState {
        let mut found = None;
        self.app.until(|| {
            self.collect();
            let mut seen = self.seen.borrow_mut();
            let at = seen
                .iter()
                .position(|event| event.panel == panel && wanted(&event.event));
            if let Some(at) = at {
                found = Some(seen.remove(at).event);
                let mut place = 0..;
                seen.retain(|event| {
                    let before = place.next().is_some_and(|n: usize| n < at);
                    !before || event.panel != panel
                });
            }
            found.is_some()
        });
        let Some(found) = found else {
            panic!("{panel} told only this: {:#?}", self.seen.borrow());
        };
        found
    }

    /// Everything a page told since what was last waited for.
    pub fn told(&self, panel: &str) -> Vec<PageState> {
        self.collect();
        let mut told = Vec::new();
        self.seen.borrow_mut().retain(|event| {
            let own = event.panel == panel;
            if own {
                told.push(event.event.clone());
            }
            !own
        });
        told
    }
}

fn offer(number: u64) -> ResultAnnouncement {
    ResultAnnouncement {
        result_id: number,
        generation: number,
        target_generation: None,
        descriptor_hash: String::new(),
        record_type: "combine/page@1".to_owned(),
        bytes: 1,
        records: 1,
        errors: 0,
        records_capped: false,
        as_of_ms: number,
        finished_ms: number,
        mark: ResultMark::Current,
        fresh_publication: true,
        later_pages: Vec::new(),
        subject: None,
        changes: None,
    }
}
