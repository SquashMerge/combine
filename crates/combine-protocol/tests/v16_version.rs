//! Protocol version 16: the version constant and the mismatch text a version 16
//! peer reads and writes.

use combine_protocol::*;

const MISMATCH_16_15: &str = "protocol version mismatch: client 16, daemon 15";
const MISMATCH_15_16: &str = "protocol version mismatch: client 15, daemon 16";
const REFUSAL_16_15: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 16, daemon 15","request":null,"attachment":null}"#;
const REFUSAL_15_16: &str = r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 15, daemon 16","request":null,"attachment":null}"#;
const HELLO_16: &str = r#"{"type":"hello","protocol_version":16}"#;
const HELLO_15: &str = r#"{"type":"hello","protocol_version":15}"#;
const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

/// `be32(1 + json.len()) ++ 0x01 ++ json`.
fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_16() {
    assert_eq!(PROTOCOL_VERSION, 16);
}

#[test]
fn mismatch_text_reads_client_16_daemon_15() {
    let mismatch = VersionMismatch {
        client: 16,
        daemon: 15,
    };
    assert_eq!(mismatch.to_string(), MISMATCH_16_15);
    let error = ErrorMessage::from(mismatch);
    assert_eq!(error.message, MISMATCH_16_15);
    assert_eq!(error.code, ErrorCode::VersionMismatch);
    assert_eq!(
        answer_hello(
            &Hello {
                protocol_version: 15
            },
            &HostId(HOST.into())
        ),
        Err(VersionMismatch {
            client: 15,
            daemon: 16
        })
    );
}

#[test]
fn a_v16_client_meeting_a_v15_welcome_reads_client_16_daemon_15() {
    let welcome = DaemonMessage::Welcome(Welcome {
        protocol_version: 15,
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
            client: 16,
            daemon: 15
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_16_15);
}

#[test]
fn a_v16_client_shows_a_v15_daemons_refusal_as_client_16_daemon_15() {
    let refusal = frame(REFUSAL_16_15);
    let mut reader = &refusal[..];
    let mut writer = Vec::new();
    let error = client_handshake(&mut reader, &mut writer).unwrap_err();
    assert_eq!(writer, frame(HELLO_16));
    match &error {
        HandshakeError::Refused(refused) => {
            assert_eq!(refused.code, ErrorCode::VersionMismatch)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(error.to_string(), MISMATCH_16_15);
}

#[test]
fn a_v16_daemon_refuses_a_v15_hello_as_client_15_daemon_16() {
    let hello = frame(HELLO_15);
    let mut reader = &hello[..];
    let mut writer = Vec::new();
    let error = daemon_handshake(&mut reader, &mut writer, &HostId(HOST.into())).unwrap_err();
    assert!(matches!(
        error,
        HandshakeError::VersionMismatch(VersionMismatch {
            client: 15,
            daemon: 16
        })
    ));
    assert_eq!(error.to_string(), MISMATCH_15_16);
    assert_eq!(writer, frame(REFUSAL_15_16));
}
