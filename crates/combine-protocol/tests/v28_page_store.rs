//! Protocol 28: what a web page keeps on its host (#458). Loading asks in JSON and is answered in
//! the frames of a page's file; a save is announced in JSON and follows in binary frames.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon};

#[test]
fn load_and_saved_round_trip() {
    let json = r#"{"type":"load_page_data","request":6,"space":"/work","panel":"p","key":"ab"}"#;
    let load = ClientMessage::LoadPageData(LoadPageData {
        request: RequestId(6),
        space: "/work".into(),
        panel: "p".into(),
        key: "ab".into(),
        edition: None,
    });
    assert_eq!(load.type_name(), "load_page_data");
    assert_eq!(load.encode().unwrap(), control_frame(json));
    assert_eq!(decode_client(json).unwrap(), load);
    let keyless = r#"{"type":"load_page_data","request":6,"space":"/work","panel":"p"}"#;
    assert!(decode_client(keyless).is_err());

    let json = r#"{"type":"page_data_saved","request":6,"space":"/work","panel":"p"}"#;
    let saved = DaemonMessage::PageDataSaved(PageDataSaved {
        request: RequestId(6),
        space: "/work".into(),
        panel: "p".into(),
    });
    assert_eq!(saved.type_name(), "page_data_saved");
    assert_eq!(saved.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), saved);
}

#[test]
fn a_save_says_its_size_and_its_text_comes_in_parts() {
    let json =
        r#"{"type":"save_page_data","request":6,"space":"/work","panel":"p","key":"ab","size":3}"#;
    let save = ClientMessage::SavePageData(SavePageData {
        request: RequestId(6),
        space: "/work".into(),
        panel: "p".into(),
        key: "ab".into(),
        edition: None,
        size: 3,
    });
    assert_eq!(save.type_name(), "save_page_data");
    assert_eq!(save.encode().unwrap(), control_frame(json));
    assert_eq!(decode_client(json).unwrap(), save);

    let part = |bytes: Vec<u8>| {
        ClientMessage::PageDataPart(PageDataPart {
            request: RequestId(6),
            bytes,
        })
    };
    let message = part(b"[1]".to_vec());
    assert_eq!(message.type_name(), "page_data_part");
    let mut frame = vec![0, 0, 0, 12, 6];
    frame.extend(6u64.to_be_bytes());
    frame.extend(b"[1]");
    assert_eq!(message.encode().unwrap(), frame);
    assert_eq!(
        ClientMessage::decode(&frame).unwrap(),
        (message, frame.len())
    );
    let largest = part(vec![b'1'; PAGE_SAVE_PART]).encode().unwrap();
    assert!(ClientMessage::decode(&largest).is_ok());
    let over = part(vec![b'1'; PAGE_SAVE_PART + 1]).encode().unwrap();
    assert!(matches!(
        ClientMessage::decode(&over),
        Err(DecodeError::FrameTooLarge { .. })
    ));
    let cut = [&[0, 0, 0, 8, 6][..], &[0; 7]].concat();
    assert!(matches!(
        ClientMessage::decode(&cut),
        Err(DecodeError::ShortPayload { kind: 6, .. })
    ));

    let json = r#"{"type":"page_data_arrived","request":6,"bytes":16384}"#;
    let arrived = DaemonMessage::PageDataArrived(PageDataArrived {
        request: RequestId(6),
        bytes: 16_384,
    });
    assert_eq!(arrived.type_name(), "page_data_arrived");
    assert_eq!(arrived.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), arrived);
}
