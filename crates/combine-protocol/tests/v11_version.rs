//! Protocol version 11: the version constant and the mismatch text a version 11
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_11_10: &str = "protocol version mismatch: client 11, daemon 10";
const MISMATCH_10_11: &str = "protocol version mismatch: client 10, daemon 11";
const REFUSAL_11_10: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 11, daemon 10","request":null,"attachment":null}"#;
const REFUSAL_10_11: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 10, daemon 11","request":null,"attachment":null}"#;
const HELLO_11: &str = r#"{"type":"hello","protocol_version":11}"#;
const HELLO_10: &str = r#"{"type":"hello","protocol_version":10}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_11() {
    assert_eq!(PROTOCOL_VERSION, 11);
}

#[test]
fn mismatch_text_reads_client_11_daemon_10() {
    let mismatch = VersionMismatch {
        client: 11,
        daemon: 10,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_11_10);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_11_10);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 10
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 10,
            daemon: 11
        })
    );
}

#[test]
fn a_v11_client_meeting_a_v10_welcome_reads_client_11_daemon_10() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 10,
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
            client: 11,
            daemon: 10
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_11_10);
}

#[test]
fn a_v11_client_shows_a_v10_daemons_refusal_as_client_11_daemon_10() {
    let refusal = frame(REFUSAL_11_10);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_11));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_11_10);
}

#[test]
fn a_v11_daemon_refuses_a_v10_hello_as_client_10_daemon_11() {
    let hello = frame(HELLO_10);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 10,
            daemon: 11
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_10_11);
    assert_eq!(writer, frame(REFUSAL_10_11));
}
