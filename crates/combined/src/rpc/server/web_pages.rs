//! The web pages of the spaces' panels: this loop looks at their files beside itself, keeps their
//! approvals, and hands an app the files of a version that may load, a part at a time behind the
//! terminal output. Core decides (`core/web_pages.rs`).

use std::collections::{BTreeMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;

use combine_protocol::{
    AllowPageChanges, ApprovePage, DaemonMessage, ErrorCode, ErrorMessage, PageApproved,
    PageChanged, PageData, PageFileInfo, PageFiles as PageFilesMessage, PageHosts,
    PageProblem as PageProblemMessage, PageRevoked, PageVersion, ReadPageFile, RequestId,
    RevokePage, MAX_PAGE_CHUNK,
};
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use tokio::time::{Instant, Sleep};

use super::{ConnState, ConnectionId, PanelOut, Server, APPROVALS_MAX};
use crate::core::{
    CreateLanding, PageMade, PageStore, SaveReport, WebPageRefusal, WebPages, PANEL_FILE,
};
use crate::model::{SpaceId, TrustFile};
use crate::ports::{
    HostTrust, PageDataStore, PageFile, PageFiles, PageProblem, PageScan, PageWrite, PanelIdentity,
    TrustWriteError,
};

/// The most `read_page_file` requests a connection may have unanswered.
const PAGE_READS_MAX: usize = 8;
/// The most pages read and hashed at once.
const SCANS_MAX: usize = 2;

type PageKey = (SpaceId, String);

/// An agent's create whose first write hasn't landed yet.
struct Creating {
    /// The revision the create made.
    revision: u64,
    made: PageMade,
}

/// The sites an agent's `update_panel` asked for, which count once they are written.
struct Sites {
    /// The panel's revision that has them.
    revision: u64,
    hosts: PageHosts,
    /// A save was tried and didn't write them.
    unsaved: bool,
}

/// A `read_page_file` that isn't answered whole yet. A connection's reads are done one after
/// another, so it holds the bytes of one file at most.
pub(super) struct PageRead {
    serial: u64,
    request: RequestId,
    space: SpaceId,
    panel: String,
    version: String,
    /// Which approved install of a plugin the read began with.
    edition: Option<String>,
    /// The identity of the folder that version was approved in.
    folder: String,
    /// Where the bytes of a plugin's page are.
    store: Option<PageStore>,
    file: PageFile,
    state: ReadState,
}

enum ReadState {
    Waiting,
    Reading,
    Ready { bytes: Vec<u8>, sent: usize },
}

impl PageRead {
    /// Whether a part of it can be sent.
    pub(super) fn ready(&self) -> bool {
        matches!(self.state, ReadState::Ready { .. })
    }
}

/// A user's decision about a page, whose answer waits for the write.
struct Decision {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    panel: String,
    /// The version approved, and whether later ones are too; `None` for a revoke.
    approve: Option<(String, bool)>,
}

struct QueuedWrite {
    /// `None` for a revoke of a page without an approval.
    write: Option<PageWrite>,
    asked: Option<Decision>,
    /// The number of the click the write is of.
    click: Option<u64>,
}

/// Work on pages that ended beside the loop.
pub(super) enum PageDone {
    Scanned {
        space: SpaceId,
        panel: String,
        look: u64,
        scan: PageScan,
        key: Option<String>,
    },
    Read {
        conn: ConnectionId,
        serial: u64,
        bytes: Option<Vec<u8>>,
    },
    /// A look at the folder of a plugin's panel; `None` when it told nothing.
    Folder {
        space: SpaceId,
        panel: String,
        look: u64,
        found: Option<PanelIdentity>,
    },
    /// A task that panicked, which must not leave its page or its request waiting.
    ScanLost {
        space: SpaceId,
        panel: String,
        look: u64,
    },
}

/// A record's write that ended.
pub(super) struct PageWritten {
    write: Option<PageWrite>,
    asked: Option<Decision>,
    click: Option<u64>,
    result: Result<(), TrustWriteError>,
}

pub(super) struct PageLane {
    files: Arc<dyn PageFiles>,
    data: Arc<dyn PageDataStore>,
    pages: WebPages,
    /// Pages whose files are to be read, in the order asked.
    due: VecDeque<(PageKey, u64)>,
    scans: usize,
    pub(super) running: FuturesUnordered<BoxFuture<'static, PageDone>>,
    /// Writes of records, made one after another in the order asked.
    writes: VecDeque<QueuedWrite>,
    pub(super) writing: Option<BoxFuture<'static, PageWritten>>,
    /// The users' approvals whose page is looked at first, by the click's number.
    clicks: BTreeMap<u64, Decision>,
    creates: BTreeMap<PageKey, Creating>,
    sites: BTreeMap<PageKey, Sites>,
    /// The files of the pages a remove was asked for, for the delete of their panel's folder.
    removing: BTreeMap<PageKey, Arc<Vec<PageFile>>>,
    next_read: u64,
    pub(super) timer: Pin<Box<Sleep>>,
    pub(super) armed: bool,
}

impl PageLane {
    pub(super) fn new(files: Arc<dyn PageFiles>, data: Arc<dyn PageDataStore>) -> PageLane {
        PageLane {
            files,
            data,
            pages: WebPages::default(),
            due: VecDeque::new(),
            scans: 0,
            running: FuturesUnordered::new(),
            writes: VecDeque::new(),
            writing: None,
            clicks: BTreeMap::new(),
            creates: BTreeMap::new(),
            sites: BTreeMap::new(),
            removing: BTreeMap::new(),
            next_read: 0,
            timer: Box::pin(tokio::time::sleep(std::time::Duration::ZERO)),
            armed: false,
        }
    }

    pub(super) fn pages(&self) -> &WebPages {
        &self.pages
    }

    /// Something in the page's folder may have changed.
    pub(super) fn changed(&mut self, space: &SpaceId, path: &str, now: crate::model::Millis) {
        let below = path
            .strip_prefix(crate::core::PANELS_DIR)
            .and_then(|rest| rest.strip_prefix('/'));
        match below.and_then(|rest| rest.split_once('/')) {
            Some((panel, crate::ports::PAGE_DIR)) => self.pages.changed(space, panel, now),
            Some((panel, PANEL_FILE)) => self.pages.plugins.folder_changed(space, panel),
            Some(_) => {}
            None => {
                self.pages.all_changed(space, now);
                self.pages.plugins.folders_changed(space);
            }
        }
    }

    /// Whether an agent's create of the page isn't on disk yet.
    pub(super) fn is_creating(&self, space: &SpaceId, panel: &str) -> bool {
        self.creates
            .contains_key(&(space.clone(), panel.to_owned()))
    }

    /// [`WebPages::look`].
    pub(super) fn look(&mut self, space: &SpaceId, panel: &str) -> Result<u64, WebPageRefusal> {
        self.pages.look(space, panel)
    }

    pub(super) fn take_fresh(&mut self) -> Vec<u64> {
        self.pages.take_fresh()
    }

    /// Notes the page of a panel that is about to be removed, whose files go with it.
    pub(super) fn remove_asked(&mut self, space: &SpaceId, panel: &str) {
        if let Some(files) = self.pages.known_files(space, panel) {
            self.removing
                .insert((space.clone(), panel.to_owned()), files);
        }
    }

    /// The files noted for a panel's delete.
    pub(super) fn take_removing(
        &mut self,
        space: &SpaceId,
        panel: &str,
    ) -> Option<Arc<Vec<PageFile>>> {
        self.removing.remove(&(space.clone(), panel.to_owned()))
    }

    /// An agent's create made the web panel at `revision`, with these sites.
    pub(super) fn created(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
        hosts: PageHosts,
    ) {
        let made = PageMade {
            folder: None,
            hosts,
            revoked: false,
        };
        self.creates.insert(
            (space.clone(), panel.to_owned()),
            Creating { revision, made },
        );
    }

    /// An agent's `update_panel` took the panel from the revision `before` to `revision`, and
    /// set its sites when `hosts` are given.
    pub(super) fn updated(
        &mut self,
        space: &SpaceId,
        panel: &str,
        before: Option<u64>,
        revision: u64,
        hosts: Option<PageHosts>,
    ) {
        let at = (space.clone(), panel.to_owned());
        if let Some(hosts) = hosts {
            let sites = Sites {
                revision,
                hosts,
                unsaved: false,
            };
            self.sites.insert(at, sites);
        } else if let Some(sites) = self.sites.get_mut(&at) {
            if Some(sites.revision) == before {
                sites.revision = revision;
            }
        }
    }

    /// Whether the version may load now, as what the read began with.
    fn read_standing(&self, read: &PageRead, file: &TrustFile) -> Result<(), WebPageRefusal> {
        let version = Some(read.version.as_str());
        let now = self
            .pages
            .version_files(&read.space, &read.panel, version, file)?;
        let same = now.edition == read.edition.as_deref();
        same.then_some(()).ok_or(WebPageRefusal::PanelNotApproved)
    }

    /// The next part of the connection's first read, or the error that ends it. Whether the
    /// version may load is asked again for every part.
    pub(super) fn next_part(
        &self,
        state: &mut ConnState,
        file: &TrustFile,
    ) -> Option<DaemonMessage> {
        let read = state.page_reads.front_mut().filter(|read| read.ready())?;
        let request = read.request;
        if let Err(refusal) = self.read_standing(read, file) {
            let error = page_error(&read.panel, request, refusal);
            state.page_reads.pop_front();
            return Some(DaemonMessage::Error(error));
        }
        let ReadState::Ready { bytes, sent } = &mut read.state else {
            return None;
        };
        let offset = *sent;
        let end = bytes.len().min(offset + MAX_PAGE_CHUNK);
        let part = PageData {
            request,
            offset: offset as u64,
            size: bytes.len() as u64,
            bytes: bytes[offset..end].to_vec(),
        };
        *sent = end;
        if end == bytes.len() {
            state.page_reads.pop_front();
        }
        Some(DaemonMessage::PageData(part))
    }
}

/// What a refused request about a page is answered with.
pub(super) fn page_error(panel: &str, request: RequestId, refusal: WebPageRefusal) -> ErrorMessage {
    let (code, message) = match refusal {
        WebPageRefusal::Unknown => (
            ErrorCode::UnknownPanel,
            format!("the space has no open web page {panel}"),
        ),
        WebPageRefusal::NoVersion => (
            ErrorCode::InvalidRequest,
            format!("whether the page {panel} may open, or what is in it, hasn't been read yet"),
        ),
        WebPageRefusal::VersionChanged => (
            ErrorCode::VersionChanged,
            format!("the page {panel} changed since that version"),
        ),
        WebPageRefusal::NotApproved => (
            ErrorCode::NotApproved,
            format!("the page {panel} waits for the user to open it"),
        ),
        WebPageRefusal::PanelNotApproved => (
            ErrorCode::NotApproved,
            format!("the page {panel} may not run: its panel isn't approved as it is now, or its plugin can't be used"),
        ),
        WebPageRefusal::CopyChanged => (
            ErrorCode::PageProblem,
            format!("a file of the page {panel} isn't the approved one any more: install its plugin again"),
        ),
        WebPageRefusal::NoFile => (
            ErrorCode::InvalidRequest,
            format!("that version of the page {panel} has no such file"),
        ),
        WebPageRefusal::Problem(problem) => (
            ErrorCode::PageProblem,
            format!("the files of the page {panel} aren't a page that can be shown now: {problem}"),
        ),
        WebPageRefusal::NoKey => (
            ErrorCode::Internal,
            "couldn't make a random value; nothing was approved".to_owned(),
        ),
        WebPageRefusal::TakenBack => (
            ErrorCode::InvalidRequest,
            format!("the page {panel} was revoked after that; nothing was approved"),
        ),
        WebPageRefusal::NoIdentity => (
            ErrorCode::NotSupported,
            format!(
                "the disk doesn't say when the folder of the page {panel} was made, so an approval of it can't be kept"
            ),
        ),
    };
    ErrorMessage {
        code,
        message,
        request: Some(request),
        attachment: None,
    }
}

impl Server {
    pub(super) fn trust_file(&self) -> Arc<TrustFile> {
        match &self.applied_host_trust {
            Some(snapshot) => Arc::clone(&snapshot.file),
            None => Arc::new(TrustFile::empty()),
        }
    }

    /// trust.json was read again.
    pub(super) fn page_trust_changed(&mut self) {
        let file = self.trust_file();
        self.page_lane.pages.trust_changed(&file);
    }

    /// Follows which panels of the space are web pages.
    pub(super) fn follow_pages(&mut self, space: &SpaceId) {
        let mut pages = self.panels.web_panels(space);
        for (panel, hosts) in &mut pages {
            // Sites an agent just set aren't in panel.json yet, and are allowed once they are. The
            // page keeps the ones it has until that save ends, so it doesn't ask in between.
            let at = (space.clone(), panel.clone());
            let saving = self.page_lane.sites.get(&at).is_some_and(|sites| {
                !sites.unsaved && Some(sites.revision) == self.panel_revision(space, panel)
            });
            if let Some(now) = self.page_lane.pages.hosts(space, panel).filter(|_| saving) {
                hosts.clone_from(now);
            }
        }
        let now = self.clock.now();
        self.page_lane.pages.set_space(space, pages, now);
    }

    /// The panel's folder was deleted by a remove, so nothing is kept of its page.
    pub(super) fn page_removed(&mut self, space: &SpaceId, panel: &str) {
        let file = self.trust_file();
        self.page_lane.pages.removed(space, panel, &file);
        self.page_lane.pages.plugins.folder_removed(space, panel);
        let at = (space.clone(), panel.to_owned());
        self.page_lane.creates.remove(&at);
        self.page_lane.sites.remove(&at);
    }

    /// The panel's revision now.
    pub(super) fn panel_revision(&self, space: &SpaceId, panel: &str) -> Option<u64> {
        let found = self.panels.get(space, panel);
        found.ok().map(|(view, _)| view.revision)
    }

    /// A save of the panel ended, in the folder with the identity `folder`: what an agent's
    /// create or `update_panel` grants counts from here, and in that folder.
    pub(super) fn page_saved(
        &mut self,
        space: &SpaceId,
        panel: &str,
        folder: Option<String>,
        report: &SaveReport,
    ) {
        self.page_lane.pages.plugins.folder_changed(space, panel);
        let at = (space.clone(), panel.to_owned());
        let now = self.panel_revision(space, panel);
        let written = report.written.iter().any(|(file, _)| *file == PANEL_FILE);
        if let Some(create) = self.page_lane.creates.get_mut(&at).filter(|_| written) {
            create.made.folder.clone_from(&folder);
        }
        let same = |sites: &Sites| Some(sites.revision) == now;
        if !self.page_lane.sites.get(&at).is_some_and(same) {
            // The panel is another one since, so those sites were never written.
            self.page_lane.sites.remove(&at);
        } else if written {
            if let Some(sites) = self.page_lane.sites.remove(&at) {
                self.follow_pages(space);
                let file = self.trust_file();
                let folder = folder.as_deref();
                self.page_lane
                    .pages
                    .sites_set(space, panel, folder, &sites.hosts, &file);
            }
        } else if let Some(sites) = self.page_lane.sites.get_mut(&at) {
            sites.unsaved = true;
            self.follow_pages(space);
        }
    }

    /// Starts what the pages need next, and marks who is owed a change of one.
    pub(super) fn pump_pages(&mut self) {
        let now = self.clock.now();
        let creates = std::mem::take(&mut self.page_lane.creates);
        for ((space, panel), create) in creates {
            let landing = self.panels.create_landing(&space, &panel, create.revision);
            match landing {
                CreateLanding::Writing => {
                    self.page_lane.creates.insert((space, panel), create);
                }
                CreateLanding::Landed => {
                    self.follow_pages(&space);
                    self.page_lane.pages.made(&space, &panel, create.made, now);
                }
                CreateLanding::Lost => {}
            }
        }
        self.pump_page_drives();
        let due = self.page_lane.pages.take_due(now);
        self.page_lane.due.extend(due);
        while self.page_lane.scans < SCANS_MAX {
            let Some(((space, panel), look)) = self.page_lane.due.pop_front() else {
                break;
            };
            self.start_scan(space, panel, look);
        }
        self.tell_page_changes();
        let file = self.trust_file();
        let writes = self.page_lane.pages.take_writes();
        self.page_lane
            .writes
            .extend(writes.into_iter().map(|write| QueuedWrite {
                write: Some(write),
                asked: None,
                click: None,
            }));
        // After the writes above, which they may be made from.
        let clicks = {
            let wall_ms = self.wall.now_unix_ms();
            self.page_lane.pages.take_clicks(&file, wall_ms)
        };
        for (click, write) in clicks {
            let Some(asked) = self.page_lane.clicks.remove(&click) else {
                self.page_lane.pages.click_ended(click, false);
                continue;
            };
            match write {
                Ok(write) => self.page_lane.writes.push_back(QueuedWrite {
                    write: Some(write),
                    asked: Some(asked),
                    click: Some(click),
                }),
                Err(refusal) => self.click_refused(asked, refusal),
            }
        }
        self.start_page_write();
        self.start_page_reads();
        match self.page_lane.pages.next_deadline() {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.page_lane.timer.as_mut().reset(deadline);
                self.page_lane.armed = true;
            }
            None => self.page_lane.armed = false,
        }
    }

    /// Marks who is owed a change of a page, and ends what it no longer allows.
    fn tell_page_changes(&mut self) {
        let file = self.trust_file();
        for (space, panel) in self.page_lane.pages.take_changed(&file) {
            self.mark_panel_watchers(&space);
            self.page_drives_follow(&space, &panel);
            for state in self.conns.values_mut() {
                if state.watching && !state.closing {
                    state.pages_changed.insert((space.clone(), panel.clone()));
                }
            }
        }
    }

    /// Takes in what the scheduler makes of the panels that plugins draw a page for. Called once it
    /// is done for this turn, before anything is sent.
    pub(super) fn follow_plugin_pages(&mut self) {
        for (space, panel, now) in self.scheduler.take_page_panels() {
            let plugins = &mut self.page_lane.pages.plugins;
            if now.is_none() && self.panels.has_plugin_panel(&space, &panel) {
                plugins.put_away(&space, &panel);
            } else {
                plugins.set(&space, &panel, now);
            }
        }
        for (space, panel) in self.page_lane.pages.plugins.away() {
            if !self.panels.has_plugin_panel(&space, &panel) {
                self.page_lane.pages.plugins.set(&space, &panel, None);
            }
        }
        for ((space, panel), look) in self.page_lane.pages.plugins.take_looks() {
            let files = Arc::clone(&self.page_lane.files);
            let data = Arc::clone(&self.page_lane.data);
            let at = (space.clone(), panel.clone());
            let found = tokio::task::spawn_blocking(move || {
                let found = files.identity(&at.0, &at.1);
                data.note(&at.0, &at.1);
                found
            });
            self.page_lane.running.push(Box::pin(async move {
                PageDone::Folder {
                    space,
                    panel,
                    look,
                    found: found.await.ok(),
                }
            }));
        }
        self.tell_page_changes();
        self.follow_page_data();
    }

    fn start_scan(&mut self, space: SpaceId, panel: String, look: u64) {
        self.page_lane.scans += 1;
        let files = Arc::clone(&self.page_lane.files);
        let data = Arc::clone(&self.page_lane.data);
        self.page_lane.running.push(Box::pin(async move {
            let at = (space.clone(), panel.clone());
            let found = tokio::task::spawn_blocking(move || {
                let scan = files.scan(&at.0, &at.1);
                data.note(&at.0, &at.1);
                let key = files.random_key();
                if let Err(error) = &key {
                    eprintln!("combined: cannot make a random value for a page: {error}");
                }
                (scan, key.ok())
            });
            match found.await {
                Ok((scan, key)) => PageDone::Scanned {
                    space,
                    panel,
                    look,
                    scan,
                    key,
                },
                Err(_) => PageDone::ScanLost { space, panel, look },
            }
        }));
    }

    fn start_page_write(&mut self) {
        if self.page_lane.writing.is_some() {
            return;
        }
        let Some(queued) = self.page_lane.writes.pop_front() else {
            return;
        };
        let trust = Arc::clone(&self.host_trust);
        self.page_lane.writing = Some(Box::pin(write_page(trust, queued)));
    }

    /// Refuses every read, first in its queue or not, of a page that may not load any more. What was
    /// refused stays so when the page may again.
    pub(super) fn end_page_reads(&mut self) {
        let file = self.trust_file();
        let lane = &self.page_lane;
        let mut ended = Vec::new();
        for (conn, state) in &mut self.conns {
            state.page_reads.retain(|read| {
                let Err(refusal) = lane.read_standing(read, &file) else {
                    return true;
                };
                if lane.pages.may_go_on(&read.space, &read.panel, &refusal) {
                    return true;
                }
                ended.push((*conn, page_error(&read.panel, read.request, refusal)));
                false
            });
        }
        if ended.is_empty() {
            return;
        }
        for (conn, error) in ended {
            self.queue_panel_out(conn, PanelOut::Error(error));
        }
        self.start_page_reads();
    }

    /// Starts reading the first file each connection waits for.
    fn start_page_reads(&mut self) {
        for (conn, state) in &mut self.conns {
            let Some(read) = state
                .page_reads
                .front_mut()
                .filter(|read| matches!(read.state, ReadState::Waiting))
            else {
                continue;
            };
            read.state = ReadState::Reading;
            let (conn, serial) = (*conn, read.serial);
            let (space, panel) = (read.space.clone(), read.panel.clone());
            let (folder, file) = (read.folder.clone(), read.file.clone());
            let store = read.store.clone();
            let files = Arc::clone(&self.page_lane.files);
            let trust = Arc::clone(&self.host_trust);
            self.page_lane.running.push(Box::pin(async move {
                let read = tokio::task::spawn_blocking(move || match store {
                    Some(store) => {
                        let path = format!("{}/{}", store.folder, file.path);
                        trust.read_page_file(&store.plugin, &path, &file)
                    }
                    None => files.read(&space, &panel, &folder, &file),
                });
                PageDone::Read {
                    conn,
                    serial,
                    bytes: read.await.ok().flatten(),
                }
            }));
        }
    }

    pub(super) fn page_done(&mut self, done: PageDone) {
        let now = self.clock.now();
        match done {
            PageDone::Scanned {
                space,
                panel,
                look,
                scan,
                key,
            } => {
                self.page_lane.scans -= 1;
                let file = self.trust_file();
                let wall_ms = self.wall.now_unix_ms();
                self.page_lane
                    .pages
                    .scanned(&space, &panel, look, scan, key, &file, now, wall_ms);
            }
            PageDone::ScanLost { space, panel, look } => {
                self.page_lane.scans -= 1;
                let scan = PageScan {
                    folder: None,
                    files: Err(PageProblem::Changing),
                };
                let file = self.trust_file();
                self.page_lane
                    .pages
                    .scanned(&space, &panel, look, scan, None, &file, now, 0);
            }
            PageDone::Folder {
                space,
                panel,
                look,
                found,
            } => {
                let pages = &mut self.page_lane.pages.plugins;
                pages.looked(&space, &panel, look, found);
            }
            PageDone::Read {
                conn,
                serial,
                bytes,
            } => {
                let Some(state) = self.conns.get_mut(&conn) else {
                    return;
                };
                let Some(read) = state
                    .page_reads
                    .front_mut()
                    .filter(|read| read.serial == serial)
                else {
                    return;
                };
                if let Some(bytes) = bytes {
                    read.state = ReadState::Ready { bytes, sent: 0 };
                    return;
                }
                let Some(read) = state.page_reads.pop_front() else {
                    return;
                };
                let file = self.trust_file();
                let refusal = match self.page_lane.read_standing(&read, &file) {
                    Err(refusal) => refusal,
                    Ok(_) if read.store.is_some() => WebPageRefusal::CopyChanged,
                    Ok(_) => {
                        // The file isn't the version's any more, and the page isn't known to have
                        // changed: it is looked at again, whether that was reported or not.
                        let pages = &mut self.page_lane.pages;
                        pages.read_failed(&read.space, &read.panel, now);
                        WebPageRefusal::Problem(PageProblem::Changing)
                    }
                };
                let error = page_error(&read.panel, read.request, refusal);
                self.queue_panel_out(conn, PanelOut::Error(error));
            }
        }
    }

    pub(super) fn page_written(&mut self, done: PageWritten) {
        self.page_lane.writing = None;
        let PageWritten {
            write,
            asked,
            click,
            result,
        } = done;
        if result.is_ok() {
            self.reread_host_trust();
            if let Some(write) = &write {
                let file = self.trust_file();
                self.page_lane.pages.landed(write, &file);
            }
        }
        let in_force =
            click.is_some_and(|click| self.page_lane.pages.click_ended(click, result.is_ok()));
        let Some(asked) = asked else {
            if let Err(error) = result {
                let (space, panel) = match &write {
                    Some(PageWrite::Put { record, .. } | PageWrite::Revoke { record, .. }) => {
                        (&record.space, &record.panel)
                    }
                    Some(PageWrite::Forget { space, panel, .. }) => (space, panel),
                    None => return,
                };
                let then = match error {
                    TrustWriteError::Changed => "what the file says holds",
                    _ => "it holds until the daemon stops",
                };
                eprintln!(
                    "combined: couldn't record the page {panel} of {space} in trust.json: {error}; {then}"
                );
            }
            return;
        };
        if click.is_some() && result.is_ok() && !in_force {
            self.click_refused(asked, WebPageRefusal::TakenBack);
            return;
        }
        if let Some(state) = self.conns.get_mut(&asked.conn) {
            state.approvals = state.approvals.saturating_sub(1);
        }
        let Decision {
            conn,
            request,
            space,
            panel,
            approve,
        } = asked;
        let out = match (result, approve) {
            (Ok(()), Some((version, changes))) => {
                eprintln!(
                    "combined: trust space={} page={panel} version={version} changes={changes} origin=user",
                    space.0
                );
                PanelOut::Answer(DaemonMessage::PageApproved(PageApproved {
                    request,
                    space: space.0,
                    panel,
                    version,
                    changes,
                }))
            }
            (Ok(()), None) => {
                eprintln!(
                    "combined: trust space={} page={panel} revoked origin=user",
                    space.0
                );
                PanelOut::Answer(DaemonMessage::PageRevoked(PageRevoked {
                    request,
                    space: space.0,
                    panel,
                }))
            }
            (Err(error), approve) => {
                let message = if approve.is_some() {
                    format!(
                        "couldn't record the approval in trust.json: {error}; nothing was approved"
                    )
                } else {
                    format!("couldn't record it in trust.json: {error}; the page is closed until the daemon restarts, and may load again after that")
                };
                PanelOut::Error(ErrorMessage {
                    code: ErrorCode::Internal,
                    message,
                    request: Some(request),
                    attachment: None,
                })
            }
        };
        self.queue_panel_out(conn, out);
    }

    /// Refuses a request about a page from an agent's channel, whose tools approve and read none,
    /// and one about a space the daemon doesn't have.
    pub(super) fn page_request_refused(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: &SpaceId,
    ) -> bool {
        let Some(state) = self.conns.get(&conn) else {
            return true;
        };
        let (code, message) = if state.mcp.is_some() {
            (
                ErrorCode::InvalidRequest,
                "an MCP connection can't ask for web pages".to_owned(),
            )
        } else if matches!(
            self.panels.list(space),
            Err(crate::core::PanelApiError::UnknownSpace)
        ) {
            (
                ErrorCode::UnknownSpace,
                format!("unknown space {}", space.0),
            )
        } else {
            return false;
        };
        let error = ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        };
        self.queue_panel_out(conn, PanelOut::Error(error));
        true
    }

    pub(super) fn page_version(&mut self, conn: ConnectionId, ask: PageVersion) {
        let PageVersion {
            request,
            space,
            panel,
            version,
        } = ask;
        let space = SpaceId(space);
        if self.page_request_refused(conn, request, &space) {
            return;
        }
        let file = self.trust_file();
        let pages = &self.page_lane.pages;
        let key = pages.key(&space, &panel, &file).map(str::to_owned);
        let out = match (
            pages.version_files(&space, &panel, Some(&version), &file),
            key,
        ) {
            (Err(WebPageRefusal::Problem(_)), Some(key)) => {
                PanelOut::Answer(DaemonMessage::PageProblem(PageProblemMessage {
                    request,
                    space: space.0,
                    panel,
                    version,
                    key,
                }))
            }
            (Err(refusal), _) => PanelOut::Error(page_error(&panel, request, refusal)),
            (Ok(found), _) => PanelOut::Answer(DaemonMessage::PageFiles(PageFilesMessage {
                request,
                version: found.version.to_owned(),
                key: found.key.to_owned(),
                edition: found.edition.map(str::to_owned),
                hosts: pages
                    .hosts(&space, &panel)
                    .map(combine_protocol::PageHosts::to_list)
                    .unwrap_or_default(),
                files: found
                    .files
                    .iter()
                    .map(|file| PageFileInfo {
                        path: file.path.clone(),
                        size: file.size,
                        hash: file.hash.to_hex(),
                    })
                    .collect(),
                space: space.0,
                panel,
            })),
        };
        self.queue_panel_out(conn, out);
    }

    pub(super) fn read_page_file(&mut self, conn: ConnectionId, ask: ReadPageFile) {
        let ReadPageFile {
            request,
            space,
            panel,
            version,
            path,
        } = ask;
        let space = SpaceId(space);
        if self.page_request_refused(conn, request, &space) {
            return;
        }
        let trust = self.trust_file();
        let found = self
            .page_lane
            .pages
            .version_files(&space, &panel, Some(&version), &trust)
            .and_then(|found| {
                let file = found.files.iter().find(|file| file.path == path);
                let file = file.cloned().ok_or(WebPageRefusal::NoFile)?;
                let edition = found.edition.map(str::to_owned);
                Ok((found.folder.to_owned(), edition, found.store.cloned(), file))
            });
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        let error = match found {
            Err(refusal) => page_error(&panel, request, refusal),
            Ok(_) if state.page_reads.len() >= PAGE_READS_MAX => ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: format!(
                    "too many page files asked for at once; the limit is {PAGE_READS_MAX}"
                ),
                request: Some(request),
                attachment: None,
            },
            Ok((folder, edition, store, file)) => {
                self.page_lane.next_read += 1;
                state.page_reads.push_back(PageRead {
                    serial: self.page_lane.next_read,
                    request,
                    space,
                    panel,
                    version,
                    edition,
                    folder,
                    store,
                    file,
                    state: ReadState::Waiting,
                });
                return;
            }
        };
        self.queue_panel_out(conn, PanelOut::Error(error));
    }

    pub(super) fn approve_page(&mut self, conn: ConnectionId, ask: ApprovePage) {
        let ApprovePage {
            request,
            space,
            panel,
            version,
        } = ask;
        self.decide_page(Decision {
            conn,
            request,
            space: SpaceId(space),
            panel,
            approve: Some((version, false)),
        });
    }

    pub(super) fn allow_page_changes(&mut self, conn: ConnectionId, ask: AllowPageChanges) {
        let AllowPageChanges {
            request,
            space,
            panel,
            version,
        } = ask;
        self.decide_page(Decision {
            conn,
            request,
            space: SpaceId(space),
            panel,
            approve: Some((version, true)),
        });
    }

    pub(super) fn revoke_page(&mut self, conn: ConnectionId, ask: RevokePage) {
        let RevokePage {
            request,
            space,
            panel,
        } = ask;
        self.decide_page(Decision {
            conn,
            request,
            space: SpaceId(space),
            panel,
            approve: None,
        });
    }

    /// Takes in a user's decision. An approval counts once the page was looked at again and the
    /// record is written; a revoke holds at once.
    fn decide_page(&mut self, asked: Decision) {
        let (conn, request) = (asked.conn, asked.request);
        if self.page_request_refused(conn, request, &asked.space) {
            return;
        }
        if self.page_lane.pages.is_plugins(&asked.space, &asked.panel) {
            let error = ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: format!(
                    "the page {} is a plugin's: approving its panel approves it, and it has no approval of its own",
                    asked.panel
                ),
                request: Some(request),
                attachment: None,
            };
            self.queue_panel_out(conn, PanelOut::Error(error));
            return;
        }
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        if state.approvals >= APPROVALS_MAX {
            let error = ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: format!("too many approvals in flight; the limit is {APPROVALS_MAX}"),
                request: Some(request),
                attachment: None,
            };
            self.queue_panel_out(conn, PanelOut::Error(error));
            return;
        }
        let file = self.trust_file();
        match &asked.approve {
            None => {
                let write = self.revoke_page_now(&asked.space, &asked.panel, &file);
                self.page_lane.writes.push_back(QueuedWrite {
                    write,
                    asked: Some(asked),
                    click: None,
                });
            }
            Some((version, changes)) => {
                let pages = &mut self.page_lane.pages;
                match pages.click(&asked.space, &asked.panel, version, *changes, &file) {
                    Ok(click) => {
                        self.page_lane.clicks.insert(click, asked);
                    }
                    Err(refusal) => {
                        let error = page_error(&asked.panel, request, refusal);
                        self.queue_panel_out(conn, PanelOut::Error(error));
                        return;
                    }
                }
            }
        }
        if let Some(state) = self.conns.get_mut(&conn) {
            state.approvals += 1;
        }
    }

    /// Closes the page now, and ends every approval of it that isn't being written yet.
    fn revoke_page_now(
        &mut self,
        space: &SpaceId,
        panel: &str,
        file: &TrustFile,
    ) -> Option<PageWrite> {
        let lane = &mut self.page_lane;
        if let Some(create) = lane.creates.get_mut(&(space.clone(), panel.to_owned())) {
            create.made.revoked = true;
        }
        let dropped = lane.sites.remove(&(space.clone(), panel.to_owned()));
        let mut ended = Vec::new();
        for queued in std::mem::take(&mut lane.writes) {
            match (queued.click, queued.asked) {
                (Some(click), Some(asked)) if asked.space == *space && asked.panel == panel => {
                    lane.pages.click_ended(click, false);
                    ended.push(asked);
                }
                (click, asked) => lane.writes.push_back(QueuedWrite {
                    write: queued.write,
                    asked,
                    click,
                }),
            }
        }
        let (waiting, write) = lane.pages.revoke(space, panel, file);
        ended.extend(waiting.iter().filter_map(|click| lane.clicks.remove(click)));
        if dropped.is_some() {
            self.follow_pages(space);
        }
        for asked in ended {
            self.click_refused(asked, WebPageRefusal::TakenBack);
        }
        write
    }

    /// Answers a click that approves nothing.
    fn click_refused(&mut self, asked: Decision, refusal: WebPageRefusal) {
        if let Some(state) = self.conns.get_mut(&asked.conn) {
            state.approvals = state.approvals.saturating_sub(1);
        }
        let error = page_error(&asked.panel, asked.request, refusal);
        self.queue_panel_out(asked.conn, PanelOut::Error(error));
    }

    /// The notices the connection is owed.
    pub(super) fn page_notices(lane: &PageLane, state: &mut ConnState) -> Vec<DaemonMessage> {
        std::mem::take(&mut state.pages_changed)
            .into_iter()
            .map(|(space, panel)| {
                let status = lane.pages.status(&space, &panel);
                DaemonMessage::PageChanged(PageChanged {
                    version: status.and_then(|status| status.version.clone()),
                    allowed: status.is_some_and(|status| status.allowed()),
                    key: status.and_then(|status| status.key.clone()),
                    edition: status
                        .and_then(|status| status.plugin.as_ref())
                        .map(|plugin| plugin.edition.clone()),
                    problem: status.is_some_and(|status| status.problem.is_some()),
                    space: space.0,
                    panel,
                })
            })
            .collect()
    }

    /// Makes the writes still queued, before the server stops.
    pub(super) async fn finish_pages(&mut self) {
        loop {
            self.start_page_write();
            let Some(writing) = self.page_lane.writing.take() else {
                return;
            };
            let _ = writing.await;
        }
    }
}

async fn write_page(trust: Arc<dyn HostTrust>, queued: QueuedWrite) -> PageWritten {
    let QueuedWrite {
        write,
        asked,
        click,
    } = queued;
    let result = match write.clone() {
        None => Ok(()),
        Some(write) => tokio::task::spawn_blocking(move || trust.write_page(write))
            .await
            .unwrap_or_else(|_| Err(TrustWriteError::Io("the write failed".to_owned()))),
    };
    PageWritten {
        write,
        asked,
        click,
        result,
    }
}
