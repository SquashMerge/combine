#![allow(dead_code)]
//! Test support for web pages in the daemon: a server on real project folders and a real
//! trust.json, an agent that makes pages, and an app that watches, reads and approves them.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    AllowPageChanges, ApprovePage, ClientMessage, DaemonMessage, ErrorCode, McpCaller,
    PageAskReason, PageChanged, PageFiles, PageSummary, PageVersion, Panels, ReadPageFile,
    RequestId, RevokePage, TermId, WatchLayout, WatchTerminals,
};
use combined::adapters::fs::file_store::FsFileStore;
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::model::{parse_trust_file, PageGrant, PageRecord, SpaceId, TrustFile};
use combined::testing::{PanelServer, PanelServerConfig, ShortTempDir, WireClient, ANSWER_WAIT};
use serde_json::{json, Value};

use crate::daemon_support::{connect_and_never_read, wait_until};
use crate::mcp_era::Era;
use crate::mcp_support::{wire_options, McpWire, ToolResult};

/// The page every helper makes and asks about.
pub const PAGE: &str = "map";
pub const INDEX: &str = "<h1>one</h1>";

/// A project folder of the server.
#[derive(Clone)]
pub struct Project {
    pub space: SpaceId,
}

impl Project {
    pub fn panel(&self) -> PathBuf {
        Path::new(&self.space.0)
            .join(".workspace/panels")
            .join(PAGE)
    }

    /// Writes a file of the page, as an editor or an agent does.
    pub fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let at = self.panel().join("page").join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }

    /// Writes `panel.json`, as someone does by hand.
    pub fn declare(&self, hosts: &[&str]) {
        let text = json!({"version": 1, "renderer": "web", "hosts": hosts}).to_string();
        fs::create_dir_all(self.panel()).unwrap();
        fs::write(self.panel().join("panel.json"), text).unwrap();
    }

    /// Puts a whole page in the project, as a checkout does.
    pub fn check_out(&self, hosts: &[&str]) {
        self.write("index.html", INDEX);
        self.declare(hosts);
    }
}

pub struct PageRig {
    pub server: PanelServer,
    pub trust: Arc<FsHostTrust>,
    pub cfg: PathBuf,
    /// The first project's only terminal.
    pub terminal: TermId,
    _scratch: ShortTempDir,
}

impl PageRig {
    pub fn new() -> PageRig {
        let scratch = ShortTempDir::new();
        let cfg = scratch.path().join("cfg");
        fs::create_dir(&cfg).unwrap();
        let trust = FsHostTrust::unwatched(&cfg, Arc::new(|_: &str| {}));
        let server = PanelServer::start(PanelServerConfig {
            served: Some(Arc::new(FsFileStore::new())),
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        let terminal = server.spawn_terminal();
        PageRig {
            terminal,
            server,
            trust,
            cfg,
            _scratch: scratch,
        }
    }

    pub fn project(&self) -> Project {
        Project {
            space: self.server.space.clone(),
        }
    }

    /// Another project with a terminal, which makes it a space.
    pub fn second_project(&self) -> Project {
        let at = self.server.dir.path().join("second");
        fs::create_dir_all(at.join(".git")).unwrap();
        let at = at.canonicalize().unwrap();
        self.server.spawn_terminal_in(&at);
        Project {
            space: SpaceId(at.to_str().unwrap().to_owned()),
        }
    }

    pub fn agent(&self, project: &Project) -> McpWire {
        let caller = McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(project.space.0.clone()),
            agent_socket: None,
            agent_program: None,
        };
        let mut wire = McpWire::open(&self.server, caller, Era::Modern);
        wire.wait_loaded();
        wire
    }

    pub fn app(&self, project: &Project) -> App {
        App::open(&self.server.socket, project)
    }

    pub fn file(&self) -> TrustFile {
        match fs::read(self.cfg.join("trust.json")) {
            Ok(bytes) => parse_trust_file(&bytes).unwrap(),
            Err(_) => TrustFile::empty(),
        }
    }

    pub fn record(&self, project: &Project) -> Option<PageRecord> {
        self.file().page(&project.space.0, PAGE).cloned()
    }

    /// Takes the page's approval back in trust.json, as `combine trust revoke` does.
    pub fn revoke_on_the_host(&self, project: &Project) {
        let record = self.record(project).expect("a record");
        let next = self.file().with_page(PageRecord {
            grant: PageGrant::Revoked,
            ..record
        });
        // Put in place whole, so a reader never finds half of it.
        let staged = self.cfg.join("staged");
        fs::write(&staged, next.encode()).unwrap();
        fs::rename(staged, self.cfg.join("trust.json")).unwrap();
    }

    /// Holds back every write of trust.json until the answer is dropped.
    pub fn hold_writes(&self) -> fs::File {
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.cfg.join(".trust.json.lock"))
            .unwrap();
        lock.lock().unwrap();
        lock
    }

    /// Waits for trust.json to say this of the page.
    pub fn recorded(&self, project: &Project, until: impl Fn(Option<&PageRecord>) -> bool) {
        assert!(wait_until(ANSWER_WAIT, || until(
            self.record(project).as_ref()
        )));
    }
}

pub fn create(agent: &mut McpWire, hosts: &[&str]) -> ToolResult {
    agent.tool(
        "create_panel",
        json!({"renderer": "web", "id": PAGE, "content": INDEX, "hosts": hosts}),
    )
}

pub fn ok(result: ToolResult) -> Value {
    assert!(!result.is_error, "{result:?}");
    result.body
}

/// An app's connection. It keeps the last panels it was told of the project, and the notices of
/// changed pages.
pub struct App {
    client: WireClient,
    space: String,
    next: u64,
    panels: Option<Panels>,
    changed: Vec<PageChanged>,
    replies: BTreeMap<u64, Vec<DaemonMessage>>,
}

impl App {
    fn open(socket: &Path, project: &Project) -> App {
        let (client, _) = WireClient::open(socket);
        let mut app = App {
            client,
            space: project.space.0.clone(),
            next: 0,
            panels: None,
            changed: Vec::new(),
            replies: BTreeMap::new(),
        };
        let request = app.request();
        app.client
            .send(&ClientMessage::WatchTerminals(WatchTerminals { request }));
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let request = app.request();
            app.client.send(&ClientMessage::WatchLayout(WatchLayout {
                request,
                space: app.space.clone(),
            }));
            match app.reply(request) {
                DaemonMessage::Layout(_) => return app,
                // The terminal that made the project a space may not have been seen yet.
                DaemonMessage::Error(error)
                    if error.code == ErrorCode::UnknownSpace && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => panic!("expected the layout, got {other:?}"),
            }
        }
    }

    pub fn request(&mut self) -> RequestId {
        self.next += 1;
        RequestId(self.next)
    }

    fn take(&mut self) {
        let of = |request: Option<RequestId>| request.map(|request| request.0);
        let message = self
            .client
            .recv_within(ANSWER_WAIT)
            .expect("the daemon said nothing more");
        let request = match &message {
            DaemonMessage::Panels(panels) => {
                if panels.space == self.space {
                    self.panels = Some(panels.clone());
                }
                return;
            }
            DaemonMessage::PageChanged(changed) => {
                self.changed.push(changed.clone());
                return;
            }
            DaemonMessage::Layout(layout) => of(layout.request),
            DaemonMessage::Error(error) => of(error.request),
            DaemonMessage::PageFiles(reply) => of(Some(reply.request)),
            DaemonMessage::PageProblem(reply) => of(Some(reply.request)),
            DaemonMessage::PageData(reply) => of(Some(reply.request)),
            DaemonMessage::PageApproved(reply) => of(Some(reply.request)),
            DaemonMessage::PageRevoked(reply) => of(Some(reply.request)),
            _ => None,
        };
        if let Some(request) = request {
            self.replies.entry(request).or_default().push(message);
        }
    }

    /// The next message that answers `request`.
    pub fn reply(&mut self, request: RequestId) -> DaemonMessage {
        loop {
            if let Some(replies) = self.replies.get_mut(&request.0) {
                if !replies.is_empty() {
                    return replies.remove(0);
                }
            }
            self.take();
        }
    }

    pub fn ask(&mut self, message: impl FnOnce(RequestId) -> ClientMessage) -> DaemonMessage {
        let request = self.request();
        self.client.send(&message(request));
        self.reply(request)
    }

    fn known(&self) -> Option<PageSummary> {
        let panels = &self.panels.as_ref()?.panels;
        let page = panels.iter().find(|panel| panel.id == PAGE)?;
        page.page.as_deref().cloned()
    }

    /// The page as the daemon tells it, once `until` holds of it.
    pub fn page(&mut self, until: impl Fn(&PageSummary) -> bool) -> PageSummary {
        loop {
            if let Some(page) = self.known().filter(|page| until(page)) {
                return page;
            }
            self.take();
        }
    }

    /// The page once it may load.
    pub fn opens(&mut self) -> PageSummary {
        self.page(|page| page.version.is_some() && page.ask.is_none())
    }

    /// The page once it waits for the user, for this reason.
    pub fn asks(&mut self, why: PageAskReason) -> PageSummary {
        self.page(|page| page.version.is_some() && page.ask == Some(why))
    }

    /// Waits for the panel to be told of no more.
    pub fn gone(&mut self) {
        while self.panels.is_none() || self.known().is_some() {
            self.take();
        }
    }

    /// The first notice of a changed page that `until` holds of. The ones before it go.
    pub fn notice(&mut self, until: impl Fn(&PageChanged) -> bool) -> PageChanged {
        loop {
            if let Some(at) = self.changed.iter().position(&until) {
                return self.changed.drain(..=at).next_back().unwrap();
            }
            self.take();
        }
    }

    pub fn files(&mut self, version: &str) -> Result<PageFiles, ErrorCode> {
        match self.version(version) {
            DaemonMessage::PageFiles(files) => Ok(files),
            DaemonMessage::Error(error) => Err(error.code),
            other => panic!("{other:?}"),
        }
    }

    /// Whatever `page_version` is answered with.
    pub fn version(&mut self, version: &str) -> DaemonMessage {
        let (space, version) = (self.space.clone(), version.to_owned());
        self.ask(|request| {
            ClientMessage::PageVersion(PageVersion {
                request,
                space,
                panel: PAGE.to_owned(),
                version,
            })
        })
    }

    /// Reads a whole file of a version.
    pub fn read(&mut self, version: &str, path: &str) -> Result<Vec<u8>, ErrorCode> {
        let request = self.request();
        self.client
            .send(&read_file(request, &self.space, version, path));
        let mut bytes = Vec::new();
        loop {
            match self.reply(request) {
                DaemonMessage::PageData(part) => {
                    assert_eq!(part.offset, bytes.len() as u64);
                    bytes.extend_from_slice(&part.bytes);
                    if bytes.len() as u64 == part.size {
                        return Ok(bytes);
                    }
                }
                DaemonMessage::Error(error) => return Err(error.code),
                other => panic!("{other:?}"),
            }
        }
    }

    pub fn approve(&mut self, version: &str) -> Result<(), ErrorCode> {
        let request = self.send_approve(version);
        self.done(request)
    }

    pub fn send_approve(&mut self, version: &str) -> RequestId {
        let request = self.request();
        self.client.send(&ClientMessage::ApprovePage(ApprovePage {
            request,
            space: self.space.clone(),
            panel: PAGE.to_owned(),
            version: version.to_owned(),
        }));
        request
    }

    pub fn send_revoke(&mut self) -> RequestId {
        let request = self.request();
        self.client.send(&ClientMessage::RevokePage(RevokePage {
            request,
            space: self.space.clone(),
            panel: PAGE.to_owned(),
        }));
        request
    }

    /// How the approval or revoke sent as `request` ended.
    pub fn done(&mut self, request: RequestId) -> Result<(), ErrorCode> {
        done(self.reply(request))
    }

    pub fn allow_changes(&mut self, version: &str) -> Result<(), ErrorCode> {
        let (space, version) = (self.space.clone(), version.to_owned());
        done(self.ask(|request| {
            ClientMessage::AllowPageChanges(AllowPageChanges {
                request,
                space,
                panel: PAGE.to_owned(),
                version,
            })
        }))
    }

    pub fn revoke(&mut self) -> Result<(), ErrorCode> {
        let request = self.send_revoke();
        self.done(request)
    }
}

fn done(reply: DaemonMessage) -> Result<(), ErrorCode> {
    match reply {
        DaemonMessage::PageApproved(_) | DaemonMessage::PageRevoked(_) => Ok(()),
        DaemonMessage::Error(error) => Err(error.code),
        other => panic!("{other:?}"),
    }
}

pub fn read_file(request: RequestId, space: &str, version: &str, path: &str) -> ClientMessage {
    ClientMessage::ReadPageFile(ReadPageFile {
        request,
        space: space.to_owned(),
        panel: PAGE.to_owned(),
        version: version.to_owned(),
        path: path.to_owned(),
    })
}

/// A connection that takes a frame only when the test asks for one, so the daemon can't get
/// ahead of it by more than the socket's buffers.
pub struct SlowReader {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl SlowReader {
    pub fn open(rig: &PageRig) -> SlowReader {
        let stream = connect_and_never_read(&rig.server.socket);
        stream.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        SlowReader { stream, reader }
    }

    pub fn send(&mut self, message: &ClientMessage) {
        combine_protocol::write_message(&mut self.stream, message).unwrap();
        self.stream.flush().unwrap();
    }

    pub fn next(&mut self) -> DaemonMessage {
        combine_protocol::read_message::<DaemonMessage, _>(&mut self.reader)
            .unwrap()
            .expect("the daemon closed the connection")
    }

    /// Reads on after a first part: how many bytes came before the error that ended it.
    pub fn until_error(&mut self) -> (u64, ErrorCode) {
        let mut got = 0;
        loop {
            match self.next() {
                DaemonMessage::PageData(part) => {
                    got = part.offset + part.bytes.len() as u64;
                    assert!(got < part.size, "the whole file came");
                }
                DaemonMessage::Error(error) => return (got, error.code),
                other => panic!("{other:?}"),
            }
        }
    }
}
