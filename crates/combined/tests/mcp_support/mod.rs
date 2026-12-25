#![cfg(feature = "test-support")]
#![allow(dead_code)]
//! Test support for the MCP channel: a wire client that opens the channel and speaks JSON-RPC
//! through `mcp` frames.

use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, ErrorMessage, GetPanel, JsonRpcMessage, Mcp,
    McpCaller, McpOpen, RequestId, TermId,
};
use combined::rpc::ServeOptions;
use serde_json::{json, Value};

use crate::daemon_support::{WireClient, ANSWER_WAIT};
use crate::mcp_era::{assert_era, modern_meta, Era};
use crate::panel_support::PanelServer;

/// The options the MCP wire tests serve with: a short wait, so every tool reply is well inside
/// the client's receive timeout.
pub fn wire_options() -> ServeOptions {
    ServeOptions {
        mcp_wait: Duration::from_millis(200),
        mcp_poll: Duration::from_millis(10),
        ..ServeOptions::default()
    }
}

/// A caller that names the server's project folder as its working directory.
pub fn cwd_caller(server: &PanelServer) -> McpCaller {
    McpCaller {
        terminal_id: None,
        terminal_socket: None,
        cwd: Some(server.space.0.clone()),
        agent_socket: None,
        agent_program: None,
    }
}

/// A caller that names `term` by its id on the server's own socket, as an agent running in the
/// terminal does. The server's caller identity accepts that socket from here on.
pub fn terminal_caller(server: &PanelServer, term: &TermId) -> McpCaller {
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));
    McpCaller {
        terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_string()),
        terminal_socket: Some(socket),
        cwd: Some(server.space.0.clone()),
        agent_socket: None,
        agent_program: None,
    }
}

/// `arguments` with the tile `main` as the placement an agent's create needs, unless the call
/// takes none or names its own.
fn with_placement(tool: &str, mut arguments: Value) -> Value {
    let takes_one = matches!(tool, "create_panel" | "show_diagram");
    if let Some(object) = arguments.as_object_mut() {
        let records = object
            .get("renderer")
            .is_some_and(|renderer| renderer == "records");
        if takes_one && !records && !object.contains_key("placement") {
            object.insert("placement".to_string(), json!("main"));
        }
    }
    arguments
}

/// What a tool call answered: whether it is an error, and the JSON the text carries.
#[derive(Debug)]
pub struct ToolResult {
    pub is_error: bool,
    pub body: Value,
}

impl ToolResult {
    /// The error's code, for an error result.
    pub fn code(&self) -> &str {
        assert!(self.is_error, "not an error: {}", self.body);
        self.body["error"]["code"].as_str().unwrap()
    }
}

/// A connection whose MCP channel is open.
pub struct McpWire {
    client: WireClient,
    next_request: u64,
    next_id: u64,
    era: Era,
    pub space: String,
}

impl McpWire {
    /// Handshakes and opens the channel, trying again while the server has not yet listed the
    /// caller's space: a terminal that just started is listed a moment later. The requests the
    /// wire builds speak `era`: a modern one carries the protocol `_meta` in its params.
    pub fn open(server: &PanelServer, caller: McpCaller, era: Era) -> McpWire {
        let deadline = Instant::now() + ANSWER_WAIT;
        let (client, _) = WireClient::open(&server.socket);
        let mut wire = McpWire {
            client,
            next_request: 0,
            next_id: 0,
            era,
            space: String::new(),
        };
        loop {
            match wire.try_open(caller.clone()) {
                Ok(space) => {
                    wire.space = space;
                    return wire;
                }
                Err(error) if Instant::now() < deadline => {
                    assert_eq!(error.message, "no terminal or space matches the caller");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("the channel never opened: {error:?}"),
            }
        }
    }

    /// Wraps a handshaken client without opening its channel. Its requests are legacy.
    pub fn unopened(client: WireClient) -> McpWire {
        McpWire {
            client,
            next_request: 0,
            next_id: 0,
            era: Era::Legacy,
            space: String::new(),
        }
    }

    /// `params` as this wire's era sends it: a modern request's gets the protocol `_meta`.
    fn params_for(&self, mut params: Value) -> Value {
        if self.era == Era::Modern {
            if let Some(object) = params.as_object_mut() {
                object.insert("_meta".to_string(), modern_meta());
            }
        }
        params
    }

    /// One `mcp_open`: the space it named, or the error that refused it.
    pub fn try_open(&mut self, caller: McpCaller) -> Result<String, ErrorMessage> {
        self.next_request += 1;
        let request = RequestId(self.next_request);
        self.client
            .send(&ClientMessage::McpOpen(McpOpen { request, caller }));
        match self.client.recv() {
            DaemonMessage::McpOpened(opened) => {
                assert_eq!(opened.request, request);
                Ok(opened.space)
            }
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(request));
                Err(error)
            }
            other => panic!("expected mcp_opened or an error, got {other:?}"),
        }
    }

    /// Sends one JSON-RPC message.
    pub fn send(&mut self, message: &Value) {
        let message = JsonRpcMessage::new(message.to_string()).unwrap();
        self.client.send(&ClientMessage::Mcp(Mcp { message }));
    }

    /// Sends one JSON-RPC message as exactly this text, for a test that controls its spelling.
    pub fn send_raw(&mut self, text: &str) {
        let message = JsonRpcMessage::new(text.to_owned()).unwrap();
        self.client.send(&ClientMessage::Mcp(Mcp { message }));
    }

    /// Sends a `tools/call` without waiting for its reply, and returns the request's id.
    /// Like every call by tool name here, a create with no placement gets the tile `main`.
    pub fn send_call(&mut self, tool: &str, arguments: Value) -> u64 {
        let arguments = with_placement(tool, arguments);
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": self.params_for(json!({"name": tool, "arguments": arguments})),
        }));
        id
    }

    /// Sends a request with an id the test wrote itself: a string starting `s-`, or the one
    /// number `1000001`. The helpers number their own requests from 1, so the two never meet.
    pub fn send_with_id(&mut self, id: Value, method: &str, params: Value) {
        let params = self.params_for(params);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    /// Sends a `tools/call` with an id the test wrote itself.
    pub fn send_call_with_id(&mut self, id: Value, tool: &str, arguments: Value) {
        let arguments = with_placement(tool, arguments);
        self.send_with_id(
            id,
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
        );
    }

    /// Sends a request with an id the test wrote, then reads until the frame with that id: its
    /// reply, and every other frame read on the way.
    pub fn call_with_id(&mut self, id: Value, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send_with_id(id.clone(), method, params);
        let mut frames = self.read_until(ANSWER_WAIT, |frame| frame["id"] == id);
        let reply = frames.pop().unwrap();
        (reply, frames)
    }

    /// Reads and keeps every MCP frame up to and including the first that satisfies `done`.
    /// Panics, with the frames read, when none does within `wait`.
    pub fn read_until(&mut self, wait: Duration, done: impl Fn(&Value) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + wait;
        let mut frames = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let frame = match self.client.recv_within(left) {
                Some(DaemonMessage::Mcp(mcp)) => {
                    serde_json::from_str(mcp.message.as_str()).unwrap()
                }
                Some(other) => panic!("expected an mcp frame, got {other:?}"),
                None => panic!("no frame satisfied the wait within {wait:?}; read {frames:#?}"),
            };
            let last = done(&frame);
            frames.push(frame);
            if last {
                return frames;
            }
        }
    }

    /// [`McpWire::call`] for a wire with an event stream open: reads until the reply to its own
    /// id and returns every other frame read on the way.
    pub fn call_streaming(&mut self, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.next_id += 1;
        let id = json!(self.next_id);
        self.call_with_id(id, method, params)
    }

    /// [`McpWire::tool`] for a wire with an event stream open.
    pub fn tool_streaming(&mut self, tool: &str, arguments: Value) -> (ToolResult, Vec<Value>) {
        let arguments = with_placement(tool, arguments);
        let (reply, others) =
            self.call_streaming("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_era(self.era, &reply);
        (tool_result(&reply), others)
    }

    /// [`McpWire::sync`] for a wire with an event stream open: the MCP frames read before the
    /// sync's error are kept.
    pub fn sync_streaming(&mut self) -> Vec<Value> {
        self.next_request += 1;
        let request = RequestId(self.next_request);
        self.client.send(&ClientMessage::GetPanel(GetPanel {
            request,
            space: self.space.clone(),
            panel: "sync-no-such-panel".to_string(),
            from: None,
        }));
        let mut frames = Vec::new();
        loop {
            match self.client.recv() {
                DaemonMessage::Mcp(mcp) => {
                    frames.push(serde_json::from_str(mcp.message.as_str()).unwrap());
                }
                DaemonMessage::Error(error) => {
                    assert_eq!(error.request, Some(request), "{error:?}");
                    assert_eq!(error.code, ErrorCode::UnknownPanel, "{error:?}");
                    return frames;
                }
                other => panic!("expected an mcp frame or the sync's error, got {other:?}"),
            }
        }
    }

    /// Two `tools/list` round trips, the second sent after the first reply is read. A
    /// notification owed when this is called is built in the pass of the first reply or an
    /// earlier one, and written before the second reply. Returns every frame that is no reply.
    pub fn barrier(&mut self) -> Vec<Value> {
        let (_, mut frames) = self.call_streaming("tools/list", json!({}));
        let (_, more) = self.call_streaming("tools/list", json!({}));
        frames.extend(more);
        frames
    }

    /// Sends a `notifications/cancelled` for the request `id`, a JSON value as the client wrote
    /// the request's id.
    pub fn cancel(&mut self, id: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "test"},
        }));
    }

    /// Returns once the server loop has read everything sent before it. The loop reads a
    /// connection's frames in order and answers a `get_panel` itself, so the answer, an
    /// `unknown_panel` error, proves the cancels sent ahead of it were acted on, even while the
    /// tool thread is busy. Call it with no MCP reply pending.
    pub fn sync(&mut self) {
        self.next_request += 1;
        let request = RequestId(self.next_request);
        self.client.send(&ClientMessage::GetPanel(GetPanel {
            request,
            space: self.space.clone(),
            panel: "sync-no-such-panel".to_string(),
            from: None,
        }));
        match self.client.recv() {
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(request), "{error:?}");
                assert_eq!(error.code, ErrorCode::UnknownPanel, "{error:?}");
            }
            other => panic!("expected the sync's error, got {other:?}"),
        }
    }

    /// The next JSON-RPC message the daemon sent.
    pub fn recv(&self) -> Value {
        match self.client.recv() {
            DaemonMessage::Mcp(mcp) => serde_json::from_str(mcp.message.as_str()).unwrap(),
            other => panic!("expected an mcp frame, got {other:?}"),
        }
    }

    /// The next JSON-RPC message the daemon sent, as the exact text it sent.
    pub fn recv_raw(&self) -> String {
        match self.client.recv() {
            DaemonMessage::Mcp(mcp) => mcp.message.as_str().to_owned(),
            other => panic!("expected an mcp frame, got {other:?}"),
        }
    }

    /// The next JSON-RPC message, or `None` when none comes within `wait`.
    pub fn recv_within(&self, wait: Duration) -> Option<Value> {
        match self.client.recv_within(wait)? {
            DaemonMessage::Mcp(mcp) => Some(serde_json::from_str(mcp.message.as_str()).unwrap()),
            other => panic!("expected an mcp frame, got {other:?}"),
        }
    }

    /// Sends a JSON-RPC request with a new id and returns its reply.
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let params = self.params_for(params);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let reply = self.recv();
        assert_eq!(reply["id"], id, "{reply}");
        reply
    }

    /// Calls a tool and returns its result, with the text parsed. The reply must be in the
    /// wire's era.
    pub fn tool(&mut self, tool: &str, arguments: Value) -> ToolResult {
        let id = self.send_call(tool, arguments);
        let reply = self.recv();
        assert_eq!(reply["id"], id, "{reply}");
        assert_era(self.era, &reply);
        tool_result(&reply)
    }

    /// [`McpWire::tool`] with `arguments` sent exactly as given, for a test of the placement.
    pub fn tool_exact(&mut self, tool: &str, arguments: Value) -> ToolResult {
        let reply = self.call("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_era(self.era, &reply);
        tool_result(&reply)
    }

    /// Waits until the caller's space has read its panels: before that, `list_panels` answers
    /// `space_loading`.
    pub fn wait_loaded(&mut self) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let listed = self.tool("list_panels", json!({}));
            if !listed.is_error {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the space never loaded: {listed:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until the caller's space has read its plugin lockfile: before that, `list_kinds`
    /// answers `space_loading`.
    pub fn wait_kinds_loaded(&mut self) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let listed = self.tool("list_kinds", json!({}));
            if !listed.is_error || listed.code() != "space_loading" {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the space never read its plugin lockfile: {listed:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The connection, for a test that closes it or reads other frames.
    pub fn into_client(self) -> WireClient {
        self.client
    }
}

/// The result of a `tools/call` reply.
pub fn tool_result(reply: &Value) -> ToolResult {
    let result = &reply["result"];
    assert!(result.is_object(), "not a tool result: {reply}");
    let text = result["content"][0]["text"].as_str().unwrap();
    ToolResult {
        is_error: result["isError"].as_bool().unwrap(),
        body: serde_json::from_str(text).unwrap(),
    }
}

/// A connection that opens the MCP channel and then reads only when the test says so: the
/// daemon's writes to it pile up in the socket's buffers.
pub struct RawMcp {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_request: u64,
}

impl RawMcp {
    /// Connects and handshakes, on a socket that has no reader thread.
    pub fn connect(socket: &Path) -> RawMcp {
        let stream = crate::daemon_support::connect_and_never_read(socket);
        stream.set_read_timeout(Some(ANSWER_WAIT * 2)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        RawMcp {
            stream,
            reader,
            next_request: 0,
        }
    }

    /// Opens the channel for `caller`, trying again while the server has not yet listed the
    /// caller's space, as [`McpWire::open`] does. Any other refusal panics.
    pub fn open(&mut self, caller: McpCaller) -> String {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            self.next_request += 1;
            let request = RequestId(self.next_request);
            combine_protocol::write_message(
                &mut self.stream,
                &ClientMessage::McpOpen(McpOpen {
                    request,
                    caller: caller.clone(),
                }),
            )
            .unwrap();
            match self.read_frame() {
                Some(DaemonMessage::McpOpened(opened)) => return opened.space,
                Some(DaemonMessage::Error(error))
                    if error.code == ErrorCode::UnknownCaller
                        && error.message == "no terminal or space matches the caller"
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => panic!("the channel never opened: {other:?}"),
            }
        }
    }

    /// Sends one JSON-RPC message as this text.
    pub fn send(&mut self, text: &str) {
        let message = JsonRpcMessage::new(text.to_owned()).unwrap();
        combine_protocol::write_message(&mut self.stream, &ClientMessage::Mcp(Mcp { message }))
            .unwrap();
    }

    /// The next frame, or `None` at the end of the stream.
    pub fn read_frame(&mut self) -> Option<DaemonMessage> {
        combine_protocol::read_message::<DaemonMessage, _>(&mut self.reader).unwrap()
    }

    /// The bytes the kernel holds for this socket's two directions: `SO_SNDBUF` plus `SO_RCVBUF`.
    /// The daemon's end of the pair has the same host defaults.
    pub fn buffer_bytes(&self) -> usize {
        socket_option(&self.stream, libc::SO_SNDBUF) + socket_option(&self.stream, libc::SO_RCVBUF)
    }
}

/// The receive buffer [`HeldBytes::cap`] asks for. Linux doubles it, to 64 KiB.
const CAPPED_RECEIVE_BUFFER: libc::c_int = 32 * 1024;

/// The most bytes of one daemon reply the kernel can hold for a client that has stopped
/// reading: the daemon end's `SO_SNDBUF` plus the client end's `SO_RCVBUF`, once capped. A
/// reply longer than [`HeldBytes::total`] keeps the daemon's writer blocked.
///
/// The sum bounds the bytes in flight on both kinds of host the tests run on. Linux charges
/// every byte queued on an `AF_UNIX` stream to the sender's `SO_SNDBUF` (each skb's truesize,
/// until the reader has consumed all of it) and never checks the receiver's `SO_RCVBUF`. The
/// sender may add one more skb while just under its limit, at most 32 KiB of pages plus one
/// head, and the capped 64 KiB receive buffer covers it. macOS also limits the sender by its
/// `SO_SNDBUF`. A host's default `SO_RCVBUF` can be far larger than its default `SO_SNDBUF`
/// and says nothing about what the daemon can write, so it is capped rather than counted at
/// its default (#402: the Linux CI runner's defaults summed to 1261568 bytes).
#[derive(Debug, Clone, Copy)]
pub struct HeldBytes {
    /// The daemon end's `SO_SNDBUF`.
    pub send: usize,
    /// The client end's `SO_RCVBUF`, after the cap.
    pub receive: usize,
}

impl HeldBytes {
    /// Caps `client`'s receive buffer and reads back what the kernel holds for its daemon.
    ///
    /// The test can't reach the daemon's accepted end, and the daemon sets no buffer sizes, so
    /// that end has the host's default send buffer. `client`'s own `SO_SNDBUF`, left unchanged,
    /// shows the default: Linux gives every new `AF_UNIX` socket `net.core.wmem_default`, and
    /// macOS gives both ends the `net.local.stream` defaults.
    pub fn cap(client: &UnixStream) -> HeldBytes {
        set_socket_option(client, libc::SO_RCVBUF, CAPPED_RECEIVE_BUFFER);
        let held = HeldBytes {
            send: socket_option(client, libc::SO_SNDBUF),
            receive: socket_option(client, libc::SO_RCVBUF),
        };
        assert!(
            held.receive <= 2 * CAPPED_RECEIVE_BUFFER as usize,
            "the receive buffer was not capped: {held}"
        );
        // Shown with the test's output when it fails, or with --nocapture.
        eprintln!("the kernel holds at most {held}");
        held
    }

    pub fn total(&self) -> usize {
        self.send + self.receive
    }
}

impl std::fmt::Display for HeldBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} socket buffer bytes: the daemon end's default SO_SNDBUF {} + the client end's capped SO_RCVBUF {}",
            self.total(),
            self.send,
            self.receive
        )
    }
}

/// One `SOL_SOCKET` option of `stream`, as the kernel reports it.
fn socket_option(stream: &UnixStream, name: libc::c_int) -> usize {
    use std::os::fd::AsRawFd;
    let mut value: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `value` and `length` are live locals of the sizes getsockopt is told.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            name,
            std::ptr::from_mut(&mut value).cast(),
            &mut length,
        )
    };
    assert_eq!(status, 0, "getsockopt failed");
    usize::try_from(value).unwrap()
}

/// Sets one `SOL_SOCKET` option of `stream`.
fn set_socket_option(stream: &UnixStream, name: libc::c_int, value: libc::c_int) {
    use std::os::fd::AsRawFd;
    // SAFETY: `value` is a live local of the size setsockopt is told.
    let status = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            name,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    assert_eq!(
        status,
        0,
        "setsockopt failed: {}",
        std::io::Error::last_os_error()
    );
}
