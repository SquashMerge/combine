//! Exact protocol 19 handshake and definition delivery.

use combine_protocol::*;

const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_version_is_19() {
    assert_eq!(PROTOCOL_VERSION, 19);
    let hello = frame(r#"{"type":"hello","protocol_version":19}"#);
    let welcome = frame(&format!(
        r#"{{"type":"welcome","protocol_version":19,"host_id":"{HOST}"}}"#
    ));
    let mut sent = Vec::new();
    daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap();
    assert_eq!(sent, welcome);
    let mut sent = Vec::new();
    client_handshake(&mut welcome.as_slice(), &mut sent).unwrap();
    assert_eq!(sent, hello);
}

#[test]
fn version_18_is_refused_in_both_directions() {
    let hello = frame(r#"{"type":"hello","protocol_version":18}"#);
    let mut sent = Vec::new();
    let error =
        daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap_err();
    assert_eq!(
        error.to_string(),
        "protocol version mismatch: client 18, daemon 19"
    );
    assert_eq!(
        sent,
        frame(
            r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 18, daemon 19","request":null,"attachment":null}"#
        )
    );

    for reply in [
        frame(&format!(
            r#"{{"type":"welcome","protocol_version":18,"host_id":"{HOST}"}}"#
        )),
        frame(
            r#"{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 19, daemon 18","request":null,"attachment":null}"#,
        ),
    ] {
        let error = client_handshake(&mut reply.as_slice(), &mut Vec::new()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "protocol version mismatch: client 19, daemon 18"
        );
    }
}

#[test]
fn a_kind_reply_preserves_a_full_size_definition_object() {
    let prefix = r#"{"version":1,"title":"A","record":"combine/log@1","view":{}"#;
    let raw = format!("{prefix}{}}}", " ".repeat(65_536 - prefix.len() - 1));
    let hash = "a".repeat(64);
    let bytes = frame(&format!(
        r#"{{"type":"kind","request":42,"hash":"{hash}","definition":{raw}}}"#
    ));
    let (message, consumed) = DaemonMessage::decode(&bytes).unwrap();
    assert_eq!(consumed, bytes.len());
    let DaemonMessage::Kind(reply) = &message else {
        panic!("expected kind");
    };
    assert_eq!(reply.request, RequestId(42));
    assert_eq!(reply.hash, hash);
    assert_eq!(reply.definition.as_str(), raw);
    assert_eq!(message.encode().unwrap(), bytes);
}

#[test]
fn kind_messages_require_typed_fields_and_an_object_definition() {
    for json in [
        r#"{"type":"get_kind","request":1}"#,
        r#"{"type":"get_kind","hash":"a"}"#,
        r#"{"type":"get_kind","request":"1","hash":"a"}"#,
        r#"{"type":"get_kind","request":1,"hash":null}"#,
    ] {
        assert!(ClientMessage::decode(&frame(json)).is_err(), "{json}");
    }
    for json in [
        r#"{"type":"kind","request":1,"hash":"a"}"#,
        r#"{"type":"kind","hash":"a","definition":{}}"#,
        r#"{"type":"kind","request":1,"definition":{}}"#,
        r#"{"type":"kind","request":1,"hash":2,"definition":{}}"#,
        r#"{"type":"kind","request":1,"hash":"a","definition":[]}"#,
        r#"{"type":"kind","request":1,"hash":"a","definition":null}"#,
        r#"{"type":"kind","request":1,"hash":"a","definition":"{}"}"#,
    ] {
        assert!(DaemonMessage::decode(&frame(json)).is_err(), "{json}");
    }
}
