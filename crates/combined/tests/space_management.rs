#![cfg(feature = "test-support")]
//! Normal daemon RPC against a scripted framed peer on a scratch socket. No real core is
//! contacted; the real-core case lives in the verified lane.

mod daemon_support;

use std::collections::VecDeque;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use combine_protocol::{
    write_message, ClientMessage, ClosePreviewTerminal, CloseRemainingTerminal,
    CloseTerminalOutcome, DaemonMessage, HostId, ManagedSpace, McpCaller, McpOpen, RequestId,
    ShellOutcome, SpaceDirectoryEntry, SpaceManagement, SpaceManagementOp as Op,
    SpaceManagementOutcome as Reply, SpaceManagementRefusalCode as Code, SpaceManagementResult,
    TermId, TerminalAttention, WireMessage,
};
use combined::adapters::fs::data_dir::DataDir;
use combined::adapters::fs::file_store::FsHostDirectories;
use combined::adapters::herdr_core::{HerdrCoreBackend, HerdrCoreConfig};
use combined::ports::{DirectoryRead, HostDirectories, HostDirectory};
use combined::rpc::{self, ServeOptions, ServerHandle};
use combined::wiring::{ids::IdReservation, server_parts};
use daemon_support::{
    connect_and_never_read, wait_until, DaemonPaths, ShortTempDir, WireClient, ANSWER_WAIT,
};
use serde::Deserialize;
use serde_json::{json, value::RawValue, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::oneshot;

const HOST: &str = "space-host";
const PIN: &str = "scripted-core";
const METHODS: &[&str] = &[
    "doc.get",
    "doc.set",
    "terminal.get",
    "terminal.list",
    "terminal.run",
    "terminal.kill",
    "terminal.label",
    "events.subscribe",
    "terminal.attach",
];

#[derive(Debug, Deserialize)]
struct Request {
    id: u64,
    method: String,
    params: Box<RawValue>,
}

impl Request {
    fn params(&self) -> Value {
        serde_json::from_str(self.params.get()).unwrap()
    }
}

enum FrameReply {
    Result(String),
    Error(i64, &'static str),
    Disconnect,
    Raw(String),
}

impl From<Value> for FrameReply {
    fn from(value: Value) -> Self {
        Self::Result(value.to_string())
    }
}

struct SendReply {
    frame: FrameReply,
    wait: Option<oneshot::Receiver<()>>,
}

impl From<FrameReply> for SendReply {
    fn from(frame: FrameReply) -> Self {
        Self { frame, wait: None }
    }
}

type Hook = Box<dyn FnOnce(&mut Core, &Request) -> SendReply + Send>;

struct Core {
    pin: String,
    methods: Vec<&'static str>,
    version: u64,
    document: String,
    terminals: Vec<Value>,
    requests: Vec<String>,
    effects: Vec<(&'static str, Value)>,
    hooks: VecDeque<(&'static str, Hook)>,
    next_shell: u64,
}

impl Core {
    fn new() -> Self {
        Self {
            pin: PIN.into(),
            methods: METHODS.to_vec(),
            version: 1,
            document: r#"{"opaque":{"first":1e0,"second":18446744073709551617},"spaces":[],"after":[true,null]}"#.into(),
            terminals: Vec::new(),
            requests: Vec::new(),
            effects: Vec::new(),
            hooks: VecDeque::new(),
            next_shell: 0,
        }
    }

    fn request(&mut self, request: &Request) -> SendReply {
        if request.method == "events.subscribe" {
            return FrameReply::from(json!({"seq": 0, "terminals": self.terminals})).into();
        }
        if request.method == "terminal.list" && request.params()["all"] != true {
            return FrameReply::from(json!({"terminals": self.terminals})).into();
        }
        self.requests.push(request.method.clone());
        if matches!(self.hooks.front(), Some((method, _)) if *method == request.method) {
            return (self.hooks.pop_front().unwrap().1)(self, request);
        }
        self.respond(request).into()
    }

    fn respond(&mut self, request: &Request) -> FrameReply {
        match request.method.as_str() {
            "doc.get" => FrameReply::Result(format!(
                r#"{{"version":{},"value":{}}}"#,
                self.version, self.document
            )),
            "doc.set" => {
                #[derive(Deserialize)]
                struct Set<'a> {
                    name: String,
                    version: u64,
                    #[serde(borrow)]
                    value: &'a RawValue,
                }
                let set: Set<'_> = serde_json::from_str(request.params.get()).unwrap();
                assert_eq!(set.name, "herdr-app");
                if set.version != self.version {
                    return FrameReply::Error(-32000, "conflict");
                }
                self.version += 1;
                self.document = set.value.get().to_owned();
                self.effects.push(("doc.set", request.params()));
                json!({"version": self.version}).into()
            }
            "terminal.list" => json!({"terminals": self.terminals, "machines": []}).into(),
            "terminal.get" => {
                let params = request.params();
                self.terminals
                    .iter()
                    .find(|term| term["address"] == params["terminal"])
                    .cloned()
                    .map_or(FrameReply::Error(-32000, "not_found"), FrameReply::from)
            }
            "terminal.run" => {
                let params = request.params();
                self.next_shell += 1;
                let record = json!({
                    "address": format!("shell{}", self.next_shell), "created_ms": self.next_shell,
                    "state": "live", "cwd": params["cwd"], "labels": params["labels"], "argv": ["/bin/sh"],
                    "parent": null, "die_with_parent": false
                });
                self.terminals.push(record.clone());
                self.effects.push(("terminal.run", params));
                record.into()
            }
            "terminal.kill" => {
                let params = request.params();
                let Some(record) = self
                    .terminals
                    .iter_mut()
                    .find(|term| term["address"] == params["terminal"])
                else {
                    return FrameReply::Error(-32000, "not_found");
                };
                record["state"] = json!("finished");
                self.effects.push(("terminal.kill", params));
                record.clone().into()
            }
            "terminal.label" => {
                let params = request.params();
                let Some(record) = self
                    .terminals
                    .iter_mut()
                    .find(|term| term["address"] == params["terminal"])
                else {
                    return FrameReply::Error(-32000, "not_found");
                };
                for (key, value) in params["labels"].as_object().unwrap() {
                    // As the core does: an empty value takes the label away.
                    let labels = record["labels"].as_object_mut().unwrap();
                    if value == "" {
                        labels.remove(key);
                    } else {
                        labels.insert(key.clone(), value.clone());
                    }
                }
                let answer = record.clone();
                self.effects.push(("terminal.label", params));
                answer.into()
            }
            _ => panic!("unexpected peer request: {request:?}"),
        }
    }
}

async fn serve(stream: UnixStream, state: Arc<Mutex<Core>>) -> std::io::Result<()> {
    let mut stream = tokio::io::BufStream::new(stream);
    while stream.read_u8().await? != b'\n' {}
    let hello = {
        let core = state.lock().unwrap();
        json!({
            "jsonrpc": "2.0", "id": 0, "result": {
                "generation": 1, "version": "0.1.23", "framed": true,
                "core": { "id": core.pin, "name": "scripted" },
                "features": [], "methods": core.methods,
            },
        })
    };
    stream.write_all(format!("{hello}\n").as_bytes()).await?;
    stream.flush().await?;
    loop {
        let channel = stream.read_u32_le().await?;
        let kind = stream.read_u8().await?;
        let size = stream.read_u32_le().await?;
        let mut input = vec![0; size as usize];
        stream.read_exact(&mut input).await?;
        assert_eq!((channel, kind), (0, 0));
        let request: Request = serde_json::from_slice(&input).unwrap();
        let answer = state.lock().unwrap().request(&request);
        if let Some(wait) = answer.wait {
            let _ = wait.await;
        }
        let id = request.id;
        let body = match answer.frame {
            FrameReply::Disconnect => return Ok(()),
            FrameReply::Raw(raw) => raw,
            FrameReply::Error(code, kind) => json!({
                "jsonrpc": "2.0", "id": id, "error": {
                    "code": code, "message": kind, "data": { "kind": kind },
                },
            })
            .to_string(),
            FrameReply::Result(raw) => format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{raw}}}"#),
        };
        stream.write_u32_le(0).await?;
        stream.write_u8(0).await?;
        stream.write_u32_le(body.len() as u32).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
    }
}

struct Rig {
    daemon: ServerHandle,
    _runtime: Runtime,
    core: Arc<Mutex<Core>>,
    scratch: ShortTempDir,
    socket: PathBuf,
}

impl Rig {
    fn new() -> Self {
        Self::configured(ServeOptions::default(), None, |_, _| {})
    }

    fn configured(
        options: ServeOptions,
        directories: Option<Arc<dyn HostDirectories>>,
        setup: impl FnOnce(&mut Core, &str),
    ) -> Self {
        let scratch = ShortTempDir::new();
        let core_socket = scratch.path().join("scripted.sock");
        daemon_support::refuse_default_herdr_core(&core_socket, &scratch);
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = {
            let _entered = runtime.enter();
            UnixListener::bind(&core_socket).unwrap()
        };
        let mut core = Core::new();
        setup(&mut core, scratch.path().to_str().unwrap());
        let core = Arc::new(Mutex::new(core));
        let state = core.clone();
        runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, state.clone()));
            }
        });
        let backend = runtime
            .block_on(HerdrCoreBackend::connect(HerdrCoreConfig::new(core_socket)))
            .unwrap();
        let paths = DaemonPaths::in_scratch(&scratch, "d");
        let socket = paths.socket;
        let data_dir = DataDir::open(&paths.data_dir).unwrap();
        let (ids, id_base) = IdReservation::start(&data_dir.ids_json()).unwrap();
        let listener = rpc::socket::bind(&socket).unwrap();
        let daemon = rpc::spawn(
            listener,
            move || {
                drop(data_dir);
                let mut parts =
                    server_parts(Arc::new(backend), id_base, HostId(HOST.into()), ids).unwrap();
                if let Some(dirs) = directories {
                    parts.host_directories = dirs;
                }
                parts
            },
            options,
        )
        .unwrap();
        Self {
            daemon,
            _runtime: runtime,
            core,
            scratch,
            socket,
        }
    }

    fn client(&self) -> WireClient {
        let (client, welcome) = WireClient::open(&self.socket);
        assert_eq!(welcome.host_id, HostId(HOST.into()));
        client
    }

    fn folder(&self) -> &str {
        self.scratch.path().to_str().unwrap()
    }

    fn update<R>(&self, change: impl FnOnce(&mut Core) -> R) -> R {
        change(&mut self.core.lock().unwrap())
    }

    fn layout(&self, spaces: Vec<Value>, terminals: Vec<Value>) {
        self.update(|core| {
            core.document =
                json!({"opaque": ["kept", {"id": "alias"}], "spaces": spaces}).to_string();
            core.terminals = terminals;
        });
    }

    fn next<R: Into<SendReply>>(
        &self,
        method: &'static str,
        action: impl FnOnce(&mut Core, &Request) -> R + Send + 'static,
    ) {
        self.update(|core| {
            core.hooks
                .push_back((method, Box::new(move |core, req| action(core, req).into())))
        });
    }

    fn hold(&self, method: &'static str) -> (mpsc::Receiver<()>, oneshot::Sender<()>) {
        let (entered, seen) = mpsc::sync_channel(1);
        let (release, wait) = oneshot::channel();
        self.next(method, move |core, request| {
            let frame = core.respond(request);
            entered.send(()).unwrap();
            SendReply {
                frame,
                wait: Some(wait),
            }
        });
        (seen, release)
    }

    fn effect_methods(&self) -> Vec<&'static str> {
        self.update(|core| core.effects.iter().map(|(method, _)| *method).collect())
    }
}

fn send(client: &mut WireClient, request: u64, op: Op) {
    send_to(client, request, HOST, PIN, op);
}

fn send_to(client: &mut WireClient, request: u64, host: &str, pin: &str, op: Op) {
    client.send(&ClientMessage::SpaceManagement(SpaceManagement {
        request: RequestId(request),
        host_id: HostId(host.into()),
        instance: pin.into(),
        op,
    }));
}

fn receive(client: &WireClient, request: u64) -> Reply {
    let DaemonMessage::SpaceManagementResult(receipt) = client.recv() else {
        panic!("expected space management receipt");
    };
    assert_eq!(receipt.request, RequestId(request));
    receipt.result
}

fn call(client: &mut WireClient, request: u64, op: Op) -> Reply {
    send(client, request, op);
    receive(client, request)
}

fn create(folder: impl AsRef<Path>) -> Op {
    Op::Create {
        folder: folder.as_ref().to_str().unwrap().into(),
        name: "  New shell  ".into(),
    }
}

fn space(id: &str, folder: &str, tabs: Vec<Value>) -> Value {
    json!({"id": id, "name": id, "folder": folder, "tabs": tabs})
}

fn block(id: &str, terminal: &str) -> Value {
    json!({"id": id, "type": "block", "content": {"terminal": terminal}})
}

fn tab(id: &str, terminal: &str) -> Value {
    json!({"id": id, "root": block(id, terminal)})
}

fn record(id: &str, label: Option<&str>, created_ms: u64, folder: &str) -> Value {
    let labels = label.map_or_else(|| json!({}), |space| json!({"herdr.space": space}));
    json!({
        "address": id, "created_ms": created_ms, "cwd": folder, "state": "live",
        "labels": labels, "argv": ["/bin/sh"], "parent": null, "die_with_parent": false,
    })
}

fn inspect(id: &str) -> Op {
    Op::InspectSpace { space: id.into() }
}

fn preview(id: &str) -> Op {
    Op::PreviewClose { space: id.into() }
}

fn close(id: &str, offer: u64) -> Op {
    Op::Close {
        space: id.into(),
        offer,
    }
}

fn start(id: &str, offer: u64) -> Op {
    Op::StartShell {
        space: id.into(),
        offer,
    }
}

fn check(id: &str, created_ms: u64) -> Op {
    Op::CheckEndRecovery {
        terminal: TermId(id.into()),
        created_ms,
    }
}

fn refused(reply: Reply, expected: Code) {
    assert!(
        matches!(reply, Reply::Refused { code, .. } if code == expected),
        "expected {expected:?}: {reply:?}"
    );
}

fn close_offer(
    client: &mut WireClient,
    request: u64,
    id: &str,
) -> (u64, Vec<ClosePreviewTerminal>) {
    match call(client, request, preview(id)) {
        Reply::ClosePreview {
            offer,
            space,
            terminals,
            ..
        } if space.id == id => (offer, terminals),
        other => panic!("expected a close offer for {id}: {other:?}"),
    }
}

fn empty_offer(client: &mut WireClient, request: u64, id: &str) -> u64 {
    match call(client, request, inspect(id)) {
        Reply::SpaceInspection {
            empty: true,
            offer: Some(offer),
            space,
        } if space.id == id => offer,
        other => panic!("expected an empty space offer for {id}: {other:?}"),
    }
}

#[test]
fn create_cas_before_shell() {
    let rig = Rig::new();
    let mut client = rig.client();
    let Reply::Created { space, terminal } = call(&mut client, 7, long_named_create(rig.folder()))
    else {
        panic!("expected acknowledged add and shell");
    };
    assert_eq!(space.name, long_space_display_name());
    assert_eq!(space.folder, rig.folder());
    assert_eq!(space.id.len(), 34);
    assert!(space.id.starts_with("sp"));
    assert!(space.id[2..]
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
    assert_eq!(terminal, TermId("hc:shell1".into()));
    let core = rig.core.lock().unwrap();
    assert_eq!(
        core.requests,
        ["doc.get", "doc.set", "terminal.run"],
        "the only run follows the layout CAS"
    );
    assert_eq!(core.version, 2);
    assert_eq!(
        core.effects[0].1["value"]["spaces"],
        json!([{
            "id": space.id, "name": long_space_name().trim(), "folder": rig.folder(), "tabs": [],
        }])
    );
    assert_eq!(
        core.effects[1].1,
        json!({
            "cwd": rig.folder(), "no_parent": true, "labels": {
                "herdr.space": space.id, "where": format!("{} / ", long_space_name().trim()),
            },
        })
    );
    assert!(core
        .document
        .starts_with(r#"{"opaque":{"first":1e0,"second":18446744073709551617},"spaces":["#));
    assert!(core.document.ends_with(r#"],"after":[true,null]}"#));
}

fn long_space_name() -> String {
    format!("  Release   \u{202e}{}  ", "x".repeat(90))
}

fn long_space_display_name() -> String {
    format!("Release {}…", "x".repeat(55))
}

fn long_named_create(folder: &str) -> Op {
    Op::Create {
        folder: folder.into(),
        name: long_space_name(),
    }
}

fn long_named_space(id: &str, folder: &str, tabs: Vec<Value>) -> Value {
    let mut entry = space(id, folder, tabs);
    entry["name"] = json!(format!("\n{}", long_space_name()));
    entry
}

fn without_incarnation(mut record: Value) -> Value {
    record
        .as_object_mut()
        .unwrap()
        .remove("created_ms")
        .unwrap();
    record
}

#[test]
fn a_browse_may_start_at_the_daemons_home() {
    let home = ShortTempDir::new();
    let at = |path: &str| format!("{}{path}", home.path().to_str().unwrap());
    fs::create_dir_all(home.path().join("src/shop")).unwrap();
    let directories = FsHostDirectories {
        home: Some(home.path().to_owned()),
    };
    let rig = Rig::configured(
        ServeOptions::default(),
        Some(Arc::new(directories)),
        |_, _| {},
    );
    let mut client = rig.client();
    let browse = |path: &str| Op::Browse { path: path.into() };
    for (asked, folder, child) in [
        ("~", at(""), "src"),
        ("~/", at(""), "src"),
        ("~/src", at("/src"), "shop"),
        ("~//src/", at("/src"), "shop"),
    ] {
        let Reply::Directory { path, entries, .. } = call(&mut client, 1, browse(asked)) else {
            panic!("{asked} is a folder")
        };
        assert_eq!(path, folder);
        let entries: Vec<_> = entries.into_iter().map(|entry| entry.path).collect();
        assert_eq!(entries, [format!("{folder}/{child}")]);
    }
    for (op, asked) in [
        (browse("~ada"), "another user's"),
        (browse("~/missing"), "a missing folder"),
        (create("~"), "a create"),
        (create("~/src"), "a create below it"),
    ] {
        let Reply::Refused { code, .. } = call(&mut client, 2, op) else {
            panic!("{asked} is refused")
        };
        assert_eq!(code, Code::InvalidDirectory);
    }

    let nowhere = FsHostDirectories { home: None };
    assert!(nowhere.read("~".into(), DirectoryRead::Browse).is_err());
}

#[test]
fn browse_and_revalidate() {
    let rig = Rig::new();
    let parent = rig.scratch.path().join("children");
    fs::create_dir(&parent).unwrap();
    for number in 0..=1024 {
        fs::create_dir(parent.join(format!("child-{number:04}"))).unwrap();
    }
    let file = rig.scratch.path().join("file");
    let alias = rig.scratch.path().join("alias");
    fs::write(&file, b"never read").unwrap();
    symlink(&parent, &alias).unwrap();
    symlink(&alias, parent.join("link-child")).unwrap();
    #[cfg(not(target_os = "macos"))]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;
        fs::create_dir(parent.join(OsStr::from_bytes(b"\xff"))).unwrap();
    }
    let mut client = rig.client();
    let browse = |path: &Path| Op::Browse {
        path: path.to_str().unwrap().into(),
    };
    assert!(
        matches!(call(&mut client, 1, browse(Path::new("/"))), Reply::Directory {
        parent: None, path, ..
    } if path == "/")
    );
    let Reply::Directory {
        path,
        parent: up,
        entries,
        truncated,
    } = call(&mut client, 2, browse(&alias))
    else {
        panic!("explicit symlink should browse its target")
    };
    assert_eq!(Path::new(&path), alias);
    assert_eq!(up.as_deref(), Some(rig.folder()));
    assert!(truncated);
    assert_eq!(entries.len(), 200);
    assert!(entries.windows(2).all(|pair| pair[0].name < pair[1].name));
    assert!(entries.iter().all(
        |entry| entry.name.starts_with("child-") && Path::new(&entry.path).starts_with(&alias)
    ));
    let private = rig.scratch.path().join("private");
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
    // Root can open a mode-zero directory; the lane normally runs unprivileged.
    if fs::read_dir(&private).is_err() {
        refused(
            call(&mut client, 3, browse(&private)),
            Code::InvalidDirectory,
        );
    }
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    for invalid in [
        file.to_str().unwrap().to_owned(),
        format!("{}/missing", rig.folder()),
        "relative".into(),
        "/bad\0path".into(),
        format!("/{}", "x".repeat(4096)),
    ] {
        refused(
            call(
                &mut client,
                4,
                Op::Browse {
                    path: invalid.clone(),
                },
            ),
            Code::InvalidDirectory,
        );
        refused(
            call(&mut client, 5, create(&invalid)),
            Code::InvalidDirectory,
        );
    }
    let disappearing = rig.scratch.path().join("disappearing");
    fs::create_dir(&disappearing).unwrap();
    assert!(matches!(
        call(&mut client, 6, browse(&disappearing)),
        Reply::Directory { .. }
    ));
    let prior = disappearing.clone();
    rig.next("doc.set", move |_, _| {
        fs::remove_dir(&prior).unwrap();
        FrameReply::Error(-32000, "conflict")
    });
    refused(
        call(&mut client, 7, create(&disappearing)),
        Code::InvalidDirectory,
    );
    assert!(rig.effect_methods().is_empty());
    assert_eq!(
        rig.update(|core| core
            .requests
            .iter()
            .filter(|method| *method == "doc.set")
            .count()),
        1
    );
}

#[test]
fn adopted_tab_ids_are_readable() {
    let rig = Rig::new();
    let spaces = |second: &str| {
        vec![space(
            "a",
            rig.folder(),
            vec![tab("adopt:tb:t1", "t1"), tab(second, "t2")],
        )]
    };
    let records = || {
        vec![
            record("t1", Some("a"), 1, rig.folder()),
            record("t2", Some("a"), 2, rig.folder()),
        ]
    };
    rig.layout(spaces("adopt:tb:t2"), records());
    let mut client = rig.client();
    match call(&mut client, 1, Op::Inventory {}) {
        Reply::Inventory { spaces } => assert_eq!(spaces.len(), 1),
        other => panic!("adopted tabs must not hide the inventory: {other:?}"),
    }
    let (_, terminals) = close_offer(&mut client, 2, "a");
    assert_eq!(terminals.len(), 2);

    for bad in ["adopt:tb:t1", ""] {
        rig.layout(spaces(bad), records());
        refused(
            call(&mut client, 3, Op::Inventory {}),
            Code::LayoutUnreadable,
        );
    }
}

#[test]
fn close_exact_zero_one_many() {
    for count in [0usize, 1, 3] {
        let rig = Rig::new();
        let mut finished = record("exited", Some("a"), 1, rig.folder());
        finished["state"] = json!("finished");
        let mut tabs = vec![tab("old", "exited")];
        let mut records = vec![
            finished,
            without_incarnation(record("unrelated", None, 1, rig.folder())),
        ];
        for i in 0..count {
            let address = format!("t{i}");
            let mut term = record(&address, Some("a"), i as u64 + 10, rig.folder());
            if i != 2 {
                tabs.push(tab(&format!("tab{i}"), &address));
                term["status"] = json!({"state": if i == 0 { "working" } else { "blocked" }});
                term["labels"]["name"] = json!(format!("  Terminal {i}\n "));
            }
            records.push(term);
        }
        rig.layout(vec![long_named_space("a", rig.folder(), tabs)], records);
        let mut client = rig.client();
        let expected = ManagedSpace {
            id: "a".into(),
            name: long_space_display_name(),
            folder: rig.folder().into(),
        };
        assert_eq!(
            call(&mut client, 1, Op::Inventory {}),
            Reply::Inventory {
                spaces: vec![expected.clone()],
            },
        );
        let Reply::ClosePreview {
            offer,
            space,
            terminals,
            ..
        } = call(&mut client, 2, preview("a"))
        else {
            panic!("an unrelated record without an incarnation must not block a preview");
        };
        assert_eq!(space, expected);
        assert_eq!(terminals.len(), count);
        for (i, seen) in terminals.iter().enumerate() {
            assert_eq!(seen.id, TermId(format!("hc:t{i}")));
            if i == 2 {
                assert_eq!((seen.name.as_str(), seen.attention), ("sh", None));
            } else {
                assert_eq!(seen.name, format!("Terminal {i}"));
                assert_eq!(
                    seen.attention,
                    Some(if i == 0 {
                        TerminalAttention::Working
                    } else {
                        TerminalAttention::Blocked
                    })
                );
            }
        }
        assert_eq!(
            call(&mut client, 3, close("a", offer)),
            Reply::Closed {
                space: expected,
                ended_count: count as u32,
            },
        );
        let mut effects = vec!["doc.set"];
        effects.extend(std::iter::repeat_n("terminal.kill", count));
        assert_eq!(rig.effect_methods(), effects);
        assert!(
            matches!(call(&mut client, 4, Op::Inventory {}), Reply::Inventory { spaces } if spaces.is_empty())
        );
    }
}

#[test]
fn close_preserves_same_folder_neighbors() {
    let rig = Rig::new();
    let a = space(
        "a",
        rig.folder(),
        vec![json!({
            "id": "tab-a", "root": {"id": "root", "type": "stack", "active": "mod",
                "children": [
                    {"id": "mod", "type": "block", "content": {"mod": "palette"}},
                    block("inactive", "inactive")
                ],
                "floating": [{"id": "float", "content": {"terminal": "float"}}],
            }
        })],
    );
    let b = space("b", rig.folder(), vec![tab("tab-b", "peer")]);
    let records = [
        ("float", None),
        ("inactive", Some("a")),
        ("orphan", Some("a")),
        ("peer", Some("b")),
        ("unmanaged", None),
        ("unmanaged-template", Some("")),
        ("child", None),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (id, label))| {
        let mut term = record(id, label, i as u64 + 1, rig.folder());
        if id == "child" {
            term["parent"] = json!("inactive");
        }
        term
    })
    .collect();
    rig.layout(vec![b.clone(), a], records);
    let mut first = rig.client();
    let mut other = rig.client();
    let (offer, list) = close_offer(&mut first, 1, "a");
    assert_eq!(
        list.into_iter().map(|term| term.id.0).collect::<Vec<_>>(),
        ["hc:float", "hc:inactive", "hc:orphan"]
    );
    refused(call(&mut other, 1, close("a", offer)), Code::StalePreview);
    refused(call(&mut first, 2, close("b", offer)), Code::StalePreview);
    assert!(matches!(
        call(&mut first, 3, close("a", offer)),
        Reply::Closed { ended_count: 3, .. }
    ));
    rig.update(|core| {
        let expected = json!({"opaque": ["kept", {"id": "alias"}], "spaces": [b]});
        assert_eq!(
            serde_json::from_str::<Value>(&core.document).unwrap(),
            expected
        );
        assert_eq!(
            core.terminals
                .iter()
                .filter(|term| term["state"] == "live")
                .map(|term| term["address"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["peer", "unmanaged", "unmanaged-template", "child"]
        );
    });
}

#[test]
fn ownership_refuses_ambiguity() {
    let rig = Rig::new();
    let mut client = rig.client();
    let local = record("t", Some("a"), 1, rig.folder());
    let a = |tabs| space("a", rig.folder(), tabs);
    let b = |tabs| space("b", rig.folder(), tabs);
    for (spaces, records, expected) in [
        (
            vec![a(vec![tab("a-one", "t"), tab("a-two", "t")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![tab("a-one", "t")]), b(vec![tab("b-one", "t")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![tab("a-one", "work/t")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![tab("a-one", "invalid terminal")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![tab("a-one", "missing")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![]), b(vec![tab("b-one", "t")])],
            vec![local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![tab("a-one", "t")])],
            vec![record("t", Some("b"), 1, rig.folder())],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![])],
            vec![local.clone(), local.clone()],
            Code::AmbiguousOwnership,
        ),
        (
            vec![a(vec![
                json!({"id":"a-one", "root":{"id":"bad", "type":"new-pane"}}),
            ])],
            vec![local],
            Code::LayoutUnreadable,
        ),
        (vec![a(vec![]), a(vec![])], vec![], Code::LayoutUnreadable),
    ] {
        rig.layout(spaces, records);
        refused(call(&mut client, 1, preview("a")), expected);
        refused(call(&mut client, 2, close("a", 1)), Code::StalePreview);
    }
    assert!(rig.effect_methods().is_empty());
}

#[test]
fn close_refuses_contradictory_finished_membership() {
    let rig = Rig::new();
    let folder = rig.folder();
    let mut exited = record("exited", Some("a"), 1, folder);
    exited["state"] = json!("finished");
    rig.layout(
        vec![
            space(
                "a",
                folder,
                vec![tab("old", "exited"), tab("current", "live")],
            ),
            space("b", folder, vec![]),
        ],
        vec![exited, record("live", Some("a"), 2, folder)],
    );
    let mut client = rig.client();
    let (offer, terminals) = close_offer(&mut client, 1, "a");
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].id, TermId("hc:live".into()));

    rig.update(|core| core.terminals[0]["labels"]["herdr.space"] = json!("b"));
    refused(
        call(&mut client, 2, close("a", offer)),
        Code::AmbiguousOwnership,
    );
    rig.update(|core| assert_eq!(core.requests, ["doc.get", "terminal.list"].repeat(2)));
}

#[test]
fn inspect_and_start_refuse_contradictory_finished_membership() {
    let rig = Rig::new();
    let folder = rig.folder();
    let mut exited = record("exited", Some("a"), 1, folder);
    exited["state"] = json!("finished");
    rig.layout(
        vec![space("a", folder, vec![]), space("b", folder, vec![])],
        vec![exited.clone()],
    );
    let mut client = rig.client();
    let offer = empty_offer(&mut client, 1, "a");

    rig.layout(
        vec![
            space("a", folder, vec![]),
            space("b", folder, vec![tab("old", "exited")]),
        ],
        vec![exited],
    );
    let inspection = call(&mut rig.client(), 2, inspect("a"));
    refused(
        call(&mut client, 3, start("a", offer)),
        Code::AmbiguousOwnership,
    );
    refused(inspection, Code::AmbiguousOwnership);
    rig.update(|core| assert_eq!(core.requests, ["doc.get", "terminal.list"].repeat(3)));
}

#[test]
fn close_rechecks_preview_on_retry() {
    for change in [
        "new member",
        "changed label",
        "renamed terminal",
        "blocked",
        "new incarnation",
        "renamed space",
    ] {
        let rig = Rig::new();
        rig.layout(
            vec![space("a", rig.folder(), vec![tab("first", "t")])],
            vec![
                record("t", Some("a"), 1, rig.folder()),
                record("extra", None, 2, rig.folder()),
            ],
        );
        let mut client = rig.client();
        let (offer, _) = close_offer(&mut client, 1, "a");
        rig.next("doc.set", move |core, _| {
            core.version += 1;
            match change {
                "new member" => core.terminals[1]["labels"]["herdr.space"] = json!("a"),
                "changed label" => core.terminals[0]["labels"]["herdr.space"] = json!("b"),
                "renamed terminal" => core.terminals[0]["labels"]["name"] = json!("changed"),
                "blocked" => core.terminals[0]["status"] = json!({"state": "blocked"}),
                "new incarnation" => core.terminals[0]["created_ms"] = json!(12),
                "renamed space" => {
                    let mut doc: Value = serde_json::from_str(&core.document).unwrap();
                    // The display name is unchanged, but confirmation still binds the raw entry.
                    doc["spaces"][0]["name"] = json!("  a ");
                    core.document = doc.to_string();
                }
                _ => unreachable!(),
            }
            FrameReply::Error(-32000, "conflict")
        });
        refused(
            call(&mut client, 2, close("a", offer)),
            if change == "changed label" {
                Code::AmbiguousOwnership
            } else {
                Code::StalePreview
            },
        );
        refused(call(&mut client, 3, close("a", offer)), Code::StalePreview);
        assert!(rig.effect_methods().is_empty(), "{change}");
        assert_eq!(
            rig.update(|core| core
                .requests
                .iter()
                .filter(|method| *method == "doc.set")
                .count()),
            1
        );
    }
}

#[test]
fn cas_rebases_only_known_conflicts() {
    for creating in [true, false] {
        for error in [None, Some("conflict"), Some("unavailable")] {
            let rig = Rig::new();
            rig.layout(
                vec![space("a", rig.folder(), vec![tab("tab-a", "t")])],
                vec![record("t", Some("a"), 8, rig.folder())],
            );
            let mut client = rig.client();
            let op = if creating {
                create(rig.folder())
            } else {
                let (offer, _) = close_offer(&mut client, 1, "a");
                close("a", offer)
            };
            let attempts = if error == Some("conflict") { 4 } else { 1 };
            for _ in 0..attempts {
                rig.next("doc.set", move |core, _| {
                    core.version += 1;
                    if !core.document.contains("\"concurrent\"") {
                        core.document.insert_str(
                            1,
                            r#""concurrent":{"precise":1.0100,"long":18446744073709551617},"#,
                        );
                    }
                    FrameReply::Error(-32000, error.unwrap_or("conflict"))
                });
            }
            let answer = call(&mut client, 2, op);
            if let Some(kind) = error {
                refused(
                    answer,
                    if kind == "conflict" {
                        Code::LayoutConflict
                    } else {
                        Code::Unavailable
                    },
                );
                assert!(rig.effect_methods().is_empty());
            } else {
                assert!(matches!(
                    answer,
                    Reply::Created { .. } | Reply::Closed { ended_count: 1, .. }
                ));
                assert_eq!(
                    rig.effect_methods(),
                    [
                        "doc.set",
                        if creating {
                            "terminal.run"
                        } else {
                            "terminal.kill"
                        }
                    ]
                );
            }
            rig.update(|core| {
                assert!(core.document.starts_with(
                    r#"{"concurrent":{"precise":1.0100,"long":18446744073709551617},"#
                ));
                assert_eq!(
                    core.requests
                        .iter()
                        .filter(|method| *method == "doc.set")
                        .count(),
                    attempts + usize::from(error.is_none())
                );
            });
        }
    }
}

#[test]
fn precommit_refusals_are_effect_free() {
    for (version, bad, no_method, expected) in [
        // Deleted. One that was never written is `the_first_space_writes_the_document`'s.
        (42, "null", false, Code::LayoutMissing),
        (0, r#"{"spaces":[]}"#, false, Code::LayoutUnreadable),
        (1, r#"{"spaces":42}"#, false, Code::LayoutUnreadable),
        (
            1,
            r#"{"spaces":[],"spaces":[]}"#,
            false,
            Code::LayoutUnreadable,
        ),
        (1, r#"{"spaces":[]}"#, true, Code::UnsupportedHost),
    ] {
        let rig = Rig::new();
        rig.layout(
            vec![space("a", rig.folder(), vec![tab("first", "t")])],
            vec![record("t", Some("a"), 1, rig.folder())],
        );
        let mut client = rig.client();
        let (offer, _) = close_offer(&mut client, 1, "a");
        rig.update(|core| {
            core.version = version;
            core.document = bad.into();
            if no_method {
                core.methods.retain(|name| *name != "doc.set");
            }
        });
        refused(call(&mut client, 2, create(rig.folder())), expected);
        refused(call(&mut client, 3, close("a", offer)), expected);
        assert!(rig.effect_methods().is_empty());
    }
    let rig = Rig::new();
    let mut client = rig.client();
    for name in ["    ".to_owned(), "a\nb".into(), "é".repeat(129)] {
        refused(
            call(
                &mut client,
                1,
                Op::Create {
                    folder: rig.folder().into(),
                    name,
                },
            ),
            Code::InvalidName,
        );
    }
    assert!(rig.update(|core| core.requests.is_empty()));
}

/// A core whose document was never written, as on a new machine.
fn unwritten() -> Rig {
    let rig = Rig::new();
    rig.update(|core| {
        core.version = 0;
        core.document = "null".into();
    });
    rig
}

#[test]
fn the_first_space_writes_the_document() {
    let rig = unwritten();
    let mut client = rig.client();
    // Nothing but Create does.
    refused(call(&mut client, 1, Op::Inventory {}), Code::LayoutMissing);
    refused(call(&mut client, 2, preview("a")), Code::LayoutMissing);
    refused(call(&mut client, 3, inspect("a")), Code::LayoutMissing);
    // Nor a Create that can't go on.
    let gone = rig.scratch.path().join("gone");
    refused(call(&mut client, 4, create(gone)), Code::InvalidDirectory);
    assert!(rig.effect_methods().is_empty());

    let Reply::Created { space, .. } = call(&mut client, 5, create(rig.folder())) else {
        panic!("expected the first space");
    };
    let entry = |space: &ManagedSpace| json!({"id": space.id, "name": space.name, "folder": space.folder, "tabs": []});
    rig.update(|core| {
        assert_eq!(core.effects[0].1["version"], 0);
        assert_eq!(
            core.effects[0].1["value"],
            json!({"spaces": [entry(&space)]})
        );
    });
    // The next one is added to it.
    let Reply::Created { space: second, .. } = call(&mut client, 6, create(rig.folder())) else {
        panic!("expected the second space");
    };
    assert_eq!(
        rig.effect_methods(),
        ["doc.set", "terminal.run", "doc.set", "terminal.run"]
    );
    rig.update(|core| {
        assert_eq!(core.version, 2);
        assert_eq!(
            serde_json::from_str::<Value>(&core.document).unwrap(),
            json!({"spaces": [entry(&space), entry(&second)]})
        );
    });
}

#[test]
fn a_document_somebody_else_writes_first_wins() {
    // Written, written and deleted, or not one: each between the read and the write.
    for (version, theirs, expected) in [
        (1, r#"{"theirs":1.0100,"spaces":[]}"#, None),
        (2, "null", Some(Code::LayoutMissing)),
        (1, r#"["else"]"#, Some(Code::LayoutUnreadable)),
    ] {
        let rig = unwritten();
        rig.next("doc.set", move |core, request| {
            core.version = version;
            core.document = theirs.into();
            core.respond(request)
        });
        let mut client = rig.client();
        let answer = call(&mut client, 1, create(rig.folder()));
        if let Some(expected) = expected {
            refused(answer, expected);
            assert!(rig.effect_methods().is_empty());
            rig.update(|core| assert_eq!(core.document, theirs));
            continue;
        }
        let Reply::Created { space, .. } = answer else {
            panic!("expected the space in their document");
        };
        assert_eq!(rig.effect_methods(), ["doc.set", "terminal.run"]);
        rig.update(|core| {
            assert_eq!(core.version, 2);
            assert!(core.document.starts_with(r#"{"theirs":1.0100,"spaces":[{"#));
            assert!(core.document.contains(&space.id));
        });
    }
}

#[test]
fn an_unknown_answer_to_the_first_document_is_not_tried_again() {
    for landed in [true, false] {
        let rig = unwritten();
        rig.next("doc.set", move |core, request| {
            if landed {
                core.respond(request);
            }
            FrameReply::Disconnect
        });
        let mut client = rig.client();
        let answer = call(&mut client, 1, create(rig.folder()));
        assert!(matches!(answer, Reply::CommitUnknown { .. }), "{answer:?}");
        rig.update(|core| {
            assert_eq!(core.requests, ["doc.get", "doc.set"]);
            assert_eq!(core.version, u64::from(landed));
        });
    }
}

#[test]
fn cas_unknown_does_not_run_or_kill() {
    for creating in [true, false] {
        for ack in [
            "lost after commit",
            "lost before commit",
            "wrong id",
            "same version",
            "malformed",
        ] {
            let rig = Rig::new();
            rig.layout(
                vec![long_named_space("a", rig.folder(), vec![tab("first", "t")])],
                vec![record("t", Some("a"), 1, rig.folder())],
            );
            let mut client = rig.client();
            let op = if creating {
                long_named_create(rig.folder())
            } else {
                let (offer, _) = close_offer(&mut client, 1, "a");
                close("a", offer)
            };
            rig.next("doc.set", move |core, request| match ack {
                "lost after commit" => {
                    core.respond(request);
                    FrameReply::Disconnect
                }
                "lost before commit" => FrameReply::Disconnect,
                "wrong id" => FrameReply::Raw(format!(
                    r#"{{"jsonrpc":"2.0","id":{},"result":{{"version":2}}}}"#,
                    request.id + 1
                )),
                "same version" => json!({"version": 1}).into(),
                "malformed" => json!({"version": "2"}).into(),
                _ => unreachable!(),
            });
            let reply = call(&mut client, 2, op);
            assert!(
                matches!(reply, Reply::CommitUnknown { space, .. }
                    if space.name == long_space_display_name() && space.folder == rig.folder()
                        && if creating { space.id.starts_with("sp") } else { space.id == "a" }),
                "{ack}"
            );
            assert_eq!(
                rig.effect_methods(),
                if ack == "lost after commit" {
                    vec!["doc.set"]
                } else {
                    vec![]
                }
            );
            rig.update(|core| {
                assert_eq!(
                    core.requests
                        .iter()
                        .filter(|method| *method == "doc.set")
                        .count(),
                    1
                )
            });
        }
        let rig = Rig::new();
        rig.layout(vec![space("a", rig.folder(), vec![])], vec![]);
        rig.update(|core| core.version = u64::MAX);
        let mut client = rig.client();
        let (offer, _) = close_offer(&mut client, 1, "a");
        refused(
            call(
                &mut client,
                2,
                if creating {
                    create(rig.folder())
                } else {
                    close("a", offer)
                },
            ),
            Code::LayoutUnreadable,
        );
        assert!(rig.update(|core| !core.requests.iter().any(|method| method == "doc.set")));
    }
}

#[test]
fn shell_failure_leaves_empty_space() {
    for (fault, expected, live) in [
        ("refused", ShellOutcome::NotStarted, false),
        ("not sent after pin loss", ShellOutcome::NotStarted, false),
        ("lost without shell", ShellOutcome::Unknown, false),
        ("lost with shell", ShellOutcome::Unknown, true),
        ("bad reply id", ShellOutcome::Unknown, true),
    ] {
        let rig = Rig::new();
        if fault == "not sent after pin loss" {
            rig.next("doc.set", |core, request| {
                let result = core.respond(request);
                core.pin = "replacement".into();
                result
            });
        } else {
            rig.next("terminal.run", move |core, request| {
                if live {
                    core.respond(request);
                }
                match fault {
                    "refused" => FrameReply::Error(-32000, "spawn_failed"),
                    "bad reply id" => json!({"address": "remote/wrong"}).into(),
                    _ => FrameReply::Disconnect,
                }
            });
        }
        let mut client = rig.client();
        let answer = call(&mut client, 1, long_named_create(rig.folder()));
        let Reply::CreateIncomplete { space, shell, .. } = answer else {
            panic!("{fault}: {answer:?}");
        };
        assert_eq!(shell, expected, "{fault}");
        assert_eq!(space.name, long_space_display_name());
        rig.update(|core| {
            let value: Value = serde_json::from_str(&core.document).unwrap();
            assert_eq!(
                value["spaces"],
                json!([{
                    "id": space.id, "name": long_space_name().trim(), "folder": rig.folder(), "tabs": [],
                }])
            );
            assert_eq!(core.version, 2);
            assert_eq!(
                core.requests
                    .iter()
                    .filter(|method| *method == "terminal.run")
                    .count(),
                usize::from(fault != "not sent after pin loss")
            );
            assert_eq!(core.terminals.len(), usize::from(live));
            core.pin = PIN.into();
        });
        assert!(matches!(call(&mut client, 2, inspect(&space.id)),
            Reply::SpaceInspection { space: inspected, empty, offer }
                if inspected == space && empty == !live && offer.is_some() == !live));
        assert_eq!(
            rig.effect_methods(),
            if live {
                vec!["doc.set", "terminal.run"]
            } else {
                vec!["doc.set"]
            }
        );
    }
}

#[test]
fn start_shell_requires_fresh_empty_offer() {
    for change in [
        "rename",
        "folder",
        "reference",
        "orphan",
        "cwd missing",
        "state missing",
        "incarnation missing",
        "different core",
        "none",
    ] {
        let rig = Rig::new();
        let folder = rig.scratch.path().join("cwd");
        fs::create_dir(&folder).unwrap();
        let stored = folder.to_str().unwrap();
        rig.layout(
            vec![long_named_space("a", stored, vec![])],
            vec![without_incarnation(record("unrelated", None, 1, stored))],
        );
        let mut client = rig.client();
        let offer = empty_offer(&mut client, 1, "a");
        send_to(&mut client, 2, HOST, "wrong-pin", start("a", offer));
        refused(receive(&client, 2), Code::HostChanged);
        rig.update(|core| {
            let mut doc: Value = serde_json::from_str(&core.document).unwrap();
            match change {
                "rename" => doc["spaces"][0]["name"] = json!(long_space_name()),
                "folder" => doc["spaces"][0]["folder"] = json!(rig.folder()),
                "reference" => {
                    doc["spaces"][0]["tabs"] = json!([tab("new", "t")]);
                    core.terminals.push(record("t", None, 1, stored));
                }
                "orphan" => core.terminals.push(record("t", Some("a"), 1, stored)),
                "cwd missing" => fs::remove_dir(&folder).unwrap(),
                "state missing" => {
                    let mut term = record("t", Some("a"), 1, stored);
                    term.as_object_mut().unwrap().remove("state");
                    core.terminals.push(term);
                }
                "incarnation missing" => {
                    core.terminals
                        .push(without_incarnation(record("t", Some("a"), 1, stored)));
                }
                "different core" => core.pin = "different".into(),
                _ => {}
            }
            core.document = doc.to_string();
        });
        let result = call(&mut client, 3, start("a", offer));
        if change == "none" {
            assert!(matches!(result, Reply::ShellStarted { space, terminal }
                    if space.id == "a" && space.name == long_space_display_name()
                        && space.folder == stored && terminal.0 == "hc:shell1"));
            assert_eq!(rig.effect_methods(), ["terminal.run"]);
            rig.update(|core| {
                // The name has a line break, so the shell goes without a `where`.
                assert_eq!(
                    core.effects[0].1,
                    json!({
                        "cwd": stored, "labels": {"herdr.space": "a"}, "no_parent": true,
                    })
                )
            });
        } else {
            refused(
                result,
                match change {
                    "rename" | "folder" | "reference" => Code::StaleEmptyCheck,
                    "orphan" => Code::SpaceNotEmpty,
                    "cwd missing" => Code::InvalidDirectory,
                    "state missing" | "incarnation missing" => Code::AmbiguousOwnership,
                    "different core" => Code::HostChanged,
                    _ => unreachable!(),
                },
            );
            assert!(rig.effect_methods().is_empty(), "{change}");
        }
        refused(
            call(&mut client, 4, start("a", offer)),
            Code::StaleEmptyCheck,
        );
        assert_eq!(rig.update(|core| core.version), 1);
    }
}

#[test]
fn start_shell_incomplete_does_not_edit_or_replay() {
    for expected in [ShellOutcome::NotStarted, ShellOutcome::Unknown] {
        let rig = Rig::new();
        rig.layout(vec![long_named_space("a", rig.folder(), vec![])], vec![]);
        let mut client = rig.client();
        let offer = empty_offer(&mut client, 1, "a");
        let before = rig.update(|core| core.document.clone());
        rig.next("terminal.run", move |_, _| match expected {
            ShellOutcome::NotStarted => FrameReply::Error(-32000, "spawn_failed"),
            ShellOutcome::Unknown => FrameReply::Disconnect,
        });
        assert!(matches!(
            call(&mut client, 2, start("a", offer)),
            Reply::StartShellIncomplete { space, shell, .. } if space.id == "a"
                && space.name == long_space_display_name() && space.folder == rig.folder()
                && shell == expected,
        ));
        refused(
            call(&mut client, 3, start("a", offer)),
            Code::StaleEmptyCheck,
        );
        rig.update(|core| {
            assert_eq!(core.version, 1);
            assert_eq!(core.document, before);
            assert_eq!(
                core.requests
                    .iter()
                    .filter(|method| *method == "terminal.run")
                    .count(),
                1
            );
        });
        assert_ne!(empty_offer(&mut client, 1, "a"), offer);
        assert!(rig.effect_methods().is_empty());
    }
}

#[test]
fn close_post_commit_fences() {
    let rig = Rig::new();
    rig.layout(
        vec![long_named_space("a", rig.folder(), vec![])],
        ["a1", "a2", "a3", "a4"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| record(id, Some("a"), i as u64 + 1, rig.folder()))
            .collect(),
    );
    let mut client = rig.client();
    let (offer, _) = close_offer(&mut client, 1, "a");
    rig.next("doc.set", |core, request| {
        let result = core.respond(request);
        core.terminals[0]["state"] = json!("finished");
        result
    });
    rig.next("terminal.kill", |_, request| {
        assert_eq!(request.params()["terminal"], "a2");
        FrameReply::Error(-32000, "unavailable")
    });
    rig.next("terminal.kill", |core, request| {
        assert_eq!(request.params()["terminal"], "a3");
        core.respond(request);
        FrameReply::Disconnect
    });
    let answer = call(&mut client, 2, close("a", offer));
    let Reply::CloseIncomplete {
        ended_count,
        remaining,
        space: closed_space,
        ..
    } = answer
    else {
        panic!("{answer:?}")
    };
    assert_eq!(ended_count, 1);
    assert_eq!(closed_space.id, "a");
    assert_eq!(closed_space.name, long_space_display_name());
    assert_eq!(closed_space.folder, rig.folder());
    assert_eq!(
        remaining
            .into_iter()
            .map(|row| (row.id.0, row.created_ms, row.name, row.outcome))
            .collect::<Vec<_>>(),
        [
            ("hc:a2".into(), 2, "sh".into(), CloseTerminalOutcome::Failed),
            (
                "hc:a3".into(),
                3,
                "sh".into(),
                CloseTerminalOutcome::Unknown
            ),
            (
                "hc:a4".into(),
                4,
                "sh".into(),
                CloseTerminalOutcome::NotAttempted
            ),
        ]
    );
    assert_eq!(rig.effect_methods(), ["doc.set", "terminal.kill"]);
    refused(call(&mut client, 3, close("a", offer)), Code::StalePreview);
    assert!(
        matches!(call(&mut client, 4, Op::Inventory {}), Reply::Inventory { spaces } if spaces.is_empty())
    );

    for change in [
        "pin",
        "reappeared",
        "claimed elsewhere",
        "different label",
        "different incarnation",
        "unreadable",
        "deadline",
    ] {
        let rig = Rig::new();
        rig.layout(
            vec![space("a", rig.folder(), vec![])],
            vec![record("t", Some("a"), 4, rig.folder())],
        );
        let mut client = rig.client();
        let (offer, _) = close_offer(&mut client, 1, "a");
        rig.next("doc.set", move |core, request| {
            let result = core.respond(request);
            match change {
                "pin" => core.pin = "changed".into(),
                "reappeared" => {
                    core.document = json!({"spaces": [space("a", "/else", vec![])]}).to_string()
                }
                "claimed elsewhere" => {
                    core.document =
                        json!({"spaces": [space("b", "/else", vec![tab("other", "t")])]})
                            .to_string()
                }
                "different label" => core.terminals[0]["labels"]["herdr.space"] = json!("b"),
                "different incarnation" => core.terminals[0]["created_ms"] = json!(5),
                "unreadable" => core.document = json!({"spaces": 0}).to_string(),
                _ => {}
            }
            result
        });
        let held = if change == "deadline" {
            Some(rig.hold("terminal.get"))
        } else {
            None
        };
        let answer = call(&mut client, 2, close("a", offer));
        assert!(
            matches!(answer, Reply::CloseIncomplete { ended_count: 0, remaining, .. }
            if remaining == [CloseRemainingTerminal {
                id: TermId("hc:t".into()), name: "sh".into(), created_ms: 4, outcome: CloseTerminalOutcome::NotAttempted,
            }]),
            "{change}"
        );
        drop(held);
        assert_eq!(rig.effect_methods(), ["doc.set"], "{change}");
    }
}

#[test]
fn close_refuses_unreadable_parent_links_without_effects() {
    let rig = Rig::new();
    let root = record("t1", Some("a"), 1, rig.folder());
    let unknown = record("t2", Some("b"), 2, rig.folder());
    rig.layout(vec![space("a", rig.folder(), vec![])], vec![root, unknown]);
    let mut client = rig.client();
    let (offer, _) = close_offer(&mut client, 1, "a");
    rig.update(|core| {
        core.terminals[1].as_object_mut().unwrap().remove("parent");
    });
    refused(
        call(&mut client, 2, close("a", offer)),
        Code::UnverifiedDependencies,
    );
    refused(
        call(&mut client, 3, preview("a")),
        Code::UnverifiedDependencies,
    );
    assert!(rig.effect_methods().is_empty());
}

#[test]
fn close_refuses_when_a_linked_core_may_hide_dependents() {
    let rig = Rig::new();
    rig.layout(
        vec![space("a", rig.folder(), vec![])],
        vec![record("t1", Some("a"), 1, rig.folder())],
    );
    let mut client = rig.client();
    let (offer, _) = close_offer(&mut client, 1, "a");
    rig.next("terminal.list", |core, _| {
        FrameReply::from(json!({
            "terminals": core.terminals,
            "machines": [{"machine": {"id": "elsewhere"}, "state": "unreachable"}],
        }))
    });
    refused(
        call(&mut client, 2, close("a", offer)),
        Code::UnverifiedDependencies,
    );
    assert!(rig.effect_methods().is_empty());
}

#[test]
fn close_rechecks_transitive_dependents_after_commit() {
    let rig = Rig::new();
    let mut child = record("t2", Some("b"), 2, rig.folder());
    child["parent"] = json!("t1");
    child["die_with_parent"] = json!(true);
    let mut grandchild = record("t3", Some("b"), 3, rig.folder());
    grandchild["parent"] = json!("t2");
    grandchild["die_with_parent"] = json!(true);
    rig.layout(
        vec![
            space("a", rig.folder(), vec![]),
            space("b", rig.folder(), vec![]),
        ],
        vec![record("t1", Some("a"), 1, rig.folder()), child, grandchild],
    );
    let mut client = rig.client();
    let Reply::ClosePreview {
        offer, dependents, ..
    } = call(&mut client, 1, preview("a"))
    else {
        panic!("expected confirmed dependencies");
    };
    assert_eq!(
        dependents
            .iter()
            .map(|row| row.terminal.id.0.as_str())
            .collect::<Vec<_>>(),
        ["hc:t2", "hc:t3"]
    );
    assert!(dependents.iter().all(|row| row.space_name == "b"));
    let mut late = record("t4", Some("b"), 4, rig.folder());
    late["parent"] = json!("t3");
    late["die_with_parent"] = json!(true);
    rig.next("doc.set", move |core, request| {
        let reply = core.respond(request);
        core.terminals.push(late);
        reply
    });
    let Reply::CloseIncomplete {
        ended_count,
        remaining,
        message,
        ..
    } = call(&mut client, 2, close("a", offer))
    else {
        panic!("a larger cascade must stop the post-commit kill batch");
    };
    assert_eq!(ended_count, 0);
    assert_eq!(
        remaining
            .iter()
            .map(|row| row.id.0.as_str())
            .collect::<Vec<_>>(),
        ["hc:t1", "hc:t2", "hc:t3"]
    );
    assert!(remaining
        .iter()
        .all(|row| row.outcome == CloseTerminalOutcome::NotAttempted));
    assert!(message.contains("dependencies changed"));
    assert_eq!(rig.effect_methods(), ["doc.set"]);
}

#[test]
fn dependents_name_their_space_without_its_id() {
    let rig = Rig::new();
    let child = |id: &str, owner: &str, at: u64| {
        let mut row = record(id, Some(owner), at, rig.folder());
        row["parent"] = json!("t1");
        row["die_with_parent"] = json!(true);
        row
    };
    let mut unnamed = space("sp-unnamed", "/work/project", vec![]);
    unnamed["name"] = json!("");
    let mut bare = space("sp-bare", "", vec![]);
    bare["name"] = json!("");
    rig.layout(
        vec![space("a", rig.folder(), vec![]), unnamed, bare],
        vec![
            record("t1", Some("a"), 1, rig.folder()),
            child("t2", "sp-unnamed", 2),
            child("t3", "sp-bare", 3),
            child("t4", "sp-gone", 4),
        ],
    );
    let Reply::ClosePreview { dependents, .. } = call(&mut rig.client(), 1, preview("a")) else {
        panic!("expected a preview");
    };
    assert_eq!(
        dependents
            .iter()
            .map(|row| row.space_name.as_str())
            .collect::<Vec<_>>(),
        ["project", "Unnamed space", "Unlisted space"]
    );
}

#[test]
fn end_recovery_checks_incarnation() {
    let rig = Rig::new();
    rig.layout(
        vec![],
        vec![record("t7", Some("removed"), 17, rig.folder())],
    );
    let mut client = rig.client();
    for (id, time, current) in [
        ("hc:t7", 17, true),
        ("hc:t7", 16, false),
        ("hc:gone", 17, false),
    ] {
        assert_eq!(
            call(&mut client, 1, check(id, time)),
            Reply::EndRecovery {
                terminal: TermId(id.into()),
                created_ms: time,
                current,
            }
        );
    }
    for (id, time) in [("hc:remote/t7", 17), ("fake:t7", 17), ("hc:t7", 0)] {
        refused(
            call(&mut client, 2, check(id, time)),
            Code::AmbiguousOwnership,
        );
    }
    rig.next("terminal.get", |_, _| {
        FrameReply::from(record("t8", None, 17, "/"))
    });
    refused(
        call(&mut client, 3, check("hc:t7", 17)),
        Code::AmbiguousOwnership,
    );
    rig.next("terminal.get", |_, _| {
        FrameReply::from(without_incarnation(record("t7", None, 17, "/")))
    });
    refused(
        call(&mut client, 4, check("hc:t7", 17)),
        Code::AmbiguousOwnership,
    );
    rig.update(|core| core.terminals[0]["state"] = json!("finished"));
    assert!(matches!(
        call(&mut client, 5, check("hc:t7", 17)),
        Reply::EndRecovery { current: false, .. }
    ));
    assert!(rig.effect_methods().is_empty());
}

#[test]
fn preview_expiry_is_no_effect() {
    let rig = Rig::configured(
        ServeOptions {
            management_offer_ttl: Duration::ZERO,
            ..Default::default()
        },
        None,
        |_, _| {},
    );
    rig.layout(vec![space("a", rig.folder(), vec![])], vec![]);
    let mut client = rig.client();
    let (offer, _) = close_offer(&mut client, 1, "a");
    refused(call(&mut client, 2, close("a", offer)), Code::StalePreview);
    let offer = empty_offer(&mut client, 1, "a");
    refused(
        call(&mut client, 2, start("a", offer)),
        Code::StaleEmptyCheck,
    );
    assert!(rig.effect_methods().is_empty());
}

fn expect_fenced(client: &mut WireClient, folder: &str) {
    for op in [create(folder), preview("a"), inspect("a"), check("hc:t", 1)] {
        refused(call(client, 7, op), Code::Busy);
    }
    assert!(matches!(
        call(client, 7, Op::Inventory {}),
        Reply::Inventory { .. }
    ));
}

#[test]
fn normal_rpc_roundtrip_and_disconnect() {
    let rig = Rig::configured(ServeOptions::default(), None, |core, folder| {
        core.terminals.push(record("mcp-caller", None, 90, folder));
    });
    let mut first = rig.client();
    let mut other = rig.client();
    let witness = rig.update(|core| core.terminals.clone());
    rig.layout(vec![space("a", rig.folder(), vec![])], witness);

    // Reads don't cause any effect, and cancellation means never consuming the offer.
    assert!(
        matches!(call(&mut first, 1, Op::Inventory {}), Reply::Inventory { spaces } if spaces.len() == 1)
    );
    assert!(matches!(
        call(
            &mut first,
            1,
            Op::Browse {
                path: rig.folder().into()
            }
        ),
        Reply::Directory { .. }
    ));
    assert!(matches!(
        call(&mut first, 1, check("hc:mcp-caller", 90)),
        Reply::EndRecovery { current: true, .. }
    ));
    let (cancelled, _) = close_offer(&mut first, 1, "a");
    send_to(&mut first, 1, "wrong-host", PIN, preview("a"));
    refused(receive(&first, 1), Code::HostChanged);
    refused(
        call(&mut first, 1, close("a", cancelled)),
        Code::StalePreview,
    );
    assert!(rig.effect_methods().is_empty());

    // A replacement read refused while the old read runs cannot resurrect the old offer.
    let (seen, release) = rig.hold("terminal.list");
    send(&mut first, 3, preview("a"));
    seen.recv_timeout(ANSWER_WAIT).unwrap();
    refused(call(&mut other, 2, create(rig.folder())), Code::Busy);
    refused(call(&mut first, 4, inspect("a")), Code::Busy);
    release.send(()).unwrap();
    refused(receive(&first, 3), Code::StalePreview);

    let (seen, release) = rig.hold("doc.set");
    send(&mut first, 5, create(rig.folder()));
    seen.recv_timeout(ANSWER_WAIT).unwrap();
    expect_fenced(&mut other, rig.folder());
    assert_eq!(rig.effect_methods(), ["doc.set"]);
    release.send(()).unwrap();
    assert!(matches!(receive(&first, 5), Reply::Created { .. }));

    let ready = empty_offer(&mut first, 6, "a");
    let (seen, release) = rig.hold("terminal.list");
    send(&mut first, 6, start("a", ready));
    seen.recv_timeout(ANSWER_WAIT).unwrap();
    expect_fenced(&mut other, rig.folder());
    assert_eq!(rig.effect_methods(), ["doc.set", "terminal.run"]);
    release.send(()).unwrap();
    assert!(matches!(receive(&first, 6), Reply::ShellStarted { .. }));
    refused(
        call(&mut first, 6, start("a", ready)),
        Code::StaleEmptyCheck,
    );

    let (offer, terminals) = close_offer(&mut first, 8, "a");
    assert_eq!(terminals[0].id, TermId("hc:shell2".into()));
    let (seen, release_get) = rig.hold("terminal.get");
    let (seen_kill, release_kill) = rig.hold("terminal.kill");
    send(&mut first, 8, close("a", offer));
    seen.recv_timeout(ANSWER_WAIT).unwrap();
    drop(first);
    assert!(wait_until(ANSWER_WAIT, || rig.daemon.stats().connections() == 1));
    assert_eq!(
        rig.effect_methods(),
        ["doc.set", "terminal.run", "terminal.run", "doc.set"]
    );
    release_get.send(()).unwrap();
    seen_kill.recv_timeout(ANSWER_WAIT).unwrap();
    expect_fenced(&mut other, rig.folder());
    release_kill.send(()).unwrap();
    assert!(wait_until(ANSWER_WAIT, || {
        let reply = call(&mut other, 9, preview("a"));
        matches!(
            reply,
            Reply::Refused {
                code: Code::UnknownSpace,
                ..
            }
        )
    }));
    refused(call(&mut other, 8, close("a", offer)), Code::StalePreview);
    assert_eq!(
        rig.effect_methods(),
        [
            "doc.set",
            "terminal.run",
            "terminal.run",
            "doc.set",
            "terminal.kill"
        ]
    );

    // A connection can start normally, hold an offer, then become MCP. No subsequent
    // management frame on that channel can consume that offer or dispatch to the backend.
    let mut mcp = rig.client();
    let Reply::Inventory { spaces } = call(&mut mcp, 1, Op::Inventory {}) else {
        panic!("expected inventory")
    };
    let (offer, _) = close_offer(&mut mcp, 1, &spaces[0].id);
    let (seen, release) = rig.hold("terminal.list");
    send(&mut mcp, 2, preview(&spaces[0].id));
    seen.recv_timeout(ANSWER_WAIT).unwrap();
    mcp.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(3),
        caller: McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(rig.folder().into()),
            agent_socket: None,
            agent_program: None,
        },
    }));
    assert!(
        matches!(mcp.recv(), DaemonMessage::McpOpened(opened) if opened.request == RequestId(3))
    );
    release.send(()).unwrap();
    refused(receive(&mcp, 2), Code::StalePreview);
    refused(
        call(&mut mcp, 3, close(&spaces[0].id, offer)),
        Code::Unavailable,
    );
    refused(call(&mut mcp, 3, create(rig.folder())), Code::Unavailable);
    drop(mcp);
    assert!(wait_until(ANSWER_WAIT, || rig.daemon.stats().connections() == 1));
    check_worker_limit(&rig, &mut other);
    check_reply_overflow(&rig);
}

fn check_worker_limit(rig: &Rig, fifth: &mut WireClient) {
    let mut clients = (0..4).map(|_| rig.client()).collect::<Vec<_>>();
    let mut releases = Vec::new();
    for client in &mut clients {
        let (seen, release) = rig.hold("doc.get");
        send(client, 1, Op::Inventory {});
        seen.recv_timeout(ANSWER_WAIT).unwrap();
        releases.push(release);
    }
    refused(call(fifth, 1, Op::Inventory {}), Code::Busy);
    for (release, client) in releases.into_iter().zip(clients) {
        release.send(()).unwrap();
        assert!(matches!(receive(&client, 1), Reply::Inventory { .. }));
    }
    assert!(wait_until(ANSWER_WAIT, || rig.daemon.stats().connections() == 1));
}

fn check_reply_overflow(rig: &Rig) {
    let before = rig.effect_methods();
    // Pack the frame with exact paths, not display names that the adapter will shorten.
    let folder = "/long-directory".repeat(270);
    let spaces = (0..210)
        .map(|i| space(&format!("space-{i}"), &folder, vec![]))
        .collect();
    rig.layout(spaces, vec![]);
    let conns = rig.daemon.stats().connections();
    let mut reader = connect_and_never_read(&rig.socket);
    reader.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    reader.set_write_timeout(Some(ANSWER_WAIT)).unwrap();
    let send = |stream: &mut std::os::unix::net::UnixStream, request, host: &str, op| {
        write_message(
            stream,
            &ClientMessage::SpaceManagement(SpaceManagement {
                request: RequestId(request),
                host_id: HostId(host.into()),
                instance: PIN.into(),
                op,
            }),
        )
        .unwrap();
    };
    send(&mut reader, 1, HOST, Op::Inventory {});
    let mut header = [0; 4];
    reader.read_exact(&mut header).unwrap();
    assert!(u32::from_be_bytes(header) > 800_000);
    for request in 2..=16 {
        send(&mut reader, request, "wrong-host", create(rig.folder()));
    }
    send(&mut reader, 17, HOST, create(rig.folder()));
    assert!(
        wait_until(daemon_support::BEFORE_WRITE_TIMEOUT, || rig
            .daemon
            .stats()
            .connections()
            == conns),
        "overflow must disconnect before the socket's write timeout"
    );
    assert_eq!(rig.effect_methods(), before);
}

struct OversizedDirectory;

impl HostDirectories for OversizedDirectory {
    fn read(&self, path: String, _: DirectoryRead) -> Result<HostDirectory, Code> {
        Ok(HostDirectory {
            path,
            parent: Some("/".into()),
            truncated: false,
            entries: (0..200)
                .map(|i| SpaceDirectoryEntry {
                    name: format!("child-{i:03}"),
                    path: format!("/{}/child-{i:03}", "\"".repeat(4000)),
                })
                .collect(),
        })
    }
}

#[test]
fn strict_facts_and_encoded_reply_limits() {
    let rig = Rig::configured(
        ServeOptions::default(),
        Some(Arc::new(OversizedDirectory)),
        |_, _| {},
    );
    let mut client = rig.client();
    let mut malformed = record("t", Some("a"), 1, rig.folder());
    for field in ["state", "created_ms", "labels"] {
        let previous = malformed.as_object_mut().unwrap().remove(field).unwrap();
        rig.layout(
            vec![space("a", rig.folder(), vec![])],
            vec![malformed.clone()],
        );
        refused(call(&mut client, 1, preview("a")), Code::AmbiguousOwnership);
        refused(call(&mut client, 1, inspect("a")), Code::AmbiguousOwnership);
        malformed[field] = previous;
    }
    for by_reference in [false, true] {
        let (tabs, label) = if by_reference {
            (vec![tab("first", "t")], None)
        } else {
            (vec![], Some("a"))
        };
        let term = record("t", label, 1, rig.folder());
        rig.layout(vec![space("a", rig.folder(), tabs)], vec![term.clone()]);
        let (offer, _) = close_offer(&mut client, 1, "a");
        rig.update(|core| core.terminals[0] = without_incarnation(term));
        refused(
            call(&mut client, 2, close("a", offer)),
            Code::AmbiguousOwnership,
        );
        refused(call(&mut client, 3, preview("a")), Code::AmbiguousOwnership);
        refused(call(&mut client, 4, inspect("a")), Code::AmbiguousOwnership);
    }
    rig.layout(vec![space("a", rig.folder(), vec![])], vec![]);
    let (retired, _) = close_offer(&mut client, 1, "a");
    let records: Vec<_> = (0..515)
        .map(|i| {
            let address = format!("t{i:04}{}", "\"".repeat(978));
            record(&address, Some("a"), u64::MAX - i, rig.folder())
        })
        .collect();
    let managed = ManagedSpace {
        id: "a".into(),
        name: "a".into(),
        folder: rig.folder().into(),
    };
    let terminals: Vec<_> = records
        .iter()
        .map(|record| ClosePreviewTerminal {
            id: TermId(format!("hc:{}", record["address"].as_str().unwrap())),
            name: "sh".into(),
            attention: None,
        })
        .collect();
    let frame = |result| {
        DaemonMessage::SpaceManagementResult(SpaceManagementResult {
            request: RequestId(u64::MAX),
            result,
        })
        .encode()
    };
    assert!(
        frame(Reply::ClosePreview {
            offer: u64::MAX,
            space: managed.clone(),
            terminals: terminals.clone(),
            dependents: vec![],
        })
        .is_ok(),
        "the preview fits before accounting for a close receipt"
    );
    assert!(
        frame(Reply::CloseIncomplete {
            space: managed,
            ended_count: u32::MAX,
            remaining: terminals
                .iter()
                .zip(&records)
                .map(|(row, term)| CloseRemainingTerminal {
                    id: row.id.clone(),
                    name: row.name.clone(),
                    created_ms: term["created_ms"].as_u64().unwrap(),
                    outcome: CloseTerminalOutcome::NotAttempted,
                })
                .collect(),
            message: "The space was removed. Some confirmed sessions could not be resolved.".into(),
        })
        .is_err(),
        "the escaped and exact remaining IDs cannot be sent with their incarnations"
    );
    rig.layout(
        vec![space("a", rig.folder(), vec![])],
        records[..490].to_vec(),
    );
    let (new_offer, observed) = close_offer(&mut client, 1, "a");
    assert_ne!(
        new_offer, retired,
        "request correlation is not an offer identity"
    );
    assert_eq!(observed, terminals[..490]);
    rig.layout(vec![space("a", rig.folder(), vec![])], records);
    refused(call(&mut client, 1, preview("a")), Code::Limit);
    refused(
        call(&mut client, 2, close("a", new_offer)),
        Code::StalePreview,
    );
    assert!(rig.effect_methods().is_empty());

    let directory = call(
        &mut client,
        u64::MAX,
        Op::Browse {
            path: "/wide".into(),
        },
    );
    let Reply::Directory {
        path,
        parent,
        entries,
        truncated,
    } = &directory
    else {
        panic!("directory should trim whole entries")
    };
    assert_eq!(
        (path.as_str(), parent.as_deref(), *truncated),
        ("/wide", Some("/"), true)
    );
    assert!((1..200).contains(&entries.len()));
    assert!(entries.iter().enumerate().all(
        |(i, entry)| entry.name == format!("child-{i:03}") && entry.path.ends_with(&entry.name)
    ));
    assert!(frame(directory).is_ok());
}

fn rename(id: &str, name: &str) -> Op {
    Op::Rename {
        space: id.into(),
        name: name.into(),
    }
}

/// A terminal of the space that says it is in `place`.
fn placed(id: &str, space: &str, place: Option<&str>) -> Value {
    let mut record = record(id, Some(space), 1, "/work");
    if let Some(place) = place {
        record["labels"]["where"] = json!(place);
    }
    record
}

fn places(rig: &Rig) -> Vec<Value> {
    rig.update(|core| {
        let place = |term: &Value| term["labels"]["where"].clone();
        core.terminals.iter().map(place).collect()
    })
}

#[test]
fn a_rename_changes_the_name_alone_and_then_where_its_terminals_say_they_are() {
    let rig = Rig::new();
    let mut client = rig.client();
    let before = r#"{"opaque":1e0,"spaces":[ {"x":[1e2],"id":"sp1","name" : "a / b","folder":"/work","tabs":[{"id":"tb1","name":"Shell / 3","root":{"id":"p","type":"block","content":{"terminal":"t1"}}}]},{"id":"sp2","name":"a / b","folder":"/work","tabs":[]}],"after":18446744073709551617}"#;
    rig.update(|core| {
        core.document = before.into();
        core.terminals = vec![
            placed("t1", "sp1", Some("a / b / Shell / 2")),
            placed("t2", "sp1", Some("older / Tests")),
            placed("t3", "sp1", None),
            placed("t4", "sp2", Some("a / b / Shell")),
        ];
    });
    let Reply::Renamed { space } = call(&mut client, 3, rename("sp1", "  Neu \"1\" ")) else {
        panic!("expected renamed");
    };
    assert_eq!(
        (space.id.as_str(), space.name.as_str()),
        ("sp1", "Neu \"1\"")
    );
    let after = before.replacen(r#""a / b""#, r#""Neu \"1\"""#, 1);
    assert_eq!(rig.update(|core| core.document.clone()), after);
    assert_eq!(
        places(&rig),
        [
            json!("Neu \"1\" / Shell / 3"),
            json!("Neu \"1\" / Tests"),
            json!("Neu \"1\" / "),
            json!("a / b / Shell")
        ]
    );
    assert_eq!(
        rig.effect_methods(),
        [
            "doc.set",
            "terminal.label",
            "terminal.label",
            "terminal.label"
        ]
    );
    // The same name again writes nothing.
    assert!(matches!(
        call(&mut client, 4, rename("sp1", "Neu \"1\"")),
        Reply::Renamed { .. }
    ));
    assert_eq!(rig.effect_methods().len(), 4);
}

#[test]
fn a_terminal_that_went_to_another_space_meanwhile_keeps_its_place() {
    let rig = Rig::new();
    let mut client = rig.client();
    rig.layout(
        vec![
            space("sp1", "/work", vec![tab("tb1", "t1"), tab("tb2", "t2")]),
            space("sp2", "/other", vec![tab("tb3", "t3")]),
        ],
        vec![
            placed("t1", "sp1", Some("sp1 / Shell")),
            placed("t2", "sp1", Some("sp1 / Tests")),
            // Its label still names the old space; the document says where it is.
            placed("t3", "sp1", Some("sp1 / Moved")),
        ],
    );
    // Moved after the name was written, before its terminals are listed.
    rig.next("terminal.list", |core, request| {
        core.terminals[1] = placed("t2", "sp2", Some("sp2 / Tests"));
        core.respond(request)
    });
    assert!(matches!(
        call(&mut client, 3, rename("sp1", "New")),
        Reply::Renamed { .. }
    ));
    assert_eq!(places(&rig), ["New / 1", "sp2 / Tests", "sp1 / Moved"]);
}

#[test]
fn a_terminal_that_moves_while_the_others_are_told_keeps_its_place() {
    let rig = Rig::new();
    let mut client = rig.client();
    let spaces = |moved: bool| {
        let mut one = vec![tab("tb1", "t1"), tab("tb2", "t2"), tab("tb3", "t3")];
        let two = if moved { vec![one.remove(1)] } else { vec![] };
        vec![space("sp1", "/work", one), space("sp2", "/other", two)]
    };
    let set = |rig: &Rig| {
        rig.layout(
            spaces(false),
            vec![
                placed("t1", "sp1", Some("sp1 / 1")),
                placed("t2", "sp1", Some("sp1 / 2")),
                placed("t3", "sp1", Some("sp1 / 3")),
            ],
        );
    };
    // Its labels change while the first one is told.
    set(&rig);
    rig.next("terminal.label", |core, request| {
        core.terminals[1] = placed("t2", "sp2", Some("sp2 / 1"));
        core.respond(request)
    });
    assert!(matches!(
        call(&mut client, 3, rename("sp1", "New")),
        Reply::Renamed { .. }
    ));
    assert_eq!(places(&rig), ["New / 1", "sp2 / 1", "New / 3"]);

    // Only the document has moved it: right after the name was written, or while the first is told.
    for (n, at) in ["terminal.list", "terminal.label"].into_iter().enumerate() {
        set(&rig);
        rig.next(at, move |core, request| {
            let mut document: Value = serde_json::from_str(&core.document).unwrap();
            let name = document["spaces"][0]["name"].clone();
            document["spaces"] = json!(spaces(true));
            document["spaces"][0]["name"] = name;
            core.document = document.to_string();
            core.respond(request)
        });
        assert!(matches!(
            call(&mut client, 4 + n as u64, rename("sp1", "New")),
            Reply::Renamed { .. }
        ));
        assert_eq!(places(&rig), ["New / 1", "sp1 / 2", "New / 2"], "{at}");
    }
}

#[test]
fn a_space_named_again_meanwhile_is_left_to_that_name() {
    let rig = Rig::new();
    let mut client = rig.client();
    rig.layout(
        vec![space("sp1", "/work", vec![tab("tb1", "t1")])],
        vec![placed("t1", "sp1", Some("sp1 / 1"))],
    );
    rig.next("terminal.list", |core, request| {
        core.document = core.document.replace(r#""New""#, r#""Newer""#);
        core.respond(request)
    });
    assert!(matches!(
        call(&mut client, 3, rename("sp1", "New")),
        Reply::Renamed { .. }
    ));
    assert_eq!(rig.effect_methods(), ["doc.set"]);
}

#[test]
fn start_shell_says_no_place_for_a_name_that_would_be_read_as_another() {
    for (name, place) in [("a / b", None), ("a /", None), ("a/b", Some("a/b / "))] {
        let rig = Rig::new();
        let mut entry = space("sp1", rig.folder(), vec![]);
        entry["name"] = json!(name);
        rig.layout(vec![entry], vec![]);
        let mut client = rig.client();
        let offer = empty_offer(&mut client, 1, "sp1");
        assert!(matches!(
            call(&mut client, 2, start("sp1", offer)),
            Reply::ShellStarted { .. }
        ));
        assert_eq!(places(&rig), [json!(place)], "{name}");
    }
}

#[test]
fn a_rename_counts_when_the_places_cannot_be_written() {
    let rig = Rig::new();
    let mut client = rig.client();
    let set = |rig: &Rig| {
        rig.layout(
            vec![space("sp1", "/work", vec![tab("tb1", "t1")])],
            vec![
                placed("t1", "sp1", Some("sp1 / Shell")),
                placed("t2", "sp1", Some("sp1 / Tests")),
            ],
        );
    };
    set(&rig);
    rig.next("terminal.label", |_, _| {
        FrameReply::Error(-32000, "unavailable")
    });
    let Reply::RenameIncomplete { space, message } = call(&mut client, 3, rename("sp1", "New"))
    else {
        panic!("expected rename_incomplete");
    };
    assert_eq!(space.name, "New");
    assert!(message.contains("may show the old name"), "{message}");
    // The others are still told, and nothing is taken back.
    assert_eq!(places(&rig), ["sp1 / Shell", "New / Tests"]);
    assert!(rig.update(|core| core.document.contains(r#""name":"New""#)));

    // One that is gone needs no place.
    set(&rig);
    rig.next("terminal.label", |_, _| {
        FrameReply::Error(-32000, "not_found")
    });
    assert!(matches!(
        call(&mut client, 4, rename("sp1", "Newer")),
        Reply::Renamed { .. }
    ));
}

#[test]
fn a_rename_names_terminals_that_say_nothing_of_where_they_are() {
    let rig = Rig::new();
    let mut client = rig.client();
    let mut named = tab("tb2", "t2");
    named["name"] = json!("Tests");
    let mut unnamed = tab("tb1", "t1");
    unnamed.as_object_mut().unwrap().remove("name");
    rig.layout(
        vec![space("sp1", "/work", vec![unnamed, named])],
        vec![
            placed("t1", "sp1", None),
            placed("t2", "sp1", None),
            placed("t3", "sp1", None),
        ],
    );
    assert!(matches!(
        call(&mut client, 3, rename("sp1", "New")),
        Reply::Renamed { .. }
    ));
    // The first tab has no name, so it goes by its number; the last has no tab.
    assert_eq!(places(&rig), ["New / 1", "New / Tests", "New / "]);
}

#[test]
fn a_rename_leaves_a_terminal_without_a_place_that_can_not_be_written() {
    let rig = Rig::new();
    let mut client = rig.client();
    let named = |id: &str, terminal: &str, name: &str| {
        let mut tab = tab(id, terminal);
        tab["name"] = json!(name);
        tab
    };
    rig.layout(
        vec![space(
            "sp1",
            "/work",
            vec![
                named("tb1", "t1", &"x".repeat(1024)),
                named("tb2", "t2", "a\nb"),
                named("tb3", "t3", "Tests"),
            ],
        )],
        vec![
            placed("t1", "sp1", None),
            placed("t2", "sp1", Some("sp1 / old")),
            placed("t3", "sp1", None),
        ],
    );
    // It is no failure: another try would find the same.
    assert!(matches!(
        call(&mut client, 3, rename("sp1", "New")),
        Reply::Renamed { .. }
    ));
    assert_eq!(
        places(&rig),
        [Value::Null, Value::Null, json!("New / Tests")]
    );
    assert_eq!(
        rig.effect_methods(),
        ["doc.set", "terminal.label", "terminal.label"]
    );
}

#[test]
fn a_new_space_refuses_a_name_its_terminals_could_not_say() {
    let rig = Rig::new();
    let mut client = rig.client();
    for name in ["a / b", "a /"] {
        let create = Op::Create {
            folder: rig.folder().into(),
            name: name.into(),
        };
        refused(call(&mut client, 3, create), Code::InvalidName);
    }
    assert!(rig.effect_methods().is_empty());
}

#[test]
fn a_rename_is_tried_again_after_a_conflict_and_refused_without_effect() {
    let rig = Rig::new();
    let mut client = rig.client();
    rig.layout(vec![space("sp1", "/work", vec![])], vec![]);
    for name in ["", " ", "a / b", "a /", "a\nb", &"x".repeat(257)] {
        refused(call(&mut client, 3, rename("sp1", name)), Code::InvalidName);
    }
    refused(
        call(&mut client, 4, rename("sp9", "New")),
        Code::UnknownSpace,
    );
    assert!(rig.effect_methods().is_empty());

    rig.next("doc.set", |core, _| {
        core.version += 1;
        core.document = core.document.replace("/work", "/moved");
        FrameReply::Error(-32000, "conflict")
    });
    let Reply::Renamed { space } = call(&mut client, 5, rename("sp1", "a/b")) else {
        panic!("expected renamed");
    };
    assert_eq!(
        (space.name.as_str(), space.folder.as_str()),
        ("a/b", "/moved")
    );
    rig.next("doc.set", |_, _| FrameReply::Disconnect);
    assert!(matches!(
        call(&mut client, 6, rename("sp1", "New")),
        Reply::CommitUnknown { .. }
    ));
}
