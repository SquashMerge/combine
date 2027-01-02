//! What the daemon and `combine-try`, its helper for test apps, say to each other over a pair of
//! connected sockets. No part of the wire protocol: both are of one release.
//!
//! The frames are those of the wire, `u32 length | u8 kind | payload`, with kinds of their own.

use std::io::{self, ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

use crate::object::{object_record, tagged_object};

/// The most bytes of one message, a picture's too.
pub const TRY_FRAME_MAX: usize = 1 << 20;
/// The most bytes of a picture.
pub const TRY_PICTURE_MAX: usize = 500_000;
/// The most bytes of one part of what the app printed.
pub const TRY_LOG_PART: usize = 65_536;

const MESSAGE: u8 = 1;
const PICTURE: u8 = 2;

/// One frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TryFrame {
    Message(Vec<u8>),
    /// A JPEG, after the answer that has its size, with the number of its request: `u64 number | bytes`.
    Picture {
        number: u64,
        jpeg: Vec<u8>,
    },
}

/// Writes one frame.
pub fn write_try_frame(to: &mut impl Write, frame: &TryFrame) -> io::Result<()> {
    let number;
    let (kind, head, bytes) = match frame {
        TryFrame::Message(bytes) => (MESSAGE, &[][..], bytes),
        TryFrame::Picture { number: of, jpeg } => {
            number = of.to_be_bytes();
            (PICTURE, &number[..], jpeg)
        }
    };
    let length = 1 + head.len() + bytes.len();
    if length > TRY_FRAME_MAX {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "the frame is too long",
        ));
    }
    let mut whole = Vec::with_capacity(length + 4);
    whole.extend_from_slice(
        &u32::try_from(length)
            .map_err(io::Error::other)?
            .to_be_bytes(),
    );
    whole.push(kind);
    whole.extend_from_slice(head);
    whole.extend_from_slice(bytes);
    to.write_all(&whole)?;
    to.flush()
}

/// Reads one frame. `None` when the other side has closed between two.
pub fn read_try_frame(from: &mut impl Read) -> io::Result<Option<TryFrame>> {
    let mut length = [0; 4];
    loop {
        match from.read(&mut length[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    from.read_exact(&mut length[1..])?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > TRY_FRAME_MAX {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "a frame of a wrong length",
        ));
    }
    let mut kind = [0];
    from.read_exact(&mut kind)?;
    let mut bytes = vec![0; length - 1];
    from.read_exact(&mut bytes)?;
    match kind[0] {
        MESSAGE => Ok(Some(TryFrame::Message(bytes))),
        PICTURE => match bytes.split_first_chunk() {
            Some((number, jpeg)) => Ok(Some(TryFrame::Picture {
                number: u64::from_be_bytes(*number),
                jpeg: jpeg.to_vec(),
            })),
            None => Err(io::Error::new(
                ErrorKind::InvalidData,
                "a picture without a number",
            )),
        },
        _ => Err(io::Error::new(
            ErrorKind::InvalidData,
            "a frame of an unknown kind",
        )),
    }
}

object_record! {
    /// What the daemon asks. Its answer has the same number.
    pub struct TryRequest {
        pub id: u64,
        pub ask: TryAsk,
    }
}

tagged_object! {
    pub enum TryAsk {
        "look" => Look {},
        "start" => Start {
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            scheme: Option<TryScheme>,
        },
        "open" => Open {
            app: String,
            #[serde(default)]
            args: Vec<String>,
        },
        "picture" => Picture {},
        "log" => Log { from: u64 },
        "stop" => Stop {},
    }
}

/// How the phone looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TryScheme {
    Light,
    Dark,
}

tagged_object! {
    /// What the helper says.
    pub enum TrySaid {
        "hello" => Hello { version: String },
        "answer" => Answer { id: u64, answer: TryAnswer },
        "step" => Step { id: u64, what: TryStep },
        "app_ended" => AppEnded {},
        "ending" => Ending { why: String },
    }
}

/// What takes a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TryStep {
    Making,
    Starting,
}

tagged_object! {
    pub enum TryAnswer {
        "looked" => Looked { xcode: TryXcode, systems: Vec<TrySystem>, free_bytes: u64 },
        "started" => Started { phone: String, model: String, system: String },
        "opened" => Opened { bundle: String, built_at: u64, sha256: String },
        "picture" => Picture { width: u32, height: u32, app_running: bool },
        "log" => Log { text: String, next: u64, more: bool },
        "ended" => Ended {},
        "missing" => Missing { what: TryMissing, say: String },
        "failed" => Failed {
            code: TryFailure,
            say: String,
            #[serde(default)]
            printed: Option<String>,
        },
    }
}

object_record! {
    pub struct TryXcode {
        pub path: String,
        pub version: String,
    }
}

object_record! {
    /// One iOS that is there, and the iPhones it can be.
    pub struct TrySystem {
        pub name: String,
        pub version: String,
        pub models: Vec<String>,
    }
}

/// What the host lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TryMissing {
    Mac,
    Xcode,
    XcodeFirstStart,
    System,
    Model,
    Space,
}

/// Why something wasn't done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TryFailure {
    NoApp,
    NotForSimulator,
    AppEnded,
    NoAnswer,
    NotNow,
    XcodeFailed,
    TooLarge,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_back_and_wrong_ones_are_refused() {
        let mut wire = Vec::new();
        let frames = [
            TryFrame::Message(b"{}".to_vec()),
            TryFrame::Picture {
                number: 7 << 40,
                jpeg: vec![7; 300],
            },
        ];
        for frame in &frames {
            write_try_frame(&mut wire, frame).unwrap();
        }
        let mut from = wire.as_slice();
        for frame in frames {
            assert_eq!(read_try_frame(&mut from).unwrap(), Some(frame));
        }
        assert_eq!(read_try_frame(&mut from).unwrap(), None);

        for wrong in [
            &b"\0\0\0\0"[..],
            b"\xff\0\0\0\x01",
            b"\0\0\0\x01\x09",
            b"\0\0\0\x05\x01{",
            b"\0\0\0\x03\x02\0\0",
            b"\0\0",
        ] {
            assert!(read_try_frame(&mut &*wrong).is_err(), "{wrong:?}");
        }
        assert!(
            write_try_frame(&mut Vec::new(), &TryFrame::Message(vec![0; TRY_FRAME_MAX])).is_err()
        );
    }

    #[test]
    fn messages_are_closed() {
        let read = |text: &str| serde_json::from_str::<TryRequest>(text);
        assert_eq!(
            read(r#"{"id":1,"ask":{"type":"start"}}"#).unwrap().ask,
            TryAsk::Start {
                model: None,
                scheme: None
            }
        );
        for wrong in [
            r#"{"id":1,"ask":{"type":"erase"}}"#,
            r#"{"id":1,"ask":{"type":"look","all":true}}"#,
            r#"{"id":1,"ask":{"type":"stop"},"more":1}"#,
            r#"[1,{"type":"stop"}]"#,
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
        let said = TrySaid::Answer {
            id: 3,
            answer: TryAnswer::Missing {
                what: TryMissing::XcodeFirstStart,
                say: "x".into(),
            },
        };
        let text = serde_json::to_string(&said).unwrap();
        assert!(text.contains(r#""what":"xcode_first_start""#), "{text}");
        assert_eq!(serde_json::from_str::<TrySaid>(&text).unwrap(), said);
    }
}
