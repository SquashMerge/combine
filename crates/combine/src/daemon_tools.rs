//! A client of the daemon's MCP channel for `combine trust`: it connects the way the shim does,
//! opens one channel for a space, sends `tools/call` frames and reads each reply by its `id`.
//! It also asks the daemon which spaces it lists. One [`Channel`] is used and closed before the
//! next opens.

use std::fmt;
use std::io::{self, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use combine_protocol::{
    read_message, ClientMessage, DaemonMessage, ErrorCode, JsonRpcMessage, Mcp, McpCaller,
    ReadError, RequestId, WatchTerminals, WireMessage,
};
use serde_json::{json, Value};

use crate::relay::{self, OpenFailure};

/// How long a tool call or the terminal list may take to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
const WATCH_REQUEST: RequestId = RequestId(1);

/// Why the daemon couldn't be used.
#[derive(Debug)]
pub enum ToolsError {
    /// The socket didn't connect, or the handshake failed.
    Unreachable(String),
    /// The daemon refused `mcp_open`.
    Refused { code: ErrorCode, message: String },
    /// The connection broke or the daemon answered something unusable.
    Failed(String),
    /// The daemon opened the channel on another space than the one asked for: it no longer
    /// lists that path, and matched the nearest listed space holding it instead.
    NotListed { asked: String, opened: String },
}

impl fmt::Display for ToolsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(detail) => write!(f, "can't reach the Combine daemon: {detail}"),
            Self::Refused { message, .. } => write!(
                f,
                "can't open a tools channel on the Combine daemon: {message}"
            ),
            Self::Failed(detail) => {
                write!(f, "the Combine daemon's answer couldn't be used: {detail}")
            }
            Self::NotListed { asked, opened } => write!(
                f,
                "the Combine daemon lists no space at {asked}; it would answer for {opened}"
            ),
        }
    }
}

impl std::error::Error for ToolsError {}

fn connect(socket: &Path) -> Result<(UnixStream, BufReader<UnixStream>), ToolsError> {
    let unreachable = |e: io::Error| ToolsError::Unreachable(format!("{}: {e}", socket.display()));
    let stream = relay::connect(socket).map_err(unreachable)?;
    let reader = stream.try_clone().map_err(unreachable)?;
    Ok((stream, BufReader::new(reader)))
}

fn read_failure(e: &ReadError) -> ToolsError {
    ToolsError::Failed(e.to_string())
}

/// The absolute ids of the spaces the daemon lists, in byte order.
pub fn listed_spaces(socket: &Path) -> Result<Vec<String>, ToolsError> {
    let (stream, mut reader) = connect(socket)?;
    relay::hello(&stream, &mut reader).map_err(|e| ToolsError::Unreachable(e.to_string()))?;
    let _ = stream.set_read_timeout(Some(ANSWER_TIMEOUT));
    let sent = ClientMessage::WatchTerminals(WatchTerminals {
        request: WATCH_REQUEST,
    })
    .encode()
    .map_err(|e| ToolsError::Failed(e.to_string()))
    .and_then(|frame| {
        let mut writer = &stream;
        writer
            .write_all(&frame)
            .and_then(|()| writer.flush())
            .map_err(|e| ToolsError::Failed(e.to_string()))
    });
    sent?;
    loop {
        match read_message::<DaemonMessage, _>(&mut reader) {
            Ok(Some(DaemonMessage::Terminals(terminals)))
                if terminals.request == Some(WATCH_REQUEST) =>
            {
                let mut spaces: Vec<String> = terminals
                    .spaces
                    .into_iter()
                    .map(|space| space.id)
                    .filter(|id| Path::new(id).is_absolute())
                    .collect();
                spaces.sort();
                spaces.dedup();
                return Ok(spaces);
            }
            Ok(Some(DaemonMessage::Error(e))) if e.request == Some(WATCH_REQUEST) => {
                return Err(ToolsError::Failed(e.trimmed_message().to_owned()));
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(ToolsError::Failed(
                    "the daemon closed the connection".into(),
                ))
            }
            Err(e) => return Err(read_failure(&e)),
        }
    }
}

/// What a `tools/call` answered: the result's text, parsed.
#[derive(Debug)]
pub struct ToolReply {
    pub is_error: bool,
    pub body: Value,
}

impl ToolReply {
    /// The error's code and message, for an error result.
    pub fn error(&self) -> Option<(&str, &str)> {
        if !self.is_error {
            return None;
        }
        let error = &self.body["error"];
        Some((
            error["code"].as_str().unwrap_or("unknown"),
            error["message"].as_str().unwrap_or(""),
        ))
    }
}

/// One open MCP channel on a space, without a terminal identity.
pub struct Channel {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl Channel {
    /// Connects and opens a channel whose caller's working directory is `space`. The daemon must
    /// open it on `space` itself: a channel it opens on an ancestor space (the nearest listed
    /// space holding a path it no longer lists) is refused as [`ToolsError::NotListed`].
    pub fn open(socket: &Path, space: &str) -> Result<Channel, ToolsError> {
        let (stream, mut reader) = connect(socket)?;
        let caller = McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(space.to_owned()),
            agent_socket: None,
            agent_program: None,
        };
        match relay::open_channel(&stream, &mut reader, caller) {
            Ok(opened) if opened == space => {}
            Ok(opened) => {
                return Err(ToolsError::NotListed {
                    asked: space.to_owned(),
                    opened,
                })
            }
            Err(OpenFailure::Refused { code, message }) => {
                return Err(ToolsError::Refused { code, message });
            }
            Err(failure @ OpenFailure::Handshake(_)) => {
                return Err(ToolsError::Unreachable(failure.to_string()));
            }
            Err(failure) => return Err(ToolsError::Failed(failure.to_string())),
        }
        let _ = stream.set_read_timeout(Some(ANSWER_TIMEOUT));
        let _ = stream.set_write_timeout(Some(ANSWER_TIMEOUT));
        Ok(Channel {
            stream,
            reader,
            next_id: 0,
        })
    }

    /// Calls a tool and waits for its reply.
    pub fn call(&mut self, tool: &str, arguments: Value) -> Result<ToolReply, ToolsError> {
        self.next_id += 1;
        let id = self.next_id;
        let text = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        })
        .to_string();
        let frame = JsonRpcMessage::new(text)
            .map_err(|e| ToolsError::Failed(e.to_string()))
            .and_then(|message| {
                ClientMessage::Mcp(Mcp { message })
                    .encode()
                    .map_err(|e| ToolsError::Failed(e.to_string()))
            })?;
        let mut writer = &self.stream;
        writer
            .write_all(&frame)
            .and_then(|()| writer.flush())
            .map_err(|e| ToolsError::Failed(e.to_string()))?;
        let started = Instant::now();
        loop {
            if started.elapsed() >= ANSWER_TIMEOUT {
                return Err(ToolsError::Failed(format!("{tool} didn't answer in time")));
            }
            match read_message::<DaemonMessage, _>(&mut self.reader) {
                Ok(Some(DaemonMessage::Mcp(Mcp { message }))) => {
                    if let Some(reply) = reply_to(message.as_str(), id) {
                        return reply;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(ToolsError::Failed(
                        "the daemon closed the connection".into(),
                    ))
                }
                Err(e) => return Err(read_failure(&e)),
            }
        }
    }
}

/// The tool reply in `text` when it answers request `id`; `None` for any other message.
fn reply_to(text: &str, id: u64) -> Option<Result<ToolReply, ToolsError>> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value["id"] != json!(id) {
        return None;
    }
    let result = &value["result"];
    let parsed = result["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .zip(result["isError"].as_bool());
    Some(match parsed {
        Some((body, is_error)) => Ok(ToolReply { is_error, body }),
        None => Err(ToolsError::Failed(
            "a tool reply wasn't a tool result".into(),
        )),
    })
}

#[cfg(test)]
mod tests {
    use combine_protocol::{write_message, EventCursor, EventEmitted};

    use super::*;

    #[test]
    fn e4_emit_wire_a_receipt_cannot_answer_a_tool_call() {
        let (stream, mut daemon) = UnixStream::pair().unwrap();
        let timeout = Duration::from_secs(5);
        for socket in [&stream, &daemon] {
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.set_write_timeout(Some(timeout)).unwrap();
        }
        let mut channel = Channel {
            reader: BufReader::new(stream.try_clone().unwrap()),
            stream,
            next_id: 0,
        };
        let receipt = DaemonMessage::EventEmitted(EventEmitted {
            request: RequestId(1),
            space: "/work".into(),
            cursor: EventCursor { epoch: 2, seq: 3 },
        });
        let answer = DaemonMessage::Mcp(Mcp {
            message: JsonRpcMessage::new(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {"isError": false, "content": [{"type": "text", "text": "[7]"}]}
                })
                .to_string(),
            )
            .unwrap(),
        });
        write_message(&mut daemon, &receipt).unwrap();
        write_message(&mut daemon, &answer).unwrap();

        let reply = channel.call("list_panels", json!({})).unwrap();
        assert!(!reply.is_error);
        assert_eq!(reply.body, json!([7]));
    }

    #[test]
    fn a_reply_is_matched_by_its_id() {
        let text = |id: u64| {
            json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,
                "content":[{"type":"text","text":"{\"error\":{\"code\":\"x\",\"message\":\"m\"}}"}]}})
            .to_string()
        };
        assert!(reply_to(&text(3), 4).is_none());
        let reply = reply_to(&text(4), 4).unwrap().unwrap();
        assert_eq!(reply.error(), Some(("x", "m")));
        assert!(reply_to("not json", 4).is_none());
        assert!(reply_to(r#"{"id":4,"result":{}}"#, 4).unwrap().is_err());
    }
}
