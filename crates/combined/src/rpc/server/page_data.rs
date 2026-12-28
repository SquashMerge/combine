//! What web pages save (`combine.save`, `combine.load`): this loop checks each request against
//! the page's approval and key, and reads and writes beside itself, one after another for each
//! page. Which page may, core decides (`core/web_pages.rs`), and it is asked again as long as the
//! answer isn't on its way: a page that was revoked meanwhile gets nothing, and saves nothing.
//!
//! A text to save comes in parts, so that a key typed behind it waits for one part and not for all.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use combine_protocol::{
    DaemonMessage, ErrorCode, ErrorMessage, LoadPageData, PageData, PageDataArrived, PageDataPart,
    PageDataSaved, RequestId, SavePageData, PAGE_ASKS_MAX, PAGE_STORE_MAX,
};
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;

use super::web_pages::page_error;
use super::{ConnectionId, PanelOut, Server};
use crate::core::WebPageRefusal;
use crate::model::SpaceId;
use crate::ports::{PageDataError, PageDataStore};

/// The most texts read or written at once.
const RUNNING_MAX: usize = 2;

/// What a connection's page data requests hold.
#[derive(Default)]
pub(super) struct PageDataConn {
    unanswered: usize,
    /// The save whose text is still coming, and how long it will be.
    coming: Option<(Ask, usize)>,
    /// Texts read and not sent yet, each with the page it is for.
    loaded: VecDeque<(Page, PageData)>,
}

/// A page, by the key it asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Page {
    space: SpaceId,
    panel: String,
    key: String,
}

impl Page {
    fn same_panel(&self, other: &Page) -> bool {
        self.space == other.space && self.panel == other.panel
    }
}

impl PageDataConn {
    pub(super) fn ready(&self) -> bool {
        !self.loaded.is_empty()
    }

    /// The next text to send. A text always fits in one frame.
    pub(super) fn next(&mut self) -> Option<DaemonMessage> {
        let (_, part) = self.loaded.pop_front()?;
        self.unanswered = self.unanswered.saturating_sub(1);
        Some(DaemonMessage::PageData(part))
    }
}

struct Ask {
    conn: ConnectionId,
    request: RequestId,
    page: Page,
    /// The text to save; `None` to load.
    save: Option<Vec<u8>>,
}

/// A load or save that ended beside the loop.
pub(super) struct PageDataDone {
    conn: ConnectionId,
    request: RequestId,
    page: Page,
    result: Result<Work, PageDataError>,
}

enum Work {
    Loaded(Option<Vec<u8>>),
    Saved,
}

pub(super) struct PageDataLane {
    store: Arc<dyn PageDataStore>,
    waiting: VecDeque<Ask>,
    /// The pages with a load or save running, each with whether it still may.
    busy: Vec<(Page, Arc<AtomicBool>)>,
    pub(super) running: FuturesUnordered<BoxFuture<'static, PageDataDone>>,
}

impl PageDataLane {
    pub(super) fn new(store: Arc<dyn PageDataStore>) -> PageDataLane {
        PageDataLane {
            store,
            waiting: VecDeque::new(),
            busy: Vec::new(),
            running: FuturesUnordered::new(),
        }
    }

    pub(super) fn store(&self) -> Arc<dyn PageDataStore> {
        Arc::clone(&self.store)
    }

    /// The first request that can start: a page's own are done in the order they came.
    fn take_next(&mut self) -> Option<Ask> {
        if self.busy.len() >= RUNNING_MAX {
            return None;
        }
        let next = self.waiting.iter().position(|ask| {
            let busy = |(page, _): &(Page, _)| page.same_panel(&ask.page);
            !self.busy.iter().any(busy)
        })?;
        self.waiting.remove(next)
    }
}

fn refused(request: RequestId, code: ErrorCode, message: String) -> ErrorMessage {
    ErrorMessage {
        code,
        message,
        request: Some(request),
        attachment: None,
    }
}

impl Server {
    pub(super) fn load_page_data(&mut self, conn: ConnectionId, ask: LoadPageData) {
        let ask = Ask {
            conn,
            request: ask.request,
            page: Page {
                space: SpaceId(ask.space),
                panel: ask.panel,
                key: ask.key,
            },
            save: None,
        };
        if self.count_page_data(&ask) {
            self.page_data.waiting.push_back(ask);
            self.pump_page_data();
        }
    }

    /// Takes in that a text comes. It is saved once it is whole.
    pub(super) fn save_page_data(&mut self, conn: ConnectionId, ask: SavePageData) {
        let request = ask.request;
        let size = usize::try_from(ask.size).unwrap_or(usize::MAX);
        let ask = Ask {
            conn,
            request,
            page: Page {
                space: SpaceId(ask.space),
                panel: ask.panel,
                key: ask.key,
            },
            save: Some(Vec::new()),
        };
        if !self.count_page_data(&ask) {
            return;
        }
        let coming = |state: &super::ConnState| state.page_data.coming.is_some();
        let no = if self.conns.get(&conn).is_some_and(coming) {
            Some("another text is still coming on this connection".to_owned())
        } else if size > PAGE_STORE_MAX {
            Some(PageDataError::TooLarge.to_string())
        } else {
            (size == 0).then(|| PageDataError::NotJson.to_string())
        };
        if let Some(message) = no {
            let error = refused(request, ErrorCode::InvalidRequest, message);
            self.page_data_refused(conn, error);
        } else if let Some(state) = self.conns.get_mut(&conn) {
            state.page_data.coming = Some((ask, size));
        }
    }

    /// Takes the next part of the text that comes. One of a save that was refused is on its way
    /// still when the app hears of it, and is nobody's.
    pub(super) fn page_data_part(&mut self, conn: ConnectionId, part: PageDataPart) {
        let PageDataPart { request, bytes } = part;
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        let coming = state.page_data.coming.take();
        let Some((mut ask, size)) = coming else {
            return;
        };
        if ask.request != request {
            state.page_data.coming = Some((ask, size));
            return;
        }
        let text = ask.save.get_or_insert_default();
        if bytes.is_empty() || bytes.len() > size - text.len() {
            let message = format!("a part of a text of {size} bytes has the wrong size");
            let error = refused(request, ErrorCode::InvalidRequest, message);
            self.page_data_refused(conn, error);
            return;
        }
        text.extend_from_slice(&bytes);
        if text.len() == size {
            self.page_data.waiting.push_back(ask);
            self.pump_page_data();
            return;
        }
        state.page_data.coming = Some((ask, size));
        let bytes = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let arrived = DaemonMessage::PageDataArrived(PageDataArrived { request, bytes });
        self.queue_panel_out(conn, PanelOut::Answer(arrived));
    }

    /// Whether the connection may ask this now. If so it counts as unanswered, and if not it is
    /// answered.
    fn count_page_data(&mut self, ask: &Ask) -> bool {
        if self.page_request_refused(ask.conn, ask.request, &ask.page.space) {
            return false;
        }
        let Some(state) = self.conns.get_mut(&ask.conn).filter(|state| !state.closing) else {
            return false;
        };
        if state.page_data.unanswered >= PAGE_ASKS_MAX {
            let message =
                format!("too many loads and saves of pages at once; the limit is {PAGE_ASKS_MAX}");
            let error = refused(ask.request, ErrorCode::InvalidRequest, message);
            self.queue_panel_out(ask.conn, PanelOut::Error(error));
            return false;
        }
        state.page_data.unanswered += 1;
        true
    }

    /// The folder the page may keep its data in now.
    fn page_data_folder(&self, page: &Page) -> Result<String, WebPageRefusal> {
        let trust = self.trust_file();
        let pages = self.page_lane.pages();
        let folder = pages.data_folder(&page.space, &page.panel, &page.key, &trust);
        folder.map(str::to_owned)
    }

    /// Whether the page may not run any more. Files that are only being read again say nothing.
    fn page_data_ended(&self, page: &Page) -> Option<WebPageRefusal> {
        match self.page_data_folder(page) {
            Ok(_) | Err(WebPageRefusal::NoVersion) => None,
            Err(refusal) => Some(refusal),
        }
    }

    /// Stops what runs, and takes back what was read and isn't sent, for pages that may not run any
    /// more. Called in each turn of the loop, before anything is sent.
    pub(super) fn follow_page_data(&mut self) {
        for (page, may) in &self.page_data.busy {
            if self.page_data_ended(page).is_some() {
                may.store(false, Ordering::SeqCst);
            }
        }
        let mut ended = Vec::new();
        for (conn, state) in &self.conns {
            for (page, part) in &state.page_data.loaded {
                if let Some(refusal) = self.page_data_ended(page) {
                    ended.push((*conn, page_error(&page.panel, part.request, refusal)));
                }
            }
        }
        for (conn, error) in ended {
            if let Some(state) = self.conns.get_mut(&conn) {
                let left = &mut state.page_data.loaded;
                left.retain(|(_, part)| Some(part.request) != error.request);
            }
            self.page_data_refused(conn, error);
        }
    }

    /// Starts what can start. Whether the page may is asked here, just before the work.
    fn pump_page_data(&mut self) {
        while let Some(ask) = self.page_data.take_next() {
            let Ask {
                conn,
                request,
                page,
                save,
            } = ask;
            if !self.conns.contains_key(&conn) && save.is_none() {
                continue;
            }
            let folder = match self.page_data_folder(&page) {
                Ok(folder) => folder,
                Err(refusal) => {
                    let error = page_error(&page.panel, request, refusal);
                    self.page_data_refused(conn, error);
                    continue;
                }
            };
            let may = Arc::new(AtomicBool::new(true));
            self.page_data.busy.push((page.clone(), Arc::clone(&may)));
            let store = self.page_data.store();
            self.page_data.running.push(Box::pin(async move {
                let at = page.clone();
                let work = tokio::task::spawn_blocking(move || {
                    let (space, panel) = (&at.space, &at.panel);
                    let Some(json) = save else {
                        return store.load(space, panel, &folder).map(Work::Loaded);
                    };
                    let may = || may.load(Ordering::SeqCst);
                    let saved = store.save(space, panel, &folder, &json, &may);
                    saved.map(|()| Work::Saved)
                });
                let result = work
                    .await
                    .unwrap_or_else(|_| Err(PageDataError::Io("the work stopped".to_owned())));
                PageDataDone {
                    conn,
                    request,
                    page,
                    result,
                }
            }));
        }
    }

    fn page_data_refused(&mut self, conn: ConnectionId, error: ErrorMessage) {
        if let Some(state) = self.conns.get_mut(&conn) {
            state.page_data.unanswered = state.page_data.unanswered.saturating_sub(1);
        }
        self.queue_panel_out(conn, PanelOut::Error(error));
    }

    pub(super) fn page_data_done(&mut self, done: PageDataDone) {
        let PageDataDone {
            conn,
            request,
            page,
            result,
        } = done;
        let at = self
            .page_data
            .busy
            .iter()
            .position(|(busy, _)| *busy == page);
        let may = at.map(|at| self.page_data.busy.swap_remove(at).1);
        let result = match result {
            // Revoked while it was read, though it may be approved again by now.
            Ok(Work::Loaded(_)) if may.is_some_and(|may| !may.load(Ordering::SeqCst)) => {
                Err(PageDataError::NotAllowed)
            }
            result => result,
        };
        match result {
            Ok(Work::Loaded(found)) => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    let bytes = found.unwrap_or_default();
                    let part = PageData {
                        request,
                        offset: 0,
                        size: bytes.len() as u64,
                        bytes,
                    };
                    state.page_data.loaded.push_back((page, part));
                }
            }
            Ok(Work::Saved) => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.page_data.unanswered = state.page_data.unanswered.saturating_sub(1);
                }
                let saved = DaemonMessage::PageDataSaved(PageDataSaved {
                    request,
                    space: page.space.0,
                    panel: page.panel,
                });
                self.queue_panel_out(conn, PanelOut::Answer(saved));
            }
            Err(error) => {
                let code = match error {
                    PageDataError::Elsewhere | PageDataError::NotAllowed => ErrorCode::NotApproved,
                    PageDataError::TooLarge | PageDataError::NotJson => ErrorCode::InvalidRequest,
                    PageDataError::Broken | PageDataError::NotRegular | PageDataError::Io(_) => {
                        ErrorCode::Internal
                    }
                };
                let error = refused(request, code, error.to_string());
                self.page_data_refused(conn, error);
            }
        }
        self.pump_page_data();
    }
}
