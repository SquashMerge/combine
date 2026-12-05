//! The pure rules of an image paste: the file's name, the size and path checks, the audit line
//! and the upload buffer.

use combine_protocol::{
    AttachmentId, ErrorCode, ImageFormat, RequestId, TermId, MAX_IMAGE_PASTE_BYTES,
};
use combined::core::{
    check_paste_path, check_paste_size, paste_audit_line, paste_file_name, ImageUpload,
    PasteRefusal, Pushed, IMAGE_PASTES_MAX, PASTE_PATH_MAX_BYTES,
};

fn upload(size: u64) -> ImageUpload {
    ImageUpload::new(
        RequestId(7),
        AttachmentId(3),
        TermId("fake:1".to_owned()),
        ImageFormat::Png,
        size,
    )
}

#[test]
fn paste_file_names_count_and_follow_the_format() {
    assert_eq!(paste_file_name(1, ImageFormat::Png), "combine-paste-1.png");
    assert_eq!(paste_file_name(2, ImageFormat::Jpeg), "combine-paste-2.jpg");
    assert_eq!(
        paste_file_name(4_000_000_000, ImageFormat::Png),
        "combine-paste-4000000000.png"
    );
}

#[test]
fn check_paste_size_refuses_empty_and_over_the_limit() {
    assert_eq!(check_paste_size(1), Ok(()));
    assert_eq!(check_paste_size(MAX_IMAGE_PASTE_BYTES), Ok(()));
    assert_eq!(check_paste_size(0), Err("the image is empty".to_owned()));
    assert_eq!(
        check_paste_size(8_000_001),
        Err("the image is 8000001 bytes; the limit is 8000000".to_owned())
    );
}

#[test]
fn check_paste_path_wants_an_absolute_path_without_control_characters() {
    assert_eq!(check_paste_path("/s/files/t7/combine-paste-1.png"), Ok(()));
    assert_eq!(check_paste_path("/dir with space/\u{e9}.png"), Ok(()));
    assert!(check_paste_path("files/combine-paste-1.png").is_err());
    assert!(check_paste_path("").is_err());
    let long = format!("/{}", "a".repeat(PASTE_PATH_MAX_BYTES - 1));
    assert_eq!(long.len(), PASTE_PATH_MAX_BYTES);
    assert_eq!(check_paste_path(&long), Ok(()));
    assert!(check_paste_path(&format!("{long}a")).is_err());
    for code in (0u32..=0x1f).chain(0x7f..=0x9f) {
        let control = char::from_u32(code).unwrap_or('\0');
        assert!(
            check_paste_path(&format!("/a{control}b.png")).is_err(),
            "U+{code:04X}"
        );
    }
    assert_eq!(check_paste_path("/a\u{a0}b.png"), Ok(()));
}

#[test]
fn the_audit_line_quotes_the_terminal_and_names_no_file() {
    let terminal = TermId("fake:7".to_owned());
    assert_eq!(
        paste_audit_line(&terminal, 2_500_000, true),
        "paste_image terminal=\"fake:7\" bytes=2500000 result=written"
    );
    assert_eq!(
        paste_audit_line(&terminal, 12, false),
        "paste_image terminal=\"fake:7\" bytes=12 result=failed"
    );
    let odd = TermId("a\"b\n".to_owned());
    assert_eq!(
        paste_audit_line(&odd, 1, true),
        "paste_image terminal=\"a\\\"b\\n\" bytes=1 result=written"
    );
}

#[test]
fn upload_push_is_partial_then_complete() {
    let mut upload = upload(5);
    assert_eq!(upload.push(b"ab"), Pushed::Partial);
    assert_eq!(upload.push(b""), Pushed::Partial);
    assert_eq!(upload.received(), 2);
    assert_eq!(upload.push(b"cde"), Pushed::Complete);
    assert_eq!(upload.received(), 5);
    assert_eq!(upload.into_bytes(), b"abcde");
}

#[test]
fn upload_push_past_the_size_is_overflow_and_keeps_nothing_of_it() {
    let mut upload = upload(4);
    assert_eq!(upload.push(b"ab"), Pushed::Partial);
    assert_eq!(upload.push(b"cde"), Pushed::Overflow);
    assert_eq!(upload.received(), 2);
    assert_eq!(
        upload.push(u64::MAX.to_le_bytes().as_slice()),
        Pushed::Overflow
    );
}

#[test]
fn a_refusal_has_its_code_and_text() {
    assert_eq!(
        PasteRefusal::UnknownAttachment.code(),
        ErrorCode::UnknownAttachment
    );
    assert_eq!(PasteRefusal::WatchOnly.code(), ErrorCode::WatchOnly);
    assert_eq!(PasteRefusal::NotOwner.code(), ErrorCode::NotOwner);
    assert_eq!(
        PasteRefusal::NotOwner.message(),
        "only the terminal's input owner can paste an image; take input first"
    );
    assert_eq!(IMAGE_PASTES_MAX, 4);
}
