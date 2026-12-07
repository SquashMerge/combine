//! Protocol version 18: the version constant and the mismatch text a version 18
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_18_17: &str = "protocol version mismatch: client 18, daemon 17";
const MISMATCH_17_18: &str = "protocol version mismatch: client 17, daemon 18";
const REFUSAL_18_17: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 18, daemon 17","request":null,"attachment":null}"#;
const REFUSAL_17_18: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 17, daemon 18","request":null,"attachment":null}"#;
const HELLO_18: &str = r#"{"type":"hello","protocol_version":18}"#;
const HELLO_17: &str = r#"{"type":"hello","protocol_version":17}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_18() {
    assert_eq!(PROTOCOL_VERSION, 18);
}

#[test]
fn mismatch_text_reads_client_18_daemon_17() {
    let mismatch = VersionMismatch {
        client: 18,
        daemon: 17,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_18_17);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_18_17);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 17
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 17,
            daemon: 18
        })
    );
}

#[test]
fn a_v18_client_meeting_a_v17_welcome_reads_client_18_daemon_17() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 17,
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
            client: 18,
            daemon: 17
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_18_17);
}

#[test]
fn a_v18_client_shows_a_v17_daemons_refusal_as_client_18_daemon_17() {
    let refusal = frame(REFUSAL_18_17);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_18));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_18_17);
}

#[test]
fn a_v18_daemon_refuses_a_v17_hello_as_client_17_daemon_18() {
    let hello = frame(HELLO_17);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 17,
            daemon: 18
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_17_18);
    assert_eq!(writer, frame(REFUSAL_17_18));
}
