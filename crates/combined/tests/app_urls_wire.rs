#![cfg(feature = "test-support")]
//! App URLs over the daemon's socket (#520): the list, saving and approving it, and streams to
//! real programs that listen on this Mac's loopback addresses.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_support;
mod panel_support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    AppUrl, AppUrls, ApproveAppUrl, ClientMessage, DaemonMessage, ErrorCode, ForwardEndReason,
    OpenStream, RequestId, SaveAppUrls, StartForward, StopForward, StreamClosed, StreamData,
    StreamEnd, StreamRoom, StreamsArrived, UnwatchLayout, WatchLayout, WatchTerminals,
    STREAM_WINDOW,
};
use combined::model::{TrustFile, ValueApproval, VALUE_APPROVALS_MAX};
use combined::testing::{attach, free_port, WireClient, ANSWER_WAIT};
use page_support::{PageRig, Project};
use serde_json::json;

fn app_url(name: &str, port: u16) -> AppUrl {
    AppUrl::parse(name, &format!("http://localhost:{port}"), &[]).unwrap()
}

fn settings_path(project: &Project) -> std::path::PathBuf {
    std::path::Path::new(&project.space.0).join(".workspace/settings.json")
}

/// Puts the setting in the project, as a checkout does.
fn check_out(project: &Project, urls: &[AppUrl]) {
    let path = settings_path(project);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, json!({"version": 1, "app_urls": urls}).to_string()).unwrap();
}

/// What one stream brought.
#[derive(Debug, Default)]
struct Got {
    opened: bool,
    bytes: Vec<u8>,
    ended: bool,
    closed: Option<bool>,
}

struct App {
    client: WireClient,
    space: String,
    next: u64,
    list: Option<AppUrls>,
    streams: BTreeMap<u64, Got>,
    ended: Vec<(RequestId, ForwardEndReason)>,
    replies: Vec<DaemonMessage>,
    /// How many of the app's own bytes the daemon has, and how many the program took.
    arrived: u32,
    room: u32,
    /// Whether it says that bytes arrived, and makes room for more.
    takes: bool,
}

impl App {
    fn open(rig: &PageRig, project: &Project) -> App {
        let (client, _) = WireClient::open(&rig.server.socket);
        client.keep_empty_app_urls();
        let mut app = App {
            client,
            space: project.space.0.clone(),
            next: 100,
            list: None,
            streams: BTreeMap::new(),
            ended: Vec::new(),
            replies: Vec::new(),
            arrived: 0,
            room: 0,
            takes: true,
        };
        app.client
            .send(&ClientMessage::WatchTerminals(WatchTerminals {
                request: RequestId(1),
            }));
        app.watch();
        app
    }

    fn watch(&mut self) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let space = self.space.clone();
            let reply =
                self.ask(|request| ClientMessage::WatchLayout(WatchLayout { request, space }));
            match reply {
                DaemonMessage::Layout(_) => return,
                DaemonMessage::Error(error)
                    if error.code == ErrorCode::UnknownSpace && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                other => panic!("expected the layout, got {other:?}"),
            }
        }
    }

    /// Takes in the next message, unless none comes in time.
    fn take_within(&mut self, wait: Duration) -> bool {
        let Some(message) = self.client.recv_within(wait) else {
            return false;
        };
        match message {
            DaemonMessage::AppUrls(list) => {
                assert_eq!(list.space, self.space);
                self.list = Some(list);
            }
            DaemonMessage::StreamOpened(m) => self.got(m.stream).opened = true,
            DaemonMessage::StreamData(m) => {
                let bytes = u32::try_from(m.bytes.len()).unwrap();
                self.got(m.stream).bytes.extend(m.bytes);
                if self.takes {
                    self.took(m.stream, bytes);
                }
            }
            DaemonMessage::StreamRoom(m) => self.room += m.bytes,
            DaemonMessage::StreamsArrived(m) => self.arrived += m.bytes,
            DaemonMessage::StreamEnd(m) => self.got(m.stream).ended = true,
            DaemonMessage::StreamClosed(m) => self.got(m.stream).closed = Some(m.refused),
            DaemonMessage::ForwardEnded(m) => self.ended.push((m.forward, m.reason)),
            DaemonMessage::Data(data) => self.client.ack(data.cursor),
            reply @ (DaemonMessage::Layout(_)
            | DaemonMessage::Error(_)
            | DaemonMessage::AppUrlsSaved(_)
            | DaemonMessage::AppUrlApproved(_)
            | DaemonMessage::ForwardStarted(_)) => self.replies.push(reply),
            _ => {}
        }
        true
    }

    fn took(&mut self, stream: u64, bytes: u32) {
        self.client
            .send(&ClientMessage::StreamsArrived(StreamsArrived { bytes }));
        self.client
            .send(&ClientMessage::StreamRoom(StreamRoom { stream, bytes }));
    }

    fn got(&mut self, stream: u64) -> &mut Got {
        self.streams.entry(stream).or_default()
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        while !done(self) {
            assert!(self.take_within(ANSWER_WAIT), "never came: {what}");
        }
    }

    fn quiet(&mut self) {
        while self.take_within(Duration::from_millis(300)) {}
    }

    fn ask(&mut self, message: impl FnOnce(RequestId) -> ClientMessage) -> DaemonMessage {
        self.next += 1;
        let request = RequestId(self.next);
        self.client.send(&message(request));
        let of = |reply: &DaemonMessage| match reply {
            DaemonMessage::Layout(m) => m.request,
            DaemonMessage::Error(m) => m.request,
            DaemonMessage::AppUrlsSaved(m) => Some(m.request),
            DaemonMessage::AppUrlApproved(m) => Some(m.request),
            DaemonMessage::ForwardStarted(m) => Some(m.request),
            _ => None,
        };
        loop {
            if let Some(at) = self.replies.iter().position(|r| of(r) == Some(request)) {
                return self.replies.remove(at);
            }
            assert!(self.take_within(ANSWER_WAIT), "no reply");
        }
    }

    fn listed(&mut self, want: &[(&AppUrl, bool)]) {
        self.until("the list", |app| {
            app.list.as_ref().is_some_and(|list| {
                let got: Vec<_> = list.urls.iter().map(|e| (&e.app, e.allowed)).collect();
                got == want
            })
        });
    }

    fn save(&mut self, expected: &[AppUrl], urls: &[AppUrl]) -> DaemonMessage {
        let space = self.space.clone();
        let (expected, urls) = (expected.to_vec(), urls.to_vec());
        self.ask(|request| {
            ClientMessage::SaveAppUrls(SaveAppUrls {
                request,
                space,
                expected,
                urls,
            })
        })
    }

    fn approve(&mut self, app: &AppUrl) -> DaemonMessage {
        let (space, url, ports) = (self.space.clone(), app.url.clone(), app.ports.clone());
        self.ask(|request| {
            ClientMessage::ApproveAppUrl(ApproveAppUrl {
                request,
                space,
                url,
                ports,
            })
        })
    }

    fn start(&mut self, app: &AppUrl) -> Result<RequestId, ErrorCode> {
        let (space, url, ports) = (self.space.clone(), app.url.clone(), app.ports.clone());
        let reply = self.ask(|request| {
            ClientMessage::StartForward(StartForward {
                request,
                space,
                url,
                ports,
            })
        });
        match reply {
            DaemonMessage::ForwardStarted(started) => Ok(started.request),
            DaemonMessage::Error(error) => Err(error.code),
            other => panic!("expected the forward, got {other:?}"),
        }
    }

    fn stream(&mut self, forward: RequestId, stream: u64, port: u16) {
        self.client.send(&ClientMessage::OpenStream(OpenStream {
            forward,
            stream,
            port,
            v6: false,
        }));
    }

    fn say(&mut self, stream: u64, bytes: &[u8]) {
        let bytes = bytes.to_vec();
        self.client
            .send(&ClientMessage::StreamData(StreamData { stream, bytes }));
    }

    fn end(&mut self, stream: u64) {
        self.client
            .send(&ClientMessage::StreamEnd(StreamEnd { stream }));
    }

    fn closed(&mut self, stream: u64) -> bool {
        let done = |app: &App| {
            app.streams
                .get(&stream)
                .is_some_and(|got| got.closed.is_some())
        };
        self.until("the close", done);
        self.streams[&stream].closed.unwrap()
    }
}

/// A program on `127.0.0.1`: each connection is handed to `serve` on its own thread.
fn program(serve: impl Fn(TcpStream) + Send + Sync + Clone + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serve = serve.clone();
            thread::spawn(move || serve(stream));
        }
    });
    port
}

/// Makes the end of a connection a reset, as of a program that crashed.
fn reset_at_close(stream: &TcpStream) {
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    let size = libc::socklen_t::try_from(size_of::<libc::linger>()).unwrap();
    // SAFETY: a live socket, and an option of the size it takes.
    let set = unsafe {
        let linger = (&raw const linger).cast();
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            linger,
            size,
        )
    };
    assert_eq!(set, 0);
}

fn echo(mut stream: TcpStream) {
    let mut bytes = [0; 4096];
    while let Ok(read) = stream.read(&mut bytes) {
        if read == 0 || stream.write_all(&bytes[..read]).is_err() {
            return;
        }
    }
}

/// A rig whose project has `app` approved, an app, and its forward.
fn forwarded(app: &AppUrl) -> (PageRig, App, RequestId) {
    let rig = PageRig::new();
    let mut me = App::open(&rig, &rig.project());
    let saved = me.save(&[], std::slice::from_ref(app));
    assert!(matches!(saved, DaemonMessage::AppUrlsSaved(m) if m.approved));
    let forward = me.start(app).unwrap();
    (rig, me, forward)
}

#[test]
fn what_the_user_types_opens_and_what_the_repository_brings_waits_for_a_click() {
    let rig = PageRig::new();
    let project = rig.project();
    let theirs = app_url("Theirs", 5000);
    check_out(&project, std::slice::from_ref(&theirs));
    let mut app = App::open(&rig, &project);
    app.listed(&[(&theirs, false)]);
    assert_eq!(app.start(&theirs), Err(ErrorCode::NotApproved));

    let mine = app_url("Mine", 6000);
    let both = [mine.clone(), theirs.clone()];
    let saved = app.save(std::slice::from_ref(&theirs), &both);
    assert!(matches!(saved, DaemonMessage::AppUrlsSaved(m) if m.approved));
    app.listed(&[(&mine, true), (&theirs, false)]);
    assert!(app.start(&mine).is_ok());
    assert_eq!(app.start(&theirs), Err(ErrorCode::NotApproved));

    assert!(matches!(
        app.approve(&theirs),
        DaemonMessage::AppUrlApproved(_)
    ));
    app.listed(&[(&mine, true), (&theirs, true)]);
    assert!(app.start(&theirs).is_ok());

    // One that the settings don't have can't be approved, nor opened.
    let other = app_url("Other", 22);
    let refused = app.approve(&other);
    assert!(matches!(refused, DaemonMessage::Error(e) if e.code == ErrorCode::SettingConflict));
    assert_eq!(app.start(&other), Err(ErrorCode::InvalidRequest));
}

/// The file is full, and everything in it is newer by the clock.
#[test]
fn the_urls_of_one_save_are_approved_together() {
    let rig = PageRig::new();
    let project = rig.project();
    check_out(&project, &[]);
    let old = |i| ValueApproval {
        space: "/work/p".to_owned(),
        key: "a.b".to_owned(),
        value: json!(i),
        at_ms: u64::MAX >> 11,
    };
    let old: Vec<_> = (0..VALUE_APPROVALS_MAX).map(old).collect();
    let full = TrustFile::empty().with_values(&old).unwrap();
    fs::write(rig.cfg.join("trust.json"), full.encode()).unwrap();
    rig.trust.reread();

    let mut app = App::open(&rig, &project);
    let (one, two) = (app_url("One", 5000), app_url("Two", 6000));
    let saved = app.save(&[], &[one.clone(), two.clone()]);
    assert!(matches!(saved, DaemonMessage::AppUrlsSaved(m) if m.approved));
    app.listed(&[(&one, true), (&two, true)]);
}

#[test]
fn a_save_over_a_list_that_changed_writes_nothing() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut app = App::open(&rig, &project);
    // An app that comes back may have a list from before, so it hears of none too.
    app.listed(&[]);
    let (one, two) = (app_url("One", 3000), app_url("Two", 4000));
    app.save(&[], std::slice::from_ref(&one));
    let refused = app.save(&[], std::slice::from_ref(&two));
    assert!(matches!(refused, DaemonMessage::Error(e) if e.code == ErrorCode::SettingConflict));
    app.listed(&[(&one, true)]);
    assert!(!app.list.as_ref().unwrap().urls.iter().any(|e| e.app == two));
    // An unsound URL is refused by name.
    let bad = AppUrl {
        name: "Bad".to_owned(),
        url: "http://example.com".to_owned(),
        ports: Vec::new(),
    };
    let refused = app.save(std::slice::from_ref(&one), &[bad]);
    assert!(matches!(refused, DaemonMessage::Error(e) if e.code == ErrorCode::InvalidRequest));
}

#[test]
fn removing_the_url_ends_its_forward_and_its_streams() {
    let app = app_url("Shop", program(echo));
    let port = app.all_ports()[0];
    let (_rig, mut me, forward) = forwarded(&app);
    me.stream(forward, 1, port);
    me.say(1, b"hello");
    me.until("the echo", |me| {
        me.streams.get(&1).is_some_and(|got| got.bytes == b"hello")
    });

    // A new name changes nothing; another port does.
    let renamed = AppUrl {
        name: "Store".to_owned(),
        ..app.clone()
    };
    me.save(std::slice::from_ref(&app), std::slice::from_ref(&renamed));
    me.say(1, b"!");
    me.until("the echo", |me| me.streams[&1].bytes == b"hello!");
    assert_eq!(me.ended, []);
    me.save(std::slice::from_ref(&renamed), &[]);
    me.until("the end", |me| {
        me.ended.iter().any(|(id, _)| *id == forward)
    });
    assert!(!me.closed(1));
    me.stream(forward, 2, port);
    assert!(!me.closed(2));
    assert!(!me.streams[&2].opened);
}

#[test]
fn a_space_that_is_gone_takes_its_forwards_along() {
    let app = app_url("Shop", program(echo));
    let port = app.all_ports()[0];
    let rig = PageRig::new();
    let terminal = rig.terminal.clone();
    let _other = rig.second_project();
    let mut me = App::open(&rig, &rig.project());
    me.save(&[], std::slice::from_ref(&app));
    let forward = me.start(&app).unwrap();
    me.stream(forward, 1, port);
    me.until("the opening", |me| {
        me.streams.get(&1).is_some_and(|got| got.opened)
    });
    // The settings file was read again by now, so that nothing but the terminal tells.
    thread::sleep(Duration::from_secs(2));
    rig.server.control.lose(&terminal);
    me.until("the end", |me| {
        me.ended == [(forward, ForwardEndReason::Removed)]
    });
    assert!(!me.closed(1));
    me.stream(forward, 2, port);
    assert!(!me.closed(2));
    assert!(!me.streams[&2].opened);
    // The app watches the space all the while. With a terminal in it again the list comes, though it
    // is the same, and the app may open the URL.
    me.list = None;
    me.quiet();
    assert_eq!(me.list, None);
    rig.server.spawn_terminal();
    me.listed(&[(&app, true)]);
    me.start(&app).unwrap();
}

#[test]
fn a_connection_the_program_broke_off_has_no_end() {
    let port = program(|mut stream| {
        stream.write_all(b"HTTP/1.0 200 OK\r\n\r\nhalf").unwrap();
        thread::sleep(Duration::from_millis(300));
        reset_at_close(&stream);
    });
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    me.say(1, b"GET / HTTP/1.0\r\n\r\n");
    assert!(!me.closed(1));
    let got = &me.streams[&1];
    assert!(got.bytes.ends_with(b"half") && !got.ended, "{got:?}");
}

#[test]
fn an_address_the_user_took_out_waits_for_a_click_when_the_file_brings_it_back() {
    let rig = PageRig::new();
    let project = rig.project();
    let (shop, docs) = (app_url("Shop", 3000), app_url("Docs", 5000));
    let mut app = App::open(&rig, &project);
    let both = [shop.clone(), docs.clone()];
    app.save(&[], &both);
    app.listed(&[(&shop, true), (&docs, true)]);
    let saved = app.save(&both, std::slice::from_ref(&docs));
    assert!(matches!(saved, DaemonMessage::AppUrlsSaved(m) if m.approved));
    app.listed(&[(&docs, true)]);
    check_out(&project, &both);
    app.listed(&[(&shop, false), (&docs, true)]);
    assert_eq!(app.start(&shop), Err(ErrorCode::NotApproved));
    // The address before a change is taken out too. Another name or order takes nothing back.
    app.approve(&shop);
    let moved = app_url("Shop", 3001);
    let renamed = AppUrl {
        name: "Handbook".to_owned(),
        ..docs.clone()
    };
    app.save(&both, &[renamed.clone(), moved.clone()]);
    app.listed(&[(&renamed, true), (&moved, true)]);
    check_out(&project, &both);
    app.listed(&[(&shop, false), (&docs, true)]);
}

#[test]
fn a_connection_lives_while_another_url_of_its_port_does() {
    let shop = app_url("Shop", program(echo));
    let port = shop.all_ports()[0];
    let (_rig, mut me, first) = forwarded(&shop);
    let admin = AppUrl::parse("Admin", &format!("http://localhost:{port}/admin"), &[]).unwrap();
    let both = [shop.clone(), admin.clone()];
    me.save(std::slice::from_ref(&shop), &both);
    let second = me.start(&admin).unwrap();
    me.stream(first, 1, port);
    me.say(1, b"one");
    me.until("the echo", |me| {
        me.streams.get(&1).is_some_and(|got| got.bytes == b"one")
    });
    // Whose page made it isn't known, so the end of one URL leaves it to the other.
    me.save(&both, std::slice::from_ref(&admin));
    me.until("the end", |me| me.ended.iter().any(|(id, _)| *id == first));
    me.say(1, b"two");
    me.until("the echo", |me| me.streams[&1].bytes == b"onetwo");
    me.client
        .send(&ClientMessage::StopForward(StopForward { forward: second }));
    assert!(!me.closed(1));
}

#[test]
fn a_file_that_changes_under_an_unwatched_space_ends_its_forward_too() {
    let app = app_url("Shop", program(echo));
    let (rig, mut me, forward) = forwarded(&app);
    me.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    thread::sleep(Duration::from_millis(200));
    check_out(
        &rig.project(),
        &[AppUrl {
            ports: vec![4000],
            ..app
        }],
    );
    me.until("the end", |me| {
        me.ended == [(forward, ForwardEndReason::Removed)]
    });
}

#[test]
fn a_stream_leads_to_the_ports_of_its_url_and_nowhere_else() {
    let app = app_url("Shop", program(echo));
    let other = program(echo);
    let (_rig, mut me, forward) = forwarded(&app);
    me.stream(forward, 1, other);
    assert!(!me.closed(1));
    me.stream(RequestId(9999), 2, app.all_ports()[0]);
    assert!(!me.closed(2));
    assert!(!me.streams[&1].opened && !me.streams[&2].opened);
    // A stopped forward opens nothing either.
    me.client
        .send(&ClientMessage::StopForward(StopForward { forward }));
    me.stream(forward, 3, app.all_ports()[0]);
    assert!(!me.closed(3));
}

#[test]
fn a_port_nobody_answers_on_is_told_apart() {
    let port = free_port();
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    assert!(me.closed(1), "refused");
    // The program starts, and the next one is through.
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    thread::spawn(move || listener.incoming().flatten().for_each(echo));
    me.stream(forward, 2, port);
    me.say(2, b"now");
    me.until("the echo", |me| {
        me.streams.get(&2).is_some_and(|got| got.bytes == b"now")
    });
}

#[test]
fn a_program_on_the_other_address_family_is_found() {
    let listener = TcpListener::bind("[::1]:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || listener.incoming().flatten().for_each(echo));
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    me.say(1, b"six");
    me.until("the echo", |me| {
        me.streams.get(&1).is_some_and(|got| got.bytes == b"six")
    });
}

#[test]
fn a_large_file_arrives_whole_with_its_end() {
    let size = 24 * 1024 * 1024;
    let port = program(move |mut stream| {
        let block: Vec<u8> = (0..65536u32).map(|n| (n % 251) as u8).collect();
        let mut left = size;
        while left > 0 {
            let now = left.min(block.len());
            stream.write_all(&block[..now]).unwrap();
            left -= now;
        }
    });
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    me.until("the end", |me| {
        me.streams.get(&1).is_some_and(|got| got.ended)
    });
    let got = &me.streams[&1].bytes;
    assert_eq!(got.len(), size);
    assert!(got
        .iter()
        .enumerate()
        .all(|(n, b)| *b as usize == (n % 65536) % 251));
    me.end(1);
    assert!(!me.closed(1));
}

#[test]
fn a_large_upload_arrives_whole_and_waits_for_room() {
    let (heard, hears) = mpsc::channel();
    let port = program(move |mut stream| {
        let mut all = Vec::new();
        stream.read_to_end(&mut all).unwrap();
        heard.send(all.len()).unwrap();
        stream.write_all(b"thanks").unwrap();
    });
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    let block = vec![5; 16 * 1024];
    let window = STREAM_WINDOW as usize;
    let mut sent = 0;
    while sent < 4 * 1024 * 1024 {
        me.until("room", |me| sent + block.len() <= window + me.room as usize);
        me.say(1, &block);
        sent += block.len();
    }
    me.end(1);
    assert_eq!(hears.recv_timeout(ANSWER_WAIT).unwrap(), sent);
    me.until("the answer", |me| {
        me.streams.get(&1).is_some_and(|got| got.bytes == b"thanks")
    });
    assert!(!me.closed(1));
    assert_eq!(me.arrived as usize, sent);
}

#[test]
fn a_reader_that_takes_nothing_holds_back_only_its_own_stream() {
    let flood = program(|mut stream| {
        let block = [1; 65536];
        while stream.write_all(&block).is_ok() {}
    });
    let answers = program(echo);
    let app = AppUrl {
        ports: vec![answers],
        ..app_url("Shop", flood)
    };
    let (_rig, mut me, forward) = forwarded(&app);
    me.takes = false;
    me.stream(forward, 1, flood);
    me.quiet();
    let held = me.streams[&1].bytes.len();
    assert_eq!(held, STREAM_WINDOW as usize, "no more than its window came");
    // The bytes arrived but nobody takes them: another stream goes on.
    let bytes = u32::try_from(held).unwrap();
    me.client
        .send(&ClientMessage::StreamsArrived(StreamsArrived { bytes }));
    me.stream(forward, 2, answers);
    me.say(2, b"still here");
    me.until("the echo", |me| {
        me.streams
            .get(&2)
            .is_some_and(|got| got.bytes == b"still here")
    });
    assert_eq!(me.streams[&1].bytes.len(), held);
    me.client.send(&ClientMessage::StreamClosed(StreamClosed {
        stream: 1,
        refused: false,
    }));
    assert!(!me.closed(1));
}

#[test]
fn many_connections_at_once_are_served_and_the_rest_refused() {
    let port = program(echo);
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    for stream in 1..=70 {
        me.stream(forward, stream, port);
    }
    for stream in 1..=64 {
        me.say(stream, format!("from {stream}").as_bytes());
    }
    for stream in 1..=64u64 {
        let want = format!("from {stream}").into_bytes();
        me.until("the echo", |me| {
            me.streams.get(&stream).is_some_and(|got| got.bytes == want)
        });
    }
    for stream in 65..=70 {
        assert!(!me.closed(stream));
    }
    // One that ends makes room for the next.
    me.end(1);
    assert!(!me.closed(1));
    me.stream(forward, 71, port);
    me.until("the next", |me| {
        me.streams.get(&71).is_some_and(|got| got.opened)
    });
}

#[test]
fn a_connection_that_is_lost_takes_its_streams_along() {
    let (gone, goes) = mpsc::channel();
    let port = program(move |mut stream| {
        let mut bytes = [0; 16];
        while matches!(stream.read(&mut bytes), Ok(read) if read > 0) {}
        gone.send(()).unwrap();
    });
    let (_rig, mut me, forward) = forwarded(&app_url("Shop", port));
    me.stream(forward, 1, port);
    me.until("the opening", |me| {
        me.streams.get(&1).is_some_and(|got| got.opened)
    });
    drop(me);
    goes.recv_timeout(ANSWER_WAIT).unwrap();
}

/// The time a terminal's output needs beside a download that never ends. The app says that bytes
/// arrived only `delay` later, as over a slower link, so what is under way is what the terminal's
/// output waits behind.
#[test]
fn a_download_does_not_hold_back_a_terminal() {
    let port = program(|mut stream| {
        let block = [1; 65536];
        while stream.write_all(&block).is_ok() {}
    });
    let (rig, mut me, forward) = forwarded(&app_url("Shop", port));
    let terminal = rig.server.spawn_terminal();
    attach(&mut me.client, &terminal);
    me.takes = false;
    me.stream(forward, 1, port);
    let mut before_output = Vec::new();
    for round in 0..20u8 {
        let mark = format!("<{round}>");
        rig.server.control.emit(&terminal, mark.as_bytes());
        // Everything the download had put before the output, on a link that is as slow as it likes.
        let mut before = 0;
        loop {
            match me.client.recv_within(ANSWER_WAIT).expect("the output") {
                DaemonMessage::StreamData(data) => {
                    let bytes = u32::try_from(data.bytes.len()).unwrap();
                    before += bytes;
                    me.took(1, bytes);
                }
                DaemonMessage::Data(data) => {
                    me.client.ack(data.cursor);
                    if data.bytes.windows(mark.len()).any(|w| w == mark.as_bytes()) {
                        break;
                    }
                }
                _ => {}
            }
        }
        before_output.push(before);
    }
    // At most what may be under way at all before the first; the later ones find the tighter bound,
    // twice of it since the daemon may send another part while the first is taken.
    assert!(before_output[0] <= 512 * 1024, "{before_output:?}");
    assert!(
        before_output[1..].iter().all(|b| *b <= 192 * 1024),
        "{before_output:?}"
    );
    let mut after = 0;
    while after < 2 * 1024 * 1024 {
        if let DaemonMessage::StreamData(data) = me.client.recv() {
            let bytes = u32::try_from(data.bytes.len()).unwrap();
            after += bytes;
            me.took(1, bytes);
        }
    }
}
