//! Protocol 24: `split_tile`'s `new_first`, which puts the new tile left of or above the split
//! one (#288).

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client};

const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

fn mutate_json(tail: &str) -> String {
    format!(
        r#"{{"type":"mutate_layout","request":6,"space":"/work","base_layout_revision":3,"ops":[{{"op":"split_tile","tile":"a","dir":"h","new_tile":"c","ratio":0.5,"panel":null{tail}}}]}}"#
    )
}

fn mutate(new_first: bool) -> ClientMessage {
    ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(6),
        space: "/work".into(),
        base_layout_revision: 3,
        ops: vec![LayoutOp::SplitTile {
            tile: "a".into(),
            dir: SplitDirection::H,
            new_tile: "c".into(),
            ratio: Ratio::new(0.5).unwrap(),
            panel: None,
            new_first,
        }],
    })
}

#[test]
fn new_first_round_trips_when_true_and_is_omitted_when_false() {
    for (tail, new_first) in [(r#","new_first":true"#, true), ("", false)] {
        let json = mutate_json(tail);
        let message = mutate(new_first);
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        assert_eq!(decode_client(&json).unwrap(), message);
    }
}

#[test]
fn a_missing_or_null_new_first_reads_as_false() {
    for tail in ["", r#","new_first":null"#, r#","new_first":false"#] {
        assert_eq!(
            decode_client(&mutate_json(tail)).unwrap(),
            mutate(false),
            "{tail}"
        );
    }
}

#[test]
fn a_new_first_that_isnt_a_boolean_is_malformed() {
    for tail in [
        r#","new_first":"yes""#,
        r#","new_first":1"#,
        r#","new_first":{}"#,
    ] {
        assert!(
            matches!(
                decode_client(&mutate_json(tail)),
                Err(DecodeError::BadJson { .. })
            ),
            "{tail}"
        );
    }
}

#[test]
fn the_split_side_is_in_this_protocol() {
    assert_eq!(PROTOCOL_VERSION, 37);
    let hello = control_frame(r#"{"type":"hello","protocol_version":37}"#);
    let welcome = control_frame(&format!(
        r#"{{"type":"welcome","protocol_version":37,"host_id":"{HOST}"}}"#
    ));
    let mut sent = Vec::new();
    daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap();
    assert_eq!(sent, welcome);
    sent.clear();
    client_handshake(&mut welcome.as_slice(), &mut sent).unwrap();
    assert_eq!(sent, hello);
}

#[test]
fn versions_before_37_are_refused_in_both_directions() {
    for older in [
        19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36,
    ] {
        let hello = control_frame(&format!(r#"{{"type":"hello","protocol_version":{older}}}"#));
        let mut sent = Vec::new();
        let error =
            daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap_err();
        assert!(matches!(
            error,
            HandshakeError::VersionMismatch(VersionMismatch { client, daemon: 37 }) if client == older
        ));
        assert_eq!(
            sent,
            control_frame(&format!(
                r#"{{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client {older}, daemon 37","request":null,"attachment":null}}"#
            ))
        );

        let welcome = control_frame(&format!(
            r#"{{"type":"welcome","protocol_version":{older},"host_id":"{HOST}"}}"#
        ));
        let error = client_handshake(&mut welcome.as_slice(), &mut Vec::new()).unwrap_err();
        assert!(matches!(
            error,
            HandshakeError::VersionMismatch(VersionMismatch { client: 37, daemon }) if daemon == older
        ));

        let refused = control_frame(&format!(
            r#"{{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 37, daemon {older}","request":null,"attachment":null}}"#
        ));
        let error = client_handshake(&mut refused.as_slice(), &mut Vec::new()).unwrap_err();
        assert!(matches!(
            &error,
            HandshakeError::Refused(ErrorMessage {
                code: ErrorCode::VersionMismatch,
                request: None,
                attachment: None,
                ..
            })
        ));
        assert_eq!(
            error.to_string(),
            format!("protocol version mismatch: client 37, daemon {older}")
        );
    }
}
