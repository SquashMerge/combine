//! The `read_clipboard_image` host command: what Ctrl+V in a terminal tile finds on this Mac's
//! clipboard (SPEC, Terminal panel behavior, "Ctrl+V"). It reads the clipboard's type list, and
//! an image's bytes only when the clipboard offers an image and no text. It never reads text, and
//! never copies more than the image paste cap: a bigger image is reported by its size alone.
//!
//! The reply is a raw body, so an image crosses IPC as bytes, never as JSON:
//!
//! - `0`: no image to paste (text on the clipboard, no image, or a clipboard that can't be
//!   read); the webview sends the key's own `^V`;
//! - `1`, a length byte, that many bytes of the image's MIME type, then the image;
//! - `2`, a length byte, the MIME type, then the image's size as a big-endian `u64`: an image
//!   over the cap, which the webview refuses with the paste notice.

use combine_protocol::MAX_IMAGE_PASTE_BYTES;
use tauri::ipc::Response;

/// The plain-text types. Any of them on the clipboard makes Ctrl+V the terminal's `^V`, empty or
/// not: the command never reads text to find out.
const TEXT_TYPES: &[&str] = &[
    "public.utf8-plain-text",
    "public.utf16-plain-text",
    "public.utf16-external-plain-text",
    "public.plain-text",
    "NSStringPboardType",
];

/// The image types the command reads, in order of preference, with the MIME type the webview
/// gets. PNG and JPEG go to the host as they are; the webview converts the others to PNG, as it
/// does for a pasted image.
const IMAGE_TYPES: &[(&str, &str)] = &[
    ("public.png", "image/png"),
    ("public.jpeg", "image/jpeg"),
    ("public.tiff", "image/tiff"),
    ("com.compuserve.gif", "image/gif"),
    ("public.heic", "image/heic"),
    ("org.webmproject.webp", "image/webp"),
    ("com.microsoft.bmp", "image/bmp"),
];

const NO_IMAGE: u8 = 0;
const IMAGE: u8 = 1;
const TOO_LARGE: u8 = 2;

/// One type's data on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Data {
    Bytes(Vec<u8>),
    /// Over the limit the read was given: only its size.
    Over(u64),
}

/// The clipboard as the command sees it.
trait Pasteboard {
    /// The types the clipboard offers, or `None` when it can't be read.
    fn types(&self) -> Option<Vec<String>>;
    /// One type's data, copied only when it is at most `max` bytes; `None` when it can't be read.
    fn data(&self, kind: &str, max: u64) -> Option<Data>;
}

/// What Ctrl+V found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClipboardRead {
    /// Text, no image, or a clipboard that can't be read: the key's own `^V`.
    NoImage,
    Image {
        mime: &'static str,
        bytes: Vec<u8>,
    },
    TooLarge {
        mime: &'static str,
        size: u64,
    },
}

/// Ctrl+V's look at this Mac's clipboard.
#[tauri::command]
pub async fn read_clipboard_image() -> Result<Response, String> {
    let read = tauri::async_runtime::spawn_blocking(|| read_with(&system::SystemPasteboard))
        .await
        .map_err(|_| "the clipboard read stopped".to_string())?;
    Ok(Response::new(encode(read)))
}

fn read_with(pasteboard: &dyn Pasteboard) -> ClipboardRead {
    let Some(types) = pasteboard.types() else {
        return ClipboardRead::NoImage;
    };
    let offers = |kind: &str| types.iter().any(|offered| offered == kind);
    if TEXT_TYPES.iter().any(|kind| offers(kind)) {
        return ClipboardRead::NoImage;
    }
    let Some(&(kind, mime)) = IMAGE_TYPES.iter().find(|(kind, _)| offers(kind)) else {
        return ClipboardRead::NoImage;
    };
    match pasteboard.data(kind, MAX_IMAGE_PASTE_BYTES) {
        Some(Data::Bytes(bytes)) if bytes.len() as u64 <= MAX_IMAGE_PASTE_BYTES => {
            ClipboardRead::Image { mime, bytes }
        }
        Some(Data::Bytes(bytes)) => ClipboardRead::TooLarge {
            mime,
            size: bytes.len() as u64,
        },
        Some(Data::Over(size)) => ClipboardRead::TooLarge { mime, size },
        None => ClipboardRead::NoImage,
    }
}

fn encode(read: ClipboardRead) -> Vec<u8> {
    fn header(tag: u8, mime: &str, rest: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + mime.len() + rest);
        out.push(tag);
        // Every MIME type above is shorter than 256 bytes.
        out.push(mime.len() as u8);
        out.extend_from_slice(mime.as_bytes());
        out
    }
    match read {
        ClipboardRead::NoImage => vec![NO_IMAGE],
        ClipboardRead::Image { mime, bytes } => {
            let mut out = header(IMAGE, mime, bytes.len());
            out.extend_from_slice(&bytes);
            out
        }
        ClipboardRead::TooLarge { mime, size } => {
            let mut out = header(TOO_LARGE, mime, 8);
            out.extend_from_slice(&size.to_be_bytes());
            out
        }
    }
}

/// The general pasteboard, through AppKit. Reading the type list doesn't count as reading the
/// clipboard; reading an image's data does.
#[cfg(target_os = "macos")]
mod system {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    use super::{Data, Pasteboard};

    pub(super) struct SystemPasteboard;

    impl Pasteboard for SystemPasteboard {
        fn types(&self) -> Option<Vec<String>> {
            autoreleasepool(|_| {
                let types = NSPasteboard::generalPasteboard().types()?;
                Some(types.to_vec().iter().map(|kind| kind.to_string()).collect())
            })
        }

        fn data(&self, kind: &str, max: u64) -> Option<Data> {
            autoreleasepool(|_| {
                let data =
                    NSPasteboard::generalPasteboard().dataForType(&NSString::from_str(kind))?;
                let size = data.len() as u64;
                Some(if size > max {
                    Data::Over(size)
                } else {
                    Data::Bytes(data.to_vec())
                })
            })
        }
    }
}

/// No clipboard elsewhere: Ctrl+V is always the key's own `^V`.
#[cfg(not(target_os = "macos"))]
mod system {
    use super::{Data, Pasteboard};

    pub(super) struct SystemPasteboard;

    impl Pasteboard for SystemPasteboard {
        fn types(&self) -> Option<Vec<String>> {
            None
        }

        fn data(&self, _kind: &str, _max: u64) -> Option<Data> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::Value;

    use super::*;

    /// A clipboard holding these types and data, recording which types were read.
    struct FakePasteboard {
        types: Option<Vec<&'static str>>,
        data: Vec<(&'static str, Data)>,
        reads: RefCell<Vec<(String, u64)>>,
    }

    impl FakePasteboard {
        fn new(types: &[&'static str]) -> Self {
            Self {
                types: Some(types.to_vec()),
                data: Vec::new(),
                reads: RefCell::new(Vec::new()),
            }
        }

        fn unreadable() -> Self {
            Self {
                types: None,
                ..Self::new(&[])
            }
        }

        fn with(mut self, kind: &'static str, data: Data) -> Self {
            self.data.push((kind, data));
            self
        }

        fn reads(&self) -> Vec<(String, u64)> {
            self.reads.borrow().clone()
        }
    }

    impl Pasteboard for FakePasteboard {
        fn types(&self) -> Option<Vec<String>> {
            self.types
                .as_ref()
                .map(|types| types.iter().map(|kind| kind.to_string()).collect())
        }

        fn data(&self, kind: &str, max: u64) -> Option<Data> {
            self.reads.borrow_mut().push((kind.to_string(), max));
            let data = self.data.iter().find(|(offered, _)| *offered == kind)?;
            Some(match &data.1 {
                Data::Bytes(bytes) if bytes.len() as u64 > max => Data::Over(bytes.len() as u64),
                other => other.clone(),
            })
        }
    }

    fn png() -> Vec<u8> {
        vec![0x89, b'P', b'N', b'G', 1, 2, 3]
    }

    #[test]
    fn an_image_and_no_text_is_read() {
        let board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(png()));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/png",
                bytes: png()
            }
        );
        assert_eq!(
            board.reads(),
            [("public.png".to_string(), MAX_IMAGE_PASTE_BYTES)]
        );
    }

    #[test]
    fn text_is_never_read_and_makes_no_image() {
        for text in TEXT_TYPES {
            let board = FakePasteboard::new(&["public.png", text])
                .with("public.png", Data::Bytes(png()))
                .with(text, Data::Bytes(b"hello".to_vec()));
            assert_eq!(read_with(&board), ClipboardRead::NoImage, "{text}");
            assert!(board.reads().is_empty(), "{text}: read {:?}", board.reads());
        }
    }

    #[test]
    fn no_image_type_is_no_image() {
        for types in [
            &[][..],
            &["public.html"][..],
            &["public.file-url"][..],
            &["com.adobe.pdf"][..],
        ] {
            let board = FakePasteboard::new(types);
            assert_eq!(read_with(&board), ClipboardRead::NoImage, "{types:?}");
            assert!(board.reads().is_empty());
        }
    }

    #[test]
    fn an_unreadable_clipboard_is_no_image() {
        let board = FakePasteboard::unreadable();
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
        assert!(board.reads().is_empty());
    }

    #[test]
    fn data_that_cant_be_read_is_no_image() {
        let board = FakePasteboard::new(&["public.png"]);
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
        assert_eq!(board.reads().len(), 1);
    }

    #[test]
    fn png_is_preferred_then_jpeg_then_the_rest() {
        let board = FakePasteboard::new(&["public.tiff", "public.jpeg", "public.png"])
            .with("public.tiff", Data::Bytes(vec![1]))
            .with("public.jpeg", Data::Bytes(vec![2]))
            .with("public.png", Data::Bytes(vec![3]));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/png",
                bytes: vec![3]
            }
        );
        let board = FakePasteboard::new(&["public.tiff", "public.jpeg"])
            .with("public.tiff", Data::Bytes(vec![1]))
            .with("public.jpeg", Data::Bytes(vec![2]));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/jpeg",
                bytes: vec![2]
            }
        );
        for (kind, mime) in &IMAGE_TYPES[2..] {
            let board = FakePasteboard::new(&[kind]).with(kind, Data::Bytes(vec![9]));
            assert_eq!(
                read_with(&board),
                ClipboardRead::Image {
                    mime,
                    bytes: vec![9]
                },
                "{kind}"
            );
        }
    }

    #[test]
    fn the_cap_is_the_paste_cap_and_a_bigger_image_is_reported_by_size() {
        let at_cap = vec![7_u8; MAX_IMAGE_PASTE_BYTES as usize];
        let board =
            FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(at_cap.clone()));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/png",
                bytes: at_cap
            }
        );
        let board = FakePasteboard::new(&["public.tiff"])
            .with("public.tiff", Data::Over(MAX_IMAGE_PASTE_BYTES + 1));
        assert_eq!(
            read_with(&board),
            ClipboardRead::TooLarge {
                mime: "image/tiff",
                size: MAX_IMAGE_PASTE_BYTES + 1
            }
        );
        assert_eq!(
            board.reads(),
            [("public.tiff".to_string(), MAX_IMAGE_PASTE_BYTES)]
        );
    }

    #[test]
    fn a_reader_that_ignores_the_cap_still_sends_no_more_than_it() {
        struct Careless;
        impl Pasteboard for Careless {
            fn types(&self) -> Option<Vec<String>> {
                Some(vec!["public.png".to_string()])
            }
            fn data(&self, _kind: &str, max: u64) -> Option<Data> {
                Some(Data::Bytes(vec![0; max as usize + 1]))
            }
        }
        assert_eq!(
            read_with(&Careless),
            ClipboardRead::TooLarge {
                mime: "image/png",
                size: MAX_IMAGE_PASTE_BYTES + 1
            }
        );
    }

    #[test]
    fn an_empty_image_goes_to_the_webview_which_refuses_it() {
        let board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(vec![]));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/png",
                bytes: vec![]
            }
        );
    }

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    fn bytes_of(value: &Value) -> Vec<u8> {
        value
            .as_array()
            .expect("an array of bytes")
            .iter()
            .map(|byte| u8::try_from(byte.as_u64().expect("a byte")).expect("a byte"))
            .collect()
    }

    fn mime_of(value: &Value) -> &'static str {
        let mime = value.as_str().expect("a MIME type");
        IMAGE_TYPES
            .iter()
            .map(|(_, known)| *known)
            .find(|known| *known == mime)
            .expect("a MIME type the command sends")
    }

    /// The webview's parser reads the same fixture.
    #[test]
    fn replies_encode_as_the_fixture_says() {
        let fixture = fixture("clipboard-image-reply.json");
        let cases = fixture["cases"].as_array().expect("cases");
        assert!(cases.len() >= 3);
        for case in cases {
            let read = &case["read"];
            let read = match read["kind"].as_str().expect("kind") {
                "none" => ClipboardRead::NoImage,
                "image" => ClipboardRead::Image {
                    mime: mime_of(&read["type"]),
                    bytes: bytes_of(&read["bytes"]),
                },
                "tooLarge" => ClipboardRead::TooLarge {
                    mime: mime_of(&read["type"]),
                    size: read["size"].as_u64().expect("size"),
                },
                other => panic!("unknown kind {other}"),
            };
            assert_eq!(encode(read), bytes_of(&case["reply"]), "{}", case["name"]);
        }
    }

    #[test]
    fn ipc_contract_names_match_fixture() {
        let contract = fixture("ipc-contract.json");
        assert_eq!(
            contract["commands"]["readClipboardImage"],
            stringify!(read_clipboard_image)
        );
        assert_eq!(
            fixture("clipboard-image-reply.json")["command"],
            stringify!(read_clipboard_image)
        );
    }
}
