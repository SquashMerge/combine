//! Protocol version 10: the version constant and the mismatch text a version 10
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_10_9: &str = "protocol version mismatch: client 10, daemon 9";
const MISMATCH_9_10: &str = "protocol version mismatch: client 9, daemon 10";
const REFUSAL_10_9: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 10, daemon 9","request":null,"attachment":null}"#;
const REFUSAL_9_10: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 9, daemon 10","request":null,"attachment":null}"#;
const HELLO_10: &str = r#"{"type":"hello","protocol_version":10}"#;
const HELLO_9: &str = r#"{"type":"hello","protocol_version":9}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_10() {
    assert_eq!(PROTOCOL_VERSION, 10);
}

#[test]
fn mismatch_text_reads_client_10_daemon_9() {
    let mismatch = VersionMismatch {
        client: 10,
        daemon: 9,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_10_9);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_10_9);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 9
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 9,
            daemon: 10
        })
    );
}

#[test]
fn a_v10_client_meeting_a_v9_welcome_reads_client_10_daemon_9() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 9,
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
            client: 10,
            daemon: 9
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_10_9);
}

#[test]
fn a_v10_client_shows_a_v9_daemons_refusal_as_client_10_daemon_9() {
    let refusal = frame(REFUSAL_10_9);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_10));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_10_9);
}

#[test]
fn a_v10_daemon_refuses_a_v9_hello_as_client_9_daemon_10() {
    let hello = frame(HELLO_9);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 9,
            daemon: 10
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_9_10);
    assert_eq!(writer, frame(REFUSAL_9_10));
}
