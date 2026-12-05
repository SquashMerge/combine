//! Protocol version 17: `paste_image`, the image data frame (kind 5),
//! `image_pasted` and the `not_owner` error code.

use combine_protocol::*;

const PASTE: &str =
    r#"{"type":"paste_image","request":61,"attachment":1048601,"format":"png","size":482113}"#;
const PASTED: &str = r#"{"type":"image_pasted","request":61,"path":"/Users/me/.local/state/herdr-core/default/files/t8/combine-paste-1.png"}"#;
const NOT_OWNER: &str = r#"{"type":"error","code":"not_owner","message":"only the terminal's input owner can paste an image; take input first","request":61,"attachment":null}"#;

fn framed(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

fn paste() -> PasteImage {
    PasteImage {
        request: RequestId(61),
        attachment: AttachmentId(1_048_601),
        format: ImageFormat::Png,
        size: 482_113,
    }
}

#[test]
fn the_limits_are_spec_s() {
    assert_eq!(PROTOCOL_VERSION, 17);
    assert_eq!(MAX_IMAGE_PASTE_BYTES, 8_000_000);
    assert_eq!(MAX_IMAGE_CHUNK, MAX_INPUT_CHUNK);
    assert_eq!(MAX_IMAGE_CHUNK, (1 << 20) - 1 - 8);
}

#[test]
fn paste_image_round_trips_the_spec_example() {
    let message = ClientMessage::PasteImage(paste());
    assert_eq!(message.type_name(), "paste_image");
    let bytes = message.encode().unwrap();
    assert_eq!(&bytes[5..], PASTE.as_bytes());
    assert_eq!(
        ClientMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
}

#[test]
fn jpeg_spells_as_in_spec() {
    let message = ClientMessage::PasteImage(PasteImage {
        format: ImageFormat::Jpeg,
        ..paste()
    });
    let bytes = message.encode().unwrap();
    assert_eq!(
        std::str::from_utf8(&bytes[5..]).unwrap(),
        PASTE.replace("png", "jpeg")
    );
    assert_eq!(
        ClientMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
}

#[test]
fn a_paste_image_with_name_and_path_decodes_to_its_four_fields() {
    let json = PASTE.replace(
        "\"size\":482113",
        "\"size\":482113,\"name\":\"shot.png\",\"path\":\"/etc/passwd\"",
    );
    let (decoded, consumed) = ClientMessage::decode(&framed(&json)).unwrap();
    assert_eq!(consumed, json.len() + 5);
    assert_eq!(decoded, ClientMessage::PasteImage(paste()));
    let again = decoded.encode().unwrap();
    assert_eq!(&again[5..], PASTE.as_bytes());
}

#[test]
fn an_unknown_format_or_a_missing_field_is_malformed() {
    for json in [
        r#"{"type":"paste_image","request":61,"attachment":9,"format":"gif","size":5}"#,
        r#"{"type":"paste_image","request":61,"attachment":9,"format":"PNG","size":5}"#,
        r#"{"type":"paste_image","attachment":9,"format":"png","size":5}"#,
        r#"{"type":"paste_image","request":61,"format":"png","size":5}"#,
        r#"{"type":"paste_image","request":61,"attachment":9,"size":5}"#,
        r#"{"type":"paste_image","request":61,"attachment":9,"format":"png"}"#,
        r#"{"type":"paste_image","request":61,"attachment":9,"format":"png","size":-1}"#,
    ] {
        assert!(
            matches!(
                ClientMessage::decode(&framed(json)),
                Err(DecodeError::BadJson { .. })
            ),
            "{json}"
        );
    }
}

#[test]
fn image_data_is_kind_5_with_a_request_header() {
    let message = ClientMessage::ImageData(ImageData {
        request: RequestId(61),
        bytes: vec![1, 2, 3],
    });
    assert_eq!(message.type_name(), "image_data");
    let bytes = message.encode().unwrap();
    assert_eq!(bytes, [0, 0, 0, 12, 5, 0, 0, 0, 0, 0, 0, 0, 61, 1, 2, 3]);
    assert_eq!(
        ClientMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
}

#[test]
fn an_empty_image_chunk_is_allowed() {
    let message = ClientMessage::ImageData(ImageData {
        request: RequestId(61),
        bytes: Vec::new(),
    });
    let bytes = message.encode().unwrap();
    assert_eq!(bytes.len(), 4 + 1 + 8);
    assert_eq!(
        ClientMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
}

#[test]
fn a_chunk_at_the_limit_fits_and_one_more_byte_does_not() {
    let chunk = |len| {
        ClientMessage::ImageData(ImageData {
            request: RequestId(61),
            bytes: vec![7; len],
        })
    };
    let full = chunk(MAX_IMAGE_CHUNK).encode().unwrap();
    assert_eq!(full.len(), 4 + MAX_FRAME_LEN as usize);
    assert_eq!(
        ClientMessage::decode(&full).unwrap(),
        (chunk(MAX_IMAGE_CHUNK), full.len())
    );
    assert!(matches!(
        chunk(MAX_IMAGE_CHUNK + 1).encode(),
        Err(EncodeError::FrameTooLarge { .. })
    ));
}

#[test]
fn a_short_image_data_payload_is_malformed() {
    for len in 0..8 {
        let mut bytes = ((1 + len) as u32).to_be_bytes().to_vec();
        bytes.push(5);
        bytes.extend(std::iter::repeat(0).take(len));
        assert_eq!(
            ClientMessage::decode(&bytes),
            Err(DecodeError::ShortPayload {
                kind: 5,
                needed: 8,
                actual: len
            })
        );
    }
}

#[test]
fn a_daemon_never_sends_kind_5() {
    let mut bytes = 9u32.to_be_bytes().to_vec();
    bytes.push(5);
    bytes.extend_from_slice(&[0; 8]);
    assert_eq!(
        DaemonMessage::decode(&bytes),
        Err(DecodeError::UnknownKind { kind: 5 })
    );
}

#[test]
fn image_pasted_round_trips_the_spec_example() {
    let message = DaemonMessage::ImagePasted(ImagePasted {
        request: RequestId(61),
        path: "/Users/me/.local/state/herdr-core/default/files/t8/combine-paste-1.png".into(),
    });
    assert_eq!(message.type_name(), "image_pasted");
    let bytes = message.encode().unwrap();
    assert_eq!(&bytes[5..], PASTED.as_bytes());
    assert_eq!(
        DaemonMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
    assert!(DaemonMessage::decode(&framed(r#"{"type":"image_pasted","request":61}"#)).is_err());
}

#[test]
fn image_pasted_is_control_traffic() {
    let message = DaemonMessage::ImagePasted(ImagePasted {
        request: RequestId(61),
        path: "/p".into(),
    });
    assert_eq!(message.stream_attachment(), None);
    assert_eq!(message.cursor(), None);
}

#[test]
fn not_owner_spells_as_in_spec() {
    assert_eq!(
        serde_json::to_string(&ErrorCode::NotOwner).unwrap(),
        "\"not_owner\""
    );
    let error = DaemonMessage::Error(ErrorMessage {
        code: ErrorCode::NotOwner,
        message: "only the terminal's input owner can paste an image; take input first".into(),
        request: Some(RequestId(61)),
        attachment: None,
    });
    let bytes = error.encode().unwrap();
    assert_eq!(std::str::from_utf8(&bytes[5..]).unwrap(), NOT_OWNER);
    assert_eq!(DaemonMessage::decode(&bytes).unwrap(), (error, bytes.len()));
}
