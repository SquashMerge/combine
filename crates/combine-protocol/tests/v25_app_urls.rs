//! Protocol 25: a space's app URLs and the connections forwarded to them (#520). The lists, the
//! user's edits, the life of a forward and its streams, and the streams' bytes in frame kind 7.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon};

fn client(json: &str, message: ClientMessage) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_client(json).unwrap(), message);
}

fn daemon(json: &str, message: DaemonMessage) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), message);
}

fn shop() -> AppUrl {
    AppUrl {
        name: "Shop".to_owned(),
        url: "http://localhost:3000/".to_owned(),
        ports: vec![4000],
    }
}

const REQUEST: RequestId = RequestId(6);

#[test]
fn the_requests_round_trip() {
    let plain = AppUrl {
        ports: Vec::new(),
        ..shop()
    };
    let space = || "/work".to_owned();
    client(
        r#"{"type":"save_app_urls","request":6,"space":"/work","expected":[{"name":"Shop","url":"http://localhost:3000/"}],"urls":[{"name":"Shop","url":"http://localhost:3000/","ports":[4000]}]}"#,
        ClientMessage::SaveAppUrls(SaveAppUrls {
            request: REQUEST,
            space: space(),
            expected: vec![plain],
            urls: vec![shop()],
        }),
    );
    client(
        r#"{"type":"approve_app_url","request":6,"space":"/work","url":"http://localhost:3000/","ports":[4000]}"#,
        ClientMessage::ApproveAppUrl(ApproveAppUrl {
            request: REQUEST,
            space: space(),
            url: shop().url,
            ports: vec![4000],
        }),
    );
    client(
        r#"{"type":"start_forward","request":6,"space":"/work","url":"http://localhost:3000/"}"#,
        ClientMessage::StartForward(StartForward {
            request: REQUEST,
            space: space(),
            url: shop().url,
            ports: Vec::new(),
        }),
    );
    client(
        r#"{"type":"stop_forward","forward":6}"#,
        ClientMessage::StopForward(StopForward { forward: REQUEST }),
    );
    for (json, v6) in [
        (
            r#"{"type":"open_stream","forward":6,"stream":1,"port":3000,"v6":true}"#,
            true,
        ),
        (
            r#"{"type":"open_stream","forward":6,"stream":1,"port":3000}"#,
            false,
        ),
    ] {
        client(
            json,
            ClientMessage::OpenStream(OpenStream {
                forward: REQUEST,
                stream: 1,
                port: 3000,
                v6,
            }),
        );
    }
    // The user's list is always said to be over the one they saw.
    let bare = r#"{"type":"save_app_urls","request":6,"space":"/work","urls":[]}"#;
    assert!(decode_client(bare).is_err());
    let port = r#"{"type":"open_stream","forward":6,"stream":1,"port":65536}"#;
    assert!(decode_client(port).is_err());
}

#[test]
fn the_answers_and_the_list_round_trip() {
    daemon(
        r#"{"type":"app_urls","space":"/work","urls":[{"name":"Shop","url":"http://localhost:3000/","ports":[4000],"allowed":false}]}"#,
        DaemonMessage::AppUrls(AppUrls {
            space: "/work".to_owned(),
            urls: vec![AppUrlEntry {
                app: shop(),
                allowed: false,
            }],
            problem: None,
        }),
    );
    daemon(
        r#"{"type":"app_urls","space":"/work","urls":[],"problem":"no"}"#,
        DaemonMessage::AppUrls(AppUrls {
            space: "/work".to_owned(),
            urls: Vec::new(),
            problem: Some("no".to_owned()),
        }),
    );
    daemon(
        r#"{"type":"app_urls_saved","request":6,"space":"/work","approved":true}"#,
        DaemonMessage::AppUrlsSaved(AppUrlsSaved {
            request: REQUEST,
            space: "/work".to_owned(),
            approved: true,
        }),
    );
    daemon(
        r#"{"type":"app_url_approved","request":6,"space":"/work"}"#,
        DaemonMessage::AppUrlApproved(AppUrlApproved {
            request: REQUEST,
            space: "/work".to_owned(),
        }),
    );
    daemon(
        r#"{"type":"forward_started","request":6}"#,
        DaemonMessage::ForwardStarted(ForwardStarted { request: REQUEST }),
    );
    for (word, reason) in [
        ("removed", ForwardEndReason::Removed),
        ("not_approved", ForwardEndReason::NotApproved),
    ] {
        daemon(
            &format!(r#"{{"type":"forward_ended","forward":6,"reason":"{word}"}}"#),
            DaemonMessage::ForwardEnded(ForwardEnded {
                forward: REQUEST,
                reason,
            }),
        );
    }
    daemon(
        r#"{"type":"stream_opened","stream":1}"#,
        DaemonMessage::StreamOpened(StreamOpened { stream: 1 }),
    );
}

#[test]
fn a_streams_messages_are_the_same_in_both_directions() {
    let room = StreamRoom {
        stream: 1,
        bytes: 9,
    };
    let json = r#"{"type":"stream_room","stream":1,"bytes":9}"#;
    client(json, ClientMessage::StreamRoom(room.clone()));
    daemon(json, DaemonMessage::StreamRoom(room));
    let json = r#"{"type":"streams_arrived","bytes":9}"#;
    client(
        json,
        ClientMessage::StreamsArrived(StreamsArrived { bytes: 9 }),
    );
    daemon(
        json,
        DaemonMessage::StreamsArrived(StreamsArrived { bytes: 9 }),
    );
    let json = r#"{"type":"stream_end","stream":1}"#;
    client(json, ClientMessage::StreamEnd(StreamEnd { stream: 1 }));
    daemon(json, DaemonMessage::StreamEnd(StreamEnd { stream: 1 }));
    for (json, refused) in [
        (r#"{"type":"stream_closed","stream":1}"#, false),
        (
            r#"{"type":"stream_closed","stream":1,"refused":true}"#,
            true,
        ),
    ] {
        let closed = StreamClosed { stream: 1, refused };
        client(json, ClientMessage::StreamClosed(closed.clone()));
        daemon(json, DaemonMessage::StreamClosed(closed));
    }
}

#[test]
fn a_streams_bytes_travel_as_kind_seven() {
    let data = StreamData {
        stream: 0x0102,
        bytes: vec![0, 255, 7],
    };
    let mut wire = vec![0, 0, 0, 12, 7];
    wire.extend_from_slice(&0x0102u64.to_be_bytes());
    wire.extend_from_slice(&[0, 255, 7]);
    let up = ClientMessage::StreamData(data.clone());
    let down = DaemonMessage::StreamData(data);
    assert_eq!(up.encode().unwrap(), wire);
    assert_eq!(down.encode().unwrap(), wire);
    assert_eq!(ClientMessage::decode(&wire).unwrap(), (up, wire.len()));
    assert_eq!(DaemonMessage::decode(&wire).unwrap(), (down, wire.len()));
    let short = [0, 0, 0, 3, 7, 1, 2];
    assert!(matches!(
        ClientMessage::decode(&short),
        Err(DecodeError::ShortPayload { kind: 7, .. })
    ));
    let sized = |bytes| StreamData {
        stream: 1,
        bytes: vec![0; bytes],
    };
    let most = ClientMessage::StreamData(sized(STREAM_CHUNK));
    let header = combine_protocol::STREAM_HEADER as usize;
    assert_eq!(most.encode().unwrap().len(), header + STREAM_CHUNK);
    assert!(ClientMessage::decode(&most.encode().unwrap()).is_ok());
    let over = DaemonMessage::StreamData(sized(STREAM_CHUNK + 1));
    assert!(matches!(
        DaemonMessage::decode(&over.encode().unwrap()),
        Err(DecodeError::FrameTooLarge { .. })
    ));
}
