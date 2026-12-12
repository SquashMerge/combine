//! The `read_clipboard_image` host command: what Ctrl+V in a terminal tile finds on this Mac's
//! clipboard (SPEC, Terminal panel behavior, "Ctrl+V"). It reads the clipboard's type list, and
//! an image's bytes only when the clipboard offers an image and no text. It never reads text, and
//! never copies more than the image paste cap: a bigger image is reported by its size alone. A
//! read stands only when the clipboard's generation (`changeCount`) is the same before and after
//! it, and an AppKit exception is an unreadable clipboard, never a crash. There is one native read
//! at a time in the whole app: a call while one runs, from any document, answers no image at once.
//!
//! The reply is a raw body, so an image crosses IPC as bytes, not as a JSON value:
//!
//! - `0`: no image to paste (text on the clipboard, no image, or a clipboard that can't be
//!   read); the webview sends the key's own `^V`;
//! - `1`, a length byte, that many bytes of the image's MIME type, then the image;
//! - `2`, a length byte, the MIME type, then the image's size as a big-endian `u64`: an image
//!   over the cap, which the webview refuses with the paste notice.

use std::sync::atomic::{AtomicBool, Ordering};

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

/// One type's data on the clipboard. Only the macOS pasteboard reads any; elsewhere only the tests
/// build one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Data {
    Bytes(Vec<u8>),
    /// Over the limit the read was given: only its size.
    Over(u64),
}

/// The clipboard as the command sees it. Every method answers `None` when the clipboard can't be
/// read.
trait Pasteboard {
    /// The clipboard's generation, which every write to it changes.
    fn change_count(&self) -> Option<isize>;
    /// The types the clipboard offers.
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

/// Taken while a native read runs, process-wide. A webview reload makes a new document and a new
/// port, but a read held by macOS's paste alert or a slow provider keeps running; this is what
/// bounds the reads to one across documents.
static READING: AtomicBool = AtomicBool::new(false);

/// Ctrl+V's look at this Mac's clipboard.
#[tauri::command]
pub async fn read_clipboard_image() -> Result<Response, String> {
    let read = read_alone(&READING, || read_with(&system::SystemPasteboard)).await?;
    Ok(Response::new(encode(read)))
}

/// The one read slot, held from before the blocking worker starts until it finishes. It is moved
/// into the worker, so a worker that ends by a panic releases it too, and so does one that never
/// starts (its closure is dropped).
struct ReadSlot(&'static AtomicBool);

impl ReadSlot {
    fn take(flag: &'static AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for ReadSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Runs `read` on a blocking worker, unless a read already holds `flag`: then the answer is no
/// image at once, which sends ^V, and nothing else is read.
async fn read_alone<F>(flag: &'static AtomicBool, read: F) -> Result<ClipboardRead, String>
where
    F: FnOnce() -> ClipboardRead + Send + 'static,
{
    let Some(slot) = ReadSlot::take(flag) else {
        return Ok(ClipboardRead::NoImage);
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        read()
    })
    .await
    .map_err(|_| "the clipboard read stopped".to_string())
}

/// One look at the clipboard, which stands only if no write came between its reads.
fn read_with(pasteboard: &dyn Pasteboard) -> ClipboardRead {
    let Some(before) = pasteboard.change_count() else {
        return ClipboardRead::NoImage;
    };
    let read = read_contents(pasteboard);
    same_generation(before, pasteboard.change_count(), read)
}

/// A read whose clipboard changed while it ran, or whose generation can't be read afterwards, is
/// dropped: it could pair one write's type list with another's data, an image picked while no
/// text was offered with a clipboard that now offers text.
fn same_generation(before: isize, after: Option<isize>, read: ClipboardRead) -> ClipboardRead {
    if after == Some(before) {
        read
    } else {
        ClipboardRead::NoImage
    }
}

fn read_contents(pasteboard: &dyn Pasteboard) -> ClipboardRead {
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
    use std::panic::AssertUnwindSafe;

    use objc2::exception::catch;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    use super::{Data, Pasteboard};

    pub(super) struct SystemPasteboard;

    /// Runs AppKit calls in an autorelease pool and behind an Objective-C exception boundary. An
    /// exception, such as the `NSPasteboardCommunicationException` that `dataForType:` documents,
    /// would abort the app if it unwound into Rust; here it is `None`, an unreadable clipboard.
    /// Rust panics pass through `catch` unchanged.
    pub(super) fn guarded<R>(call: impl FnOnce() -> Option<R>) -> Option<R> {
        autoreleasepool(|_| catch(AssertUnwindSafe(call)).ok().flatten())
    }

    impl Pasteboard for SystemPasteboard {
        fn change_count(&self) -> Option<isize> {
            guarded(|| Some(NSPasteboard::generalPasteboard().changeCount()))
        }

        fn types(&self) -> Option<Vec<String>> {
            guarded(|| {
                let types = NSPasteboard::generalPasteboard().types()?;
                Some(types.to_vec().iter().map(|kind| kind.to_string()).collect())
            })
        }

        fn data(&self, kind: &str, max: u64) -> Option<Data> {
            guarded(|| {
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
        fn change_count(&self) -> Option<isize> {
            None
        }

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
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc;
    use std::time::Duration;

    use serde_json::Value;

    use super::*;

    /// A clipboard holding these types and data, recording which types were read. Its generation
    /// is 7 unless a test says otherwise: `written_during_read` makes a write land between the
    /// type check and the data read, and `generation_after` is what every read of the generation
    /// after the first answers.
    struct FakePasteboard {
        types: Option<Vec<&'static str>>,
        data: Vec<(&'static str, Data)>,
        reads: RefCell<Vec<(String, u64)>>,
        generation: Cell<Option<isize>>,
        written_during_read: bool,
        generation_after: Option<Option<isize>>,
        generation_reads: Cell<usize>,
    }

    impl FakePasteboard {
        fn new(types: &[&'static str]) -> Self {
            Self {
                types: Some(types.to_vec()),
                data: Vec::new(),
                reads: RefCell::new(Vec::new()),
                generation: Cell::new(Some(7)),
                written_during_read: false,
                generation_after: None,
                generation_reads: Cell::new(0),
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
        fn change_count(&self) -> Option<isize> {
            let reads = self.generation_reads.get() + 1;
            self.generation_reads.set(reads);
            match (reads, self.generation_after) {
                (2.., Some(after)) => after,
                _ => self.generation.get(),
            }
        }

        fn types(&self) -> Option<Vec<String>> {
            self.types
                .as_ref()
                .map(|types| types.iter().map(|kind| kind.to_string()).collect())
        }

        fn data(&self, kind: &str, max: u64) -> Option<Data> {
            self.reads.borrow_mut().push((kind.to_string(), max));
            if self.written_during_read {
                self.generation
                    .set(self.generation.get().map(|count| count + 1));
            }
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
            fn change_count(&self) -> Option<isize> {
                Some(1)
            }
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

    #[test]
    fn a_write_between_the_type_check_and_the_data_read_drops_the_read() {
        let mut board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(png()));
        board.written_during_read = true;
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
        assert_eq!(board.reads().len(), 1);

        let mut board = FakePasteboard::new(&["public.tiff"])
            .with("public.tiff", Data::Over(MAX_IMAGE_PASTE_BYTES + 1));
        board.written_during_read = true;
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
    }

    #[test]
    fn a_generation_that_cant_be_read_is_no_image() {
        let board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(png()));
        board.generation.set(None);
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
        assert!(
            board.reads().is_empty(),
            "nothing is read without a generation"
        );

        let mut board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(png()));
        board.generation_after = Some(None);
        assert_eq!(read_with(&board), ClipboardRead::NoImage);
    }

    #[test]
    fn the_generation_is_read_before_and_after() {
        let board = FakePasteboard::new(&["public.png"]).with("public.png", Data::Bytes(png()));
        assert_eq!(
            read_with(&board),
            ClipboardRead::Image {
                mime: "image/png",
                bytes: png()
            }
        );
        assert_eq!(board.generation_reads.get(), 2);
    }

    #[test]
    fn a_read_stands_only_in_one_generation() {
        let image = || ClipboardRead::Image {
            mime: "image/png",
            bytes: png(),
        };
        let large = || ClipboardRead::TooLarge {
            mime: "image/tiff",
            size: MAX_IMAGE_PASTE_BYTES + 1,
        };
        assert_eq!(same_generation(7, Some(7), image()), image());
        assert_eq!(same_generation(7, Some(7), large()), large());
        assert_eq!(same_generation(7, Some(8), image()), ClipboardRead::NoImage);
        assert_eq!(same_generation(7, Some(6), large()), ClipboardRead::NoImage);
        assert_eq!(same_generation(7, None, image()), ClipboardRead::NoImage);
        assert_eq!(
            same_generation(7, Some(8), ClipboardRead::NoImage),
            ClipboardRead::NoImage
        );
    }

    /// An Objective-C exception in a guarded call is an unreadable clipboard, not an abort. An
    /// empty `NSArray`'s `objectAtIndex:` raises `NSRangeException`; nothing touches the
    /// pasteboard.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_objective_c_exception_is_an_unreadable_clipboard() {
        use objc2_foundation::{NSArray, NSString};

        let empty = NSArray::<NSString>::new();
        assert_eq!(
            system::guarded(|| Some(empty.objectAtIndex(0).to_string())),
            None
        );
        let one = NSArray::from_retained_slice(&[NSString::from_str("public.png")]);
        assert_eq!(
            system::guarded(|| Some(one.objectAtIndex(0).to_string())),
            Some("public.png".to_string())
        );
        assert_eq!(system::guarded(|| None::<u8>), None);
    }

    #[test]
    fn a_read_while_another_runs_answers_no_image_at_once_and_the_slot_frees_when_it_ends() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let (started, has_started) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let first = tauri::async_runtime::spawn(read_alone(&FLAG, move || {
            started.send(()).expect("the test waits");
            released.recv().expect("the test releases");
            ClipboardRead::Image {
                mime: "image/png",
                bytes: png(),
            }
        }));
        has_started
            .recv_timeout(Duration::from_secs(10))
            .expect("the first worker started");

        let second = tauri::async_runtime::block_on(read_alone(&FLAG, || {
            panic!("a second read must not start while the first runs")
        }));
        assert_eq!(second, Ok(ClipboardRead::NoImage));
        assert!(
            FLAG.load(Ordering::Acquire),
            "the first worker still holds the slot"
        );

        release.send(()).expect("the worker waits");
        let first = tauri::async_runtime::block_on(first).expect("the task joined");
        assert_eq!(
            first,
            Ok(ClipboardRead::Image {
                mime: "image/png",
                bytes: png()
            })
        );
        assert!(
            !FLAG.load(Ordering::Acquire),
            "the slot is free once the worker ended"
        );
        let third = tauri::async_runtime::block_on(read_alone(&FLAG, || ClipboardRead::NoImage));
        assert_eq!(third, Ok(ClipboardRead::NoImage));
        assert!(!FLAG.load(Ordering::Acquire));
    }

    #[test]
    fn a_worker_that_panics_frees_the_slot() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let read = tauri::async_runtime::block_on(read_alone(&FLAG, || {
            panic!("a worker that panics (expected in this test)")
        }));
        assert_eq!(read, Err("the clipboard read stopped".to_string()));
        assert!(!FLAG.load(Ordering::Acquire));
        let next = tauri::async_runtime::block_on(read_alone(&FLAG, || ClipboardRead::NoImage));
        assert_eq!(next, Ok(ClipboardRead::NoImage));
    }

    #[test]
    fn the_slot_is_taken_once_and_freed_on_drop() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let slot = ReadSlot::take(&FLAG).expect("free");
        assert!(ReadSlot::take(&FLAG).is_none());
        drop(slot);
        assert!(ReadSlot::take(&FLAG).is_some());
        assert!(!FLAG.load(Ordering::Acquire));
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
