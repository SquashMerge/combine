//! Protocol version 9: the version constant and the mismatch text a version 9
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_9_8: &str = "protocol version mismatch: client 9, daemon 8";
const MISMATCH_8_9: &str = "protocol version mismatch: client 8, daemon 9";
const REFUSAL_9_8: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 9, daemon 8","request":null,"attachment":null}"#;
const REFUSAL_8_9: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 8, daemon 9","request":null,"attachment":null}"#;
const HELLO_9: &str = r#"{"type":"hello","protocol_version":9}"#;
const HELLO_8: &str = r#"{"type":"hello","protocol_version":8}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_9() {
    assert_eq!(PROTOCOL_VERSION, 9);
}

#[test]
fn mismatch_text_reads_client_9_daemon_8() {
    let mismatch = VersionMismatch {
        client: 9,
        daemon: 8,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_9_8);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_9_8);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 8
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 8,
            daemon: 9
        })
    );
}

#[test]
fn a_v9_client_meeting_a_v8_welcome_reads_client_9_daemon_8() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 8,
        host_id: HostId(HOST.into()),
    })
    .encode()
    .unwrap();
    let mut reader = &welcome[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 9,
            daemon: 8
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_9_8);
}

#[test]
fn a_v9_client_shows_a_v8_daemons_refusal_as_client_9_daemon_8() {
    let refusal = frame(REFUSAL_9_8);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_9));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_9_8);
}

#[test]
fn a_v9_daemon_refuses_a_v8_hello_as_client_8_daemon_9() {
    let hello = frame(HELLO_8);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 8,
            daemon: 9
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_8_9);
    assert_eq!(writer, frame(REFUSAL_8_9));
}
