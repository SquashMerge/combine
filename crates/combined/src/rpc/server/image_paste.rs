//! The client's `paste_image`: an image arrives as image data frames, is written beside the
//! terminal by the backend, and the path comes back as `image_pasted`. The daemon never types
//! the path; the client does, through its own input.
//!
//! Ownership is checked when the request arrives and again when the last byte does, before
//! anything is written. The write runs beside the loop and its outcome returns as
//! `Wake::ImagePut`.

use combine_protocol::{
    AttachmentId, DaemonMessage, ErrorCode, ErrorMessage, ImageData, ImagePasted, PasteImage,
    RequestId, TermId,
};
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;

use super::{ConnectionId, Server};
use crate::core::{
    check_paste_path, check_paste_size, paste_audit_line, paste_file_name, ImageUpload, Pushed,
    IMAGE_PASTES_MAX,
};
use crate::ports::{BackendError, BackendResult, PutResult};

/// The image pastes whose write is running, answered when each ends.
pub(super) type ImagePuts = FuturesUnordered<BoxFuture<'static, ImagePutDone>>;

/// A connection's open image paste.
pub(super) enum ImagePaste {
    /// Waiting for the rest of the image's bytes.
    Uploading(ImageUpload),
    /// The backend is writing the file.
    Putting,
}

/// A write that has ended.
pub(super) struct ImagePutDone {
    conn: ConnectionId,
    request: RequestId,
    terminal: TermId,
    size: u64,
    result: BackendResult<PutResult>,
}

impl Server {
    fn refuse_paste(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        code: ErrorCode,
        message: String,
    ) {
        let error = ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        };
        self.queue_terminal_out(conn, DaemonMessage::Error(error));
    }

    /// The terminal the connection may paste into through `attachment`, or the error that
    /// answers `request`.
    fn paste_terminal(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        attachment: AttachmentId,
    ) -> Option<TermId> {
        match self.driver.core().paste_target(conn, attachment) {
            Ok(terminal) => Some(terminal),
            Err(refusal) => {
                self.refuse_paste(conn, request, refusal.code(), refusal.message().to_owned());
                None
            }
        }
    }

    /// Answers `not_supported` when the backend can't put files.
    fn paste_supported(&mut self, conn: ConnectionId, request: RequestId) -> bool {
        if self.driver.backend().capabilities().file_put {
            return true;
        }
        let why = "this host's terminal backend can't paste images; update herdr-core on that host";
        self.refuse_paste(conn, request, ErrorCode::NotSupported, why.to_owned());
        false
    }

    /// Opens an upload, or refuses the request.
    pub(super) fn paste_image(&mut self, conn: ConnectionId, message: PasteImage) {
        let PasteImage {
            request,
            attachment,
            format,
            size,
        } = message;
        if let Err(why) = check_paste_size(size) {
            return self.refuse_paste(conn, request, ErrorCode::InvalidRequest, why);
        }
        let Some(terminal) = self.paste_terminal(conn, request, attachment) else {
            return;
        };
        if !self.paste_supported(conn, request) {
            return;
        }
        match self.conns.get(&conn).map(|state| &state.image_paste) {
            Some(Some(ImagePaste::Putting)) => {
                let why = "an image paste is already running on this connection; try again shortly";
                return self.refuse_paste(conn, request, ErrorCode::InvalidRequest, why.to_owned());
            }
            Some(Some(ImagePaste::Uploading(old))) => {
                let replaced = old.request;
                self.drop_upload(conn);
                let why = "a newer image paste replaced this one before all its data arrived";
                self.refuse_paste(conn, replaced, ErrorCode::InvalidRequest, why.to_owned());
            }
            Some(None) => {}
            None => return,
        }
        if self.image_pastes_open >= IMAGE_PASTES_MAX {
            let why = format!(
                "too many image pastes in progress on this host; the limit is {IMAGE_PASTES_MAX}"
            );
            return self.refuse_paste(conn, request, ErrorCode::InvalidRequest, why);
        }
        let upload = ImageUpload::new(request, attachment, terminal, format, size);
        if let Some(state) = self.conns.get_mut(&conn) {
            state.image_paste = Some(ImagePaste::Uploading(upload));
            self.image_pastes_open += 1;
        }
    }

    /// Forgets the connection's upload and releases its count. A running write is left alone.
    fn drop_upload(&mut self, conn: ConnectionId) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        if matches!(state.image_paste, Some(ImagePaste::Uploading(_))) {
            state.image_paste = None;
            self.image_pastes_open = self.image_pastes_open.saturating_sub(1);
        }
    }

    /// Takes one image data frame. One that isn't for the connection's open upload is ignored.
    pub(super) fn image_data(&mut self, conn: ConnectionId, data: ImageData) {
        let ImageData { request, bytes } = data;
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let Some(ImagePaste::Uploading(upload)) = &mut state.image_paste else {
            return;
        };
        if upload.request != request {
            return;
        }
        match upload.push(&bytes) {
            Pushed::Partial => {}
            Pushed::Overflow => {
                self.drop_upload(conn);
                let why = "the image's data is longer than its size";
                self.refuse_paste(conn, request, ErrorCode::InvalidRequest, why.to_owned());
            }
            Pushed::Complete => self.start_put(conn, request),
        }
    }

    /// Runs the second ownership check on a finished upload, then starts the write.
    fn start_put(&mut self, conn: ConnectionId, request: RequestId) {
        let Some(ImagePaste::Uploading(upload)) = self
            .conns
            .get(&conn)
            .and_then(|state| state.image_paste.as_ref())
        else {
            return;
        };
        let attachment = upload.attachment;
        let allowed = self.paste_terminal(conn, request, attachment).is_some()
            && self.paste_supported(conn, request);
        if !allowed {
            return self.drop_upload(conn);
        }
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let Some(ImagePaste::Uploading(upload)) = state.image_paste.replace(ImagePaste::Putting)
        else {
            return;
        };
        self.paste_names += 1;
        let name = paste_file_name(self.paste_names, upload.format);
        let size = upload.size;
        let terminal = upload.terminal.clone();
        let bytes = upload.into_bytes();
        let backend = std::sync::Arc::clone(self.driver.backend());
        self.image_puts.push(Box::pin(async move {
            let result = backend.put_file(&terminal, &name, &bytes).await;
            ImagePutDone {
                conn,
                request,
                terminal,
                size,
                result,
            }
        }));
    }

    /// Releases the count, writes the audit line and answers the paste whose write ended. A
    /// closed connection gets no answer, and the file stays in the terminal's folder.
    pub(super) fn image_put_done(&mut self, done: ImagePutDone) {
        let ImagePutDone {
            conn,
            request,
            terminal,
            size,
            result,
        } = done;
        self.image_pastes_open = self.image_pastes_open.saturating_sub(1);
        self.audit
            .record(&paste_audit_line(&terminal, size, result.is_ok()));
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        state.image_paste = None;
        let (code, why) = match result {
            Ok(put) => match check_paste_path(&put.path) {
                Ok(()) => {
                    let reply = ImagePasted {
                        request,
                        path: put.path,
                    };
                    return self.queue_terminal_out(conn, DaemonMessage::ImagePasted(reply));
                }
                Err(_) => (
                    ErrorCode::Internal,
                    "the terminal backend answered a path that can't be typed".to_owned(),
                ),
            },
            Err(BackendError::UnknownTerminal(_)) => (
                ErrorCode::UnknownTerminal,
                "the host lists no such terminal".to_owned(),
            ),
            Err(BackendError::InvalidRequest(_)) => (
                ErrorCode::InvalidRequest,
                "the terminal has exited".to_owned(),
            ),
            Err(BackendError::RemoteTerminal(_)) => (
                ErrorCode::RemoteTerminal,
                "the terminal is another machine's".to_owned(),
            ),
            Err(error) => (
                ErrorCode::Internal,
                format!("couldn't write the image beside the terminal: {error}"),
            ),
        };
        self.refuse_paste(conn, request, code, why);
    }

    /// A connection ended or broke: its upload is dropped and its count released at once. A
    /// running write finishes, and releases its count then.
    pub(super) fn image_paste_disconnect(&mut self, conn: ConnectionId) {
        self.drop_upload(conn);
    }
}
