//! Historical protocol 18 handshake frames. The current handshake pin is in `v19_version`.

use combine_protocol::*;

#[test]
fn historical_version_18_hello() {
    let json = br#"{"type":"hello","protocol_version":18}"#;
    let mut frame = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    frame.push(1);
    frame.extend_from_slice(json);
    let hello = ClientMessage::Hello(Hello {
        protocol_version: 18,
    });
    assert_eq!(
        ClientMessage::decode(&frame).unwrap(),
        (hello.clone(), frame.len())
    );
    assert_eq!(hello.encode().unwrap(), frame);
}

#[test]
fn historical_17_and_18_mismatch_text() {
    for (client, daemon, text) in [
        (17, 18, "protocol version mismatch: client 17, daemon 18"),
        (18, 17, "protocol version mismatch: client 18, daemon 17"),
    ] {
        let error = ErrorMessage::from(VersionMismatch { client, daemon });
        assert_eq!(error.code, ErrorCode::VersionMismatch);
        assert_eq!(error.message, text);
    }
}
