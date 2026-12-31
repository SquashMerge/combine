//! The host the test plays: the pages it has, and what they save there.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use combine_app::pages::address::{sha256_hex, PageKey, PageRef, Record};
use combine_app::pages::fetch::Ask;
use combine_app::pages::results::{Pull, Refresh};
use combine_app::pages::sdk;
use combine_app::pages::service::{Decision, FromHost, HostReports, Link};
use combine_protocol::{
    ErrorCode, HostId, PageData, PageFileInfo, PageFiles, PanelResult, RequestId, ResultDescriptor,
    ResultJson, MAX_PAGE_CHUNK,
};

/// A page as its host has it.
#[derive(Clone, Default)]
pub struct HostPage {
    pub version: String,
    pub hosts: Vec<String>,
    pub key: String,
    /// Of a plugin's page only.
    pub edition: Option<String>,
    pub allowed: bool,
    pub files: BTreeMap<String, String>,
    /// The newest result of a plugin's page, and its number.
    pub value: Option<(u64, String)>,
}

/// The host the test plays. It answers each ask at once.
pub struct Host {
    pub pages: Arc<Mutex<BTreeMap<String, HostPage>>>,
    pub reports: HostReports,
    /// The number of the connection to it.
    pub session: Arc<AtomicU64>,
    pub next: AtomicU64,
    pub saved: Arc<Saved>,
}

/// What the pages of the host saved, by panel, and how the host takes what they ask.
#[derive(Default)]
pub struct Saved {
    pub texts: Mutex<BTreeMap<String, String>>,
    pub asked: AtomicUsize,
    /// How often a page asked for a new run of its loader.
    pub refreshed: AtomicUsize,
    /// It answers nothing for now.
    pub silent: AtomicBool,
}

pub fn host() -> HostId {
    HostId("host".to_owned())
}

pub fn page_ref(panel: &str) -> PageRef {
    PageRef {
        host: host(),
        space: "/space".to_owned(),
        panel: panel.to_owned(),
    }
}

impl Link for Host {
    fn ask(&self, ask: &Ask) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        let session = self.session.load(Ordering::Relaxed);
        let (Ask::Version { page, version } | Ask::File { page, version, .. }) = ask;
        let pages = self.pages.lock().unwrap();
        let known = pages.get(&page.panel);
        let Some(known) = known.filter(|known| known.allowed && known.version == *version) else {
            self.reports.send(
                &page.host,
                session,
                FromHost::Error {
                    request,
                    code: ErrorCode::NotApproved,
                    message: "not approved".to_owned(),
                },
            );
            return Some(request);
        };
        match ask {
            Ask::Version { .. } => {
                let files = known.files.iter().map(|(path, text)| PageFileInfo {
                    path: path.clone(),
                    size: text.len() as u64,
                    hash: sha256_hex(text.as_bytes()),
                });
                let files = PageFiles {
                    request,
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    version: version.clone(),
                    key: known.key.clone(),
                    edition: known.edition.clone(),
                    hosts: known.hosts.clone(),
                    files: files.collect(),
                };
                self.reports
                    .send(&page.host, session, FromHost::Files(files));
            }
            Ask::File { path, .. } => {
                self.send(page, request, known.files[path].as_bytes());
            }
        }
        Some(request)
    }

    fn decide(&self, _: &PageRef, _: &Decision) -> Option<RequestId> {
        None
    }

    fn data(&self, page: &PageRef, _: u64, _: &Record, ask: &sdk::Ask) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.saved.asked.fetch_add(1, Ordering::Relaxed);
        if self.saved.silent.load(Ordering::Relaxed) {
            return Some(request);
        }
        let mut texts = self.saved.texts.lock().unwrap();
        match ask {
            sdk::Ask::Save(text) => {
                texts.insert(page.panel.clone(), text.clone());
                self.say(page, FromHost::Decided(request));
            }
            sdk::Ask::Load => {
                let text = texts.get(&page.panel).cloned().unwrap_or_default();
                self.send(page, request, text.as_bytes());
            }
        }
        Some(request)
    }

    // It took the whole text when it was asked.
    fn part(&self, _: &HostId, _: u64, _: RequestId, _: Vec<u8>) -> bool {
        true
    }

    fn result(&self, page: &PageRef, pull: &Pull) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        let pages = self.pages.lock().unwrap();
        let value = pages.get(&page.panel).and_then(|page| page.value.clone());
        let (result_id, value) = value.filter(|(id, _)| *id == pull.result)?;
        let json = format!(r#"{{"type":"combine/page@1","records":[{value}],"errors":[]}}"#);
        let result = PanelResult {
            request,
            space: page.space.clone(),
            panel: page.panel.clone(),
            result_id,
            descriptor_hash: String::new(),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/page@1".to_owned(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new(json).expect("JSON"),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        };
        self.say(page, FromHost::Result(Box::new(result)));
        Some(request)
    }

    fn refresh(&self, page: &PageRef, _: &Refresh) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.saved.refreshed.fetch_add(1, Ordering::Relaxed);
        self.say(page, FromHost::Decided(request));
        Some(request)
    }
}

impl Host {
    fn say(&self, page: &PageRef, said: FromHost) {
        let session = self.session.load(Ordering::Relaxed);
        self.reports.send(&page.host, session, said);
    }

    /// Sends bytes in the parts a host sends them in.
    fn send(&self, page: &PageRef, request: RequestId, bytes: &[u8]) {
        let mut offset = 0;
        loop {
            let end = bytes.len().min(offset + MAX_PAGE_CHUNK);
            let data = PageData {
                request,
                offset: offset as u64,
                size: bytes.len() as u64,
                bytes: bytes[offset..end].to_vec(),
            };
            self.say(page, FromHost::Data(data));
            offset = end;
            if offset == bytes.len() {
                return;
            }
        }
    }
}

pub fn key(panel: &str) -> PageKey {
    PageKey::new(&page_ref(panel), "record")
}
