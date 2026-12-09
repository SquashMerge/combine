//! Historical protocol 19 handshake frames and definition delivery.

use combine_protocol::*;

const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";

fn frame(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

#[test]
fn protocol_19_handshake_frames_round_trip() {
    let hello = frame(r#"{"type":"hello","protocol_version":19}"#);
    let welcome = frame(&format!(
        r#"{{"type":"welcome","protocol_version":19,"host_id":"{HOST}"}}"#
    ));
    let (client, consumed) = ClientMessage::decode(&hello).unwrap();
    assert_eq!(consumed, hello.len());
    assert_eq!(
        client,
        ClientMessage::Hello(Hello {
            protocol_version: 19
        })
    );
    let (daemon, consumed) = DaemonMessage::decode(&welcome).unwrap();
    assert_eq!(consumed, welcome.len());
    assert_eq!(
        daemon,
        DaemonMessage::Welcome(Welcome {
            protocol_version: 19,
            host_id: HostId(HOST.into()),
        })
    );
    assert_eq!(client.encode().unwrap(), hello);
    assert_eq!(daemon.encode().unwrap(), welcome);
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
