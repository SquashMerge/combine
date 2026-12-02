//! Protocol version 12: the version constant and the mismatch text a version 12
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_12_11: &str = "protocol version mismatch: client 12, daemon 11";
const MISMATCH_11_12: &str = "protocol version mismatch: client 11, daemon 12";
const REFUSAL_12_11: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 12, daemon 11","request":null,"attachment":null}"#;
const REFUSAL_11_12: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 11, daemon 12","request":null,"attachment":null}"#;
const HELLO_12: &str = r#"{"type":"hello","protocol_version":12}"#;
const HELLO_11: &str = r#"{"type":"hello","protocol_version":11}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_12() {
    assert_eq!(PROTOCOL_VERSION, 12);
}

#[test]
fn mismatch_text_reads_client_12_daemon_11() {
    let mismatch = VersionMismatch {
        client: 12,
        daemon: 11,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_12_11);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_12_11);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 11
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 11,
            daemon: 12
        })
    );
}

#[test]
fn a_v12_client_meeting_a_v11_welcome_reads_client_12_daemon_11() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 11,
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
            client: 12,
            daemon: 11
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_12_11);
}

#[test]
fn a_v12_client_shows_a_v11_daemons_refusal_as_client_12_daemon_11() {
    let refusal = frame(REFUSAL_12_11);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_12));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_12_11);
}

#[test]
fn a_v12_daemon_refuses_a_v11_hello_as_client_11_daemon_12() {
    let hello = frame(HELLO_11);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 11,
            daemon: 12
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_11_12);
    assert_eq!(writer, frame(REFUSAL_11_12));
}
