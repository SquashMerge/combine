//! The rules of an image paste that need no I/O: the name the daemon gives the file, the checks
//! on the size and on the path the backend answers, the audit line, the upload buffer and the
//! refusals that depend on who holds the terminal's input. The server runs the paste; the
//! backend writes the file beside the terminal.

use combine_protocol::{
    AttachmentId, ErrorCode, ImageFormat, RequestId, TermId, MAX_IMAGE_PASTE_BYTES,
};

/// How many image pastes the daemon holds open at once, uploading or writing.
pub const IMAGE_PASTES_MAX: usize = 4;

/// The longest path the daemon will hand a client to type.
pub const PASTE_PATH_MAX_BYTES: usize = 4_096;

/// The name of the `n`th paste file of this run of the daemon.
pub fn paste_file_name(n: u64, format: ImageFormat) -> String {
    let extension = match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
    };
    format!("combine-paste-{n}.{extension}")
}

/// Why an image of `size` bytes can't be pasted: it is empty, or over the limit.
pub fn check_paste_size(size: u64) -> Result<(), String> {
    if size == 0 {
        return Err("the image is empty".to_owned());
    }
    if size > MAX_IMAGE_PASTE_BYTES {
        return Err(format!(
            "the image is {size} bytes; the limit is {MAX_IMAGE_PASTE_BYTES}"
        ));
    }
    Ok(())
}

/// Why `path`, as the backend reported it, can't be typed into a terminal: it is not absolute,
/// is over [`PASTE_PATH_MAX_BYTES`], or holds a C0 or C1 control character or DEL.
pub fn check_paste_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err("the path is not absolute".to_owned());
    }
    if path.len() > PASTE_PATH_MAX_BYTES {
        return Err(format!(
            "the path is {} bytes; the limit is {PASTE_PATH_MAX_BYTES}",
            path.len()
        ));
    }
    if path.chars().any(char::is_control) {
        return Err("the path holds a control character".to_owned());
    }
    Ok(())
}

/// The audit line for one put, without the `combined: ` the daemon's stderr sink puts before every
/// line. It names the terminal and the size, never the content, the file's
/// name or its path.
pub fn paste_audit_line(terminal: &TermId, bytes: u64, written: bool) -> String {
    format!(
        "paste_image terminal={:?} bytes={} result={}",
        terminal.0,
        bytes,
        if written { "written" } else { "failed" }
    )
}

/// Why a connection can't paste into an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteRefusal {
    /// The connection doesn't hold the attachment, it is still opening, or it has ended.
    UnknownAttachment,
    WatchOnly,
    /// Someone else holds the terminal's input.
    NotOwner,
}

impl PasteRefusal {
    /// The error code that answers the refusal.
    pub fn code(self) -> ErrorCode {
        match self {
            PasteRefusal::UnknownAttachment => ErrorCode::UnknownAttachment,
            PasteRefusal::WatchOnly => ErrorCode::WatchOnly,
            PasteRefusal::NotOwner => ErrorCode::NotOwner,
        }
    }

    /// The text of the error that answers the refusal.
    pub fn message(self) -> &'static str {
        match self {
            PasteRefusal::UnknownAttachment => "the connection has no such live attachment",
            PasteRefusal::WatchOnly => "a watch-only attachment can't paste an image",
            PasteRefusal::NotOwner => {
                "only the terminal's input owner can paste an image; take input first"
            }
        }
    }
}

/// What one more run of image bytes did to an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    /// Fewer bytes than the size so far.
    Partial,
    /// The bytes now equal the size.
    Complete,
    /// The bytes would pass the size; none of them was kept.
    Overflow,
}

/// An image arriving in order, in as many runs of bytes as the client sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageUpload {
    pub request: RequestId,
    pub attachment: AttachmentId,
    pub terminal: TermId,
    pub format: ImageFormat,
    pub size: u64,
    bytes: Vec<u8>,
}

impl ImageUpload {
    pub fn new(
        request: RequestId,
        attachment: AttachmentId,
        terminal: TermId,
        format: ImageFormat,
        size: u64,
    ) -> Self {
        ImageUpload {
            request,
            attachment,
            terminal,
            format,
            size,
            bytes: Vec::new(),
        }
    }

    /// Keeps `more` unless it would take the upload past its size.
    pub fn push(&mut self, more: &[u8]) -> Pushed {
        let have = self.bytes.len() as u64;
        let total = have.saturating_add(more.len() as u64);
        if total > self.size {
            return Pushed::Overflow;
        }
        self.bytes.extend_from_slice(more);
        if total == self.size {
            Pushed::Complete
        } else {
            Pushed::Partial
        }
    }

    /// The bytes received so far.
    pub fn received(&self) -> u64 {
        self.bytes.len() as u64
    }

    /// The bytes, once the upload is complete.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}
