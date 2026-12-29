//! Gets versions of pages from their hosts: the list of a version's files, then the files the
//! cache lacks. A version is handed on only once all of it is there, so parts of two versions
//! never mix. Nothing here sends or waits: the service asks for what is next and says what came.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use combine_protocol::{
    ErrorCode, HostId, PageData, PageFileInfo, PageFiles, PageHosts, PageProblem, RequestId,
};

use super::address::{page_version, sha256_hex, PageRef, Record};
use super::cache::{is_hash, FileCache};
use super::serve::PageFolder;

/// The most file reads waiting at a host, which its daemon allows a connection.
pub const READS_MAX: usize = 8;
/// A page's limits, as the daemon keeps them. Checked again, since they bound this app's memory.
const FILES_MAX: usize = 500;
const FILE_MAX_BYTES: u64 = 10_000_000;
const PAGE_MAX_BYTES: u64 = 20_000_000;

/// Why a plugin's page that comes with a site isn't opened.
pub const PLUGIN_SITES: &str = "the host named sites for a plugin's page, which may reach none";

/// What to ask a host for next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Version {
        page: PageRef,
        version: String,
    },
    File {
        page: PageRef,
        version: String,
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The host lets the version load, and says what it is made of. Its files follow.
    Listed {
        page: PageRef,
        version: String,
        /// Which page this is, of all that were at the panel.
        record: Record,
        hosts: PageHosts,
    },
    Whole {
        page: PageRef,
        version: String,
        record: Record,
        hosts: PageHosts,
        files: PageFolder,
    },
    /// The page is at another version, or not known yet. The host says which by itself.
    Stale(PageRef),
    /// The host can't say just now whether a plugin's page may run.
    Unsettled(PageRef),
    /// The host doesn't let the version load.
    Refused(PageRef),
    /// The page is at the version, which may load, but its files on the host aren't it now.
    Problem {
        page: PageRef,
        version: String,
        key: String,
    },
    Failed {
        page: PageRef,
        reason: String,
    },
}

struct Load {
    serial: u64,
    version: String,
    /// It is a plugin's page.
    plugin: bool,
    /// Whether the version's list was asked for.
    asked: bool,
    listed: Option<Listed>,
}

struct Listed {
    record: Record,
    hosts: PageHosts,
    files: Vec<PageFileInfo>,
    got: BTreeMap<String, Arc<[u8]>>,
    /// The files still to ask for, one of each hash.
    queue: VecDeque<PageFileInfo>,
}

/// A request a host hasn't answered whole. It outlives the load it was made for, since the host
/// still works on it.
struct Pending {
    serial: u64,
    page: PageRef,
    /// The file asked for and what came of it; none for a version's list.
    file: Option<(PageFileInfo, Vec<u8>)>,
}

#[derive(Default)]
pub struct Fetches {
    serial: u64,
    loads: BTreeMap<PageRef, Load>,
    pending: BTreeMap<(HostId, u64), Pending>,
}

/// Checks that a list is `version` of `page` and nothing else; the reason is for the page's tile.
fn check(list: &PageFiles, page: &PageRef, version: &str) -> Result<PageHosts, String> {
    if list.space != page.space || list.panel != page.panel || list.version != version {
        return Err("the host answered for another page or version".to_owned());
    }
    let hosts = PageHosts::parse(&list.hosts).map_err(|error| error.to_string())?;
    if list.edition.is_some() && !list.hosts.is_empty() {
        return Err(PLUGIN_SITES.to_owned());
    }
    let total = list
        .files
        .iter()
        .try_fold(0u64, |total, file| total.checked_add(file.size));
    let paths: BTreeSet<&str> = list.files.iter().map(|file| file.path.as_str()).collect();
    let mut sizes = BTreeMap::new();
    let same_sizes = list
        .files
        .iter()
        .all(|file| *sizes.entry(file.hash.as_str()).or_insert(file.size) == file.size);
    let sound = list.files.len() <= FILES_MAX
        && total.is_some_and(|total| total <= PAGE_MAX_BYTES)
        && paths.len() == list.files.len()
        && list
            .files
            .iter()
            .all(|file| file.size <= FILE_MAX_BYTES && is_hash(&file.hash))
        && same_sizes;
    if !sound {
        return Err("the host sent a list of files that is no page".to_owned());
    }
    if !paths.contains("index.html") {
        return Err("the page has no index.html".to_owned());
    }
    // What was approved is the version, so nothing of the list counts unless it gives just that.
    let files: Vec<(&str, &str)> = list
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.hash.as_str()))
        .collect();
    if page_version(&hosts, &files).as_deref() != Some(version) {
        return Err("the host's list of files and sites isn't the version asked for".to_owned());
    }
    Ok(hosts)
}

impl Fetches {
    /// Starts to get `version` of a page, in place of any other version on its way.
    pub fn start(&mut self, page: &PageRef, version: &str, plugin: bool) {
        self.serial += 1;
        self.loads.insert(
            page.clone(),
            Load {
                serial: self.serial,
                version: version.to_owned(),
                plugin,
                asked: false,
                listed: None,
            },
        );
    }

    pub fn cancel(&mut self, page: &PageRef) {
        self.loads.remove(page);
    }

    /// The version of the page on its way.
    pub fn version(&self, page: &PageRef) -> Option<&str> {
        self.loads.get(page).map(|load| load.version.as_str())
    }

    /// What to ask `host` for now. What was asked goes to [`Self::sent`].
    pub fn next(&mut self, host: &HostId) -> Option<Ask> {
        let reads = self
            .pending
            .iter()
            .filter(|((of, _), pending)| of == host && pending.file.is_some())
            .count();
        let mut loads: Vec<(&PageRef, &mut Load)> = self
            .loads
            .iter_mut()
            .filter(|(page, _)| page.host == *host)
            .collect();
        loads.sort_by_key(|(_, load)| load.serial);
        for (page, load) in loads {
            let (page, version) = (page.clone(), load.version.clone());
            if !load.asked {
                return Some(Ask::Version { page, version });
            }
            let next = load.listed.as_ref().and_then(|listed| listed.queue.front());
            if let Some(file) = next.filter(|_| reads < READS_MAX) {
                let path = file.path.clone();
                return Some(Ask::File {
                    page,
                    version,
                    path,
                });
            }
        }
        None
    }

    /// `ask`, which [`Self::next`] just gave, went to the host as `request`.
    pub fn sent(&mut self, ask: &Ask, request: RequestId) {
        let (Ask::Version { page, .. } | Ask::File { page, .. }) = ask;
        let Some(load) = self.loads.get_mut(page) else {
            return;
        };
        let file = match ask {
            Ask::Version { .. } => {
                load.asked = true;
                None
            }
            Ask::File { .. } => load
                .listed
                .as_mut()
                .and_then(|listed| listed.queue.pop_front())
                .map(|file| (file, Vec::new())),
        };
        self.pending.insert(
            (page.host.clone(), request.0),
            Pending {
                serial: load.serial,
                page: page.clone(),
                file,
            },
        );
    }

    /// The load a request was made for, unless another took its place.
    fn load_of(&mut self, pending: &Pending) -> Option<&mut Load> {
        self.loads
            .get_mut(&pending.page)
            .filter(|load| load.serial == pending.serial)
    }

    fn fail(&mut self, page: PageRef, reason: impl Into<String>) -> Option<Fetched> {
        self.loads.remove(&page);
        Some(Fetched::Failed {
            page,
            reason: reason.into(),
        })
    }

    /// A version's list came. What the cache has of it isn't asked for.
    pub fn listed(&mut self, host: &HostId, list: PageFiles, cache: &FileCache) -> Option<Fetched> {
        let pending = self.pending.remove(&(host.clone(), list.request.0))?;
        let load = self.load_of(&pending)?;
        let (version, plugin) = (load.version.clone(), load.plugin);
        if pending.file.is_some() {
            return self.fail(pending.page, "the host sent a list in place of a file");
        }
        if list.edition.is_some() != plugin {
            // Another kind of page is at the panel now, which the host tells by itself.
            self.loads.remove(&pending.page);
            return Some(Fetched::Stale(pending.page));
        }
        let hosts = match check(&list, &pending.page, &version) {
            Ok(hosts) => hosts,
            Err(reason) => return self.fail(pending.page, reason),
        };
        let mut got = BTreeMap::new();
        let mut queue: VecDeque<PageFileInfo> = VecDeque::new();
        let mut seen = BTreeSet::new();
        for file in &list.files {
            if !seen.insert(file.hash.as_str()) {
                continue;
            }
            match cache.get(&file.hash) {
                Some(bytes) if u64::try_from(bytes.len()) != Ok(file.size) => {
                    return self.fail(pending.page, "the host gave a file's size wrong");
                }
                Some(bytes) => {
                    got.insert(file.hash.clone(), Arc::from(bytes));
                }
                None => queue.push_back(file.clone()),
            }
        }
        let record = Record {
            key: list.key,
            edition: list.edition,
        };
        let load = self.load_of(&pending)?;
        load.listed = Some(Listed {
            record: record.clone(),
            hosts: hosts.clone(),
            files: list.files,
            got,
            queue,
        });
        Some(Fetched::Listed {
            page: pending.page,
            version,
            record,
            hosts,
        })
    }

    /// The version of a page, once every file of it is there. It is handed on once.
    pub fn take_whole(&mut self, page: &PageRef) -> Option<Fetched> {
        let listed = self.loads.get(page)?.listed.as_ref()?;
        let files = listed
            .files
            .iter()
            .map(|file| Some((file.path.clone(), Arc::clone(listed.got.get(&file.hash)?))))
            .collect::<Option<BTreeMap<_, _>>>()?;
        let (record, hosts) = (listed.record.clone(), listed.hosts.clone());
        let load = self.loads.remove(page)?;
        Some(Fetched::Whole {
            page: page.clone(),
            version: load.version,
            record,
            hosts,
            files: PageFolder(files),
        })
    }

    /// A part of a file came.
    pub fn data(&mut self, host: &HostId, data: PageData, cache: &FileCache) -> Option<Fetched> {
        let id = (host.clone(), data.request.0);
        let mut pending = self.pending.remove(&id)?;
        let wanted = self.load_of(&pending).is_some();
        let Some((file, bytes)) = pending.file.as_mut() else {
            if wanted {
                return self.fail(pending.page, "the host sent a file in place of a list");
            }
            return None;
        };
        let came = u64::try_from(data.bytes.len()).unwrap_or(u64::MAX);
        let last = data.offset.saturating_add(came) >= data.size;
        if !wanted {
            // The host sends the rest of a file nobody waits for; its place is taken till then.
            if !last {
                self.pending.insert(id, pending);
            }
            return None;
        }
        let have = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if data.size != file.size
            || data.offset != have
            || have.saturating_add(came) > file.size
            || (came == 0 && !last)
        {
            return self.fail(pending.page, "a file came damaged from the host");
        }
        bytes.extend_from_slice(&data.bytes);
        if !last {
            self.pending.insert(id, pending);
            return None;
        }
        let (hash, bytes) = (file.hash.clone(), std::mem::take(bytes));
        if sha256_hex(&bytes) != hash {
            return self.fail(pending.page, "a file came damaged from the host");
        }
        if let Err(error) = cache.put(&hash, &bytes) {
            eprintln!("a web page's file isn't kept: {error}");
        }
        let load = self.load_of(&pending)?;
        load.listed.as_mut()?.got.insert(hash, Arc::from(bytes));
        self.take_whole(&pending.page)
    }

    /// The version asked for may load, but its files on the host aren't it now.
    pub fn problem(&mut self, host: &HostId, told: PageProblem) -> Option<Fetched> {
        let pending = self.pending.remove(&(host.clone(), told.request.0))?;
        let version = self.load_of(&pending)?.version.clone();
        let page = pending.page;
        if pending.file.is_some() {
            return self.fail(page, "the host answered for a version in place of a file");
        }
        if told.space != page.space || told.panel != page.panel || told.version != version {
            return self.fail(page, "the host answered for another page or version");
        }
        self.loads.remove(&page);
        Some(Fetched::Problem {
            page,
            version,
            key: told.key,
        })
    }

    /// The host refused a request, or ended a file part way.
    pub fn error(
        &mut self,
        host: &HostId,
        request: RequestId,
        code: ErrorCode,
        message: &str,
    ) -> Option<Fetched> {
        let pending = self.pending.remove(&(host.clone(), request.0))?;
        let plugin = self.load_of(&pending)?.plugin;
        let page = pending.page;
        match code {
            // Whether a plugin's page may run can also be unknown, for as long as it takes. A file
            // of it that isn't the approved one stays so until the plugin is installed again.
            ErrorCode::InvalidRequest if plugin => {
                self.loads.remove(&page);
                Some(Fetched::Unsettled(page))
            }
            ErrorCode::PageProblem if plugin => self.fail(page, message),
            ErrorCode::NotSupported if plugin => {
                self.loads.remove(&page);
                Some(Fetched::Refused(page))
            }
            // A host that just started knows no panels yet; it lists them when it does. A problem
            // told so, of a file, names no page, so it isn't a word on whether it may run.
            ErrorCode::VersionChanged
            | ErrorCode::UnknownPanel
            | ErrorCode::UnknownSpace
            | ErrorCode::PageProblem => {
                self.loads.remove(&page);
                Some(Fetched::Stale(page))
            }
            // It hasn't read the page whole yet, and says so when it has.
            ErrorCode::InvalidRequest if pending.file.is_none() => {
                self.loads.remove(&page);
                Some(Fetched::Stale(page))
            }
            ErrorCode::NotApproved => {
                self.loads.remove(&page);
                Some(Fetched::Refused(page))
            }
            _ => self.fail(page, message),
        }
    }

    /// The connection is gone, and with it every answer and every part of a file. The files that
    /// came whole are in the cache. Gives the pages whose version was on its way.
    pub fn disconnected(&mut self, host: &HostId) -> Vec<PageRef> {
        self.pending.retain(|(of, _), _| of != host);
        let pages: Vec<PageRef> = self
            .loads
            .keys()
            .filter(|page| page.host == *host)
            .cloned()
            .collect();
        self.loads.retain(|page, _| page.host != *host);
        pages
    }
}

#[cfg(test)]
mod tests {
    use combined::testing::ShortTempDir;

    use super::*;

    struct Rig {
        fetches: Fetches,
        cache: FileCache,
        host: HostId,
        next: u64,
        _temp: ShortTempDir,
    }

    fn page(panel: &str) -> PageRef {
        PageRef {
            host: HostId("h".to_owned()),
            space: "/s".to_owned(),
            panel: panel.to_owned(),
        }
    }

    impl Rig {
        fn new() -> Rig {
            let temp = ShortTempDir::new();
            Rig {
                fetches: Fetches::default(),
                cache: FileCache::new(&temp.path().join("files")),
                host: HostId("h".to_owned()),
                next: 0,
                _temp: temp,
            }
        }

        /// Sends all there is to send, and gives each ask with its request.
        fn send(&mut self) -> Vec<(u64, Ask)> {
            let mut sent = Vec::new();
            while let Some(ask) = self.fetches.next(&self.host) {
                self.next += 1;
                self.fetches.sent(&ask, RequestId(self.next));
                sent.push((self.next, ask));
            }
            sent
        }

        fn list(&mut self, request: u64, files: &[(&str, &str)]) -> Option<Fetched> {
            let list = list_of(request, files);
            self.fetches.listed(&self.host, list, &self.cache)
        }

        fn part(&mut self, request: u64, offset: u64, size: u64, text: &str) -> Option<Fetched> {
            let data = PageData {
                request: RequestId(request),
                offset,
                size,
                bytes: text.as_bytes().to_vec(),
            };
            self.fetches.data(&self.host, data, &self.cache)
        }
    }

    fn version(files: &[(&str, &str)]) -> String {
        let hashes: Vec<(&str, String)> = files
            .iter()
            .map(|(path, text)| (*path, sha256_hex(text.as_bytes())))
            .collect();
        let hashes: Vec<(&str, &str)> = hashes.iter().map(|(p, h)| (*p, h.as_str())).collect();
        page_version(&PageHosts::default(), &hashes).unwrap()
    }

    fn list_of(request: u64, files: &[(&str, &str)]) -> PageFiles {
        PageFiles {
            request: RequestId(request),
            space: "/s".to_owned(),
            panel: "p".to_owned(),
            version: version(files),
            key: "key".to_owned(),
            edition: None,
            hosts: Vec::new(),
            files: files
                .iter()
                .map(|(path, text)| PageFileInfo {
                    path: (*path).to_owned(),
                    size: text.len() as u64,
                    hash: sha256_hex(text.as_bytes()),
                })
                .collect(),
        }
    }

    fn texts(whole: Option<Fetched>) -> Vec<(String, String)> {
        match whole {
            Some(Fetched::Whole { files, .. }) => files
                .0
                .into_iter()
                .map(|(path, bytes)| (path, String::from_utf8(bytes.to_vec()).unwrap()))
                .collect(),
            other => panic!("not whole: {other:?}"),
        }
    }

    #[test]
    fn a_version_is_handed_on_when_all_of_it_came_and_the_cache_spares_the_rest() {
        let mut rig = Rig::new();
        let p = page("p");
        let files = [("a.js", "same"), ("b.js", "same"), ("index.html", "hello")];
        rig.fetches.start(&p, &version(&files), false);
        let sent = rig.send();
        assert!(matches!(&sent[..], [(1, Ask::Version { .. })]));
        assert!(matches!(rig.list(1, &files), Some(Fetched::Listed { .. })));
        assert_eq!(rig.fetches.take_whole(&p), None);
        let sent = rig.send();
        assert_eq!(sent.len(), 2, "one read for two files with the same bytes");
        assert_eq!(rig.part(2, 0, 4, "same"), None);
        assert_eq!(rig.part(3, 0, 5, "hel"), None);
        let whole = texts(rig.part(3, 3, 5, "lo"));
        assert_eq!(whole.len(), 3);
        assert_eq!(whole[2], ("index.html".to_owned(), "hello".to_owned()));

        let files = [("a.js", "same"), ("empty", ""), ("index.html", "hello")];
        rig.fetches.start(&p, &version(&files), false);
        rig.send();
        rig.list(4, &files);
        let sent = rig.send();
        assert!(matches!(&sent[..], [(5, Ask::File { path, .. })] if path == "empty"));
        assert_eq!(texts(rig.part(5, 0, 0, "")).len(), 3);

        let files = [("index.html", "hello")];
        rig.fetches.start(&p, &version(&files), false);
        rig.send();
        rig.list(6, &files);
        assert!(rig.send().is_empty());
        assert_eq!(texts(rig.fetches.take_whole(&p)).len(), 1);
        assert_eq!(rig.fetches.version(&p), None);
    }

    #[test]
    fn eight_reads_wait_at_a_host_whatever_pages_they_are_for() {
        let mut rig = Rig::new();
        let names: Vec<String> = (0..12).map(|n| format!("f{n}")).collect();
        let mut files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
        files.push(("index.html", "x"));
        rig.fetches.start(&page("p"), &version(&files), false);
        rig.send();
        rig.list(1, &files);
        assert_eq!(rig.send().len(), READS_MAX);
        // Another version takes its place. The reads under way still count, and what they bring
        // is dropped.
        let other = [("index.html", "y")];
        rig.fetches.start(&page("p"), &version(&other), false);
        assert_eq!(rig.send().len(), 1);
        rig.list(10, &other);
        assert!(rig.send().is_empty());
        assert_eq!(rig.part(2, 0, 2, "f"), None);
        assert!(rig.send().is_empty(), "half a file still takes its place");
        assert_eq!(rig.part(2, 1, 2, "0"), None);
        assert_eq!(rig.send().len(), 1);
        assert_eq!(
            texts(rig.part(11, 0, 1, "y")),
            [("index.html".to_owned(), "y".to_owned())]
        );
    }

    #[test]
    fn damaged_files_and_lists_fail_and_refusals_are_told_apart() {
        let index = [("index.html", "hello")];
        for (offset, size, text) in [(1, 5, "hell"), (0, 6, "hello"), (0, 5, "jello"), (0, 5, "")] {
            let mut rig = Rig::new();
            rig.fetches.start(&page("p"), &version(&index), false);
            rig.send();
            rig.list(1, &index);
            rig.send();
            let failed = rig.part(2, offset, size, text);
            assert!(matches!(failed, Some(Fetched::Failed { .. })), "{text}");
        }
        let mut rig = Rig::new();
        rig.fetches
            .start(&page("p"), &version(&[("a.js", "")]), false);
        rig.send();
        assert!(matches!(
            rig.list(1, &[("a.js", "")]),
            Some(Fetched::Failed { .. })
        ));
        for (code, refused) in [
            (ErrorCode::NotApproved, Fetched::Refused(page("p"))),
            (ErrorCode::UnknownPanel, Fetched::Stale(page("p"))),
            (ErrorCode::VersionChanged, Fetched::Stale(page("p"))),
            (ErrorCode::InvalidRequest, Fetched::Stale(page("p"))),
            (ErrorCode::PageProblem, Fetched::Stale(page("p"))),
        ] {
            rig.fetches.start(&page("p"), "v", false);
            let (request, _) = rig.send()[0];
            let host = rig.host.clone();
            let said = rig.fetches.error(&host, RequestId(request), code, "m");
            assert_eq!(said, Some(refused));
        }
        for (version, right) in [("v", true), ("w", false)] {
            rig.fetches.start(&page("p"), "v", false);
            let (request, _) = rig.send()[0];
            let told = PageProblem {
                request: RequestId(request),
                space: page("p").space,
                panel: "p".to_owned(),
                version: version.to_owned(),
                key: "key".to_owned(),
            };
            let host = rig.host.clone();
            let said = rig.fetches.problem(&host, told);
            let problem = Fetched::Problem {
                page: page("p"),
                version: "v".to_owned(),
                key: "key".to_owned(),
            };
            assert_eq!(said == Some(problem), right, "{said:?}");
        }
    }

    #[test]
    fn a_lost_connection_drops_every_part() {
        let mut rig = Rig::new();
        let files = [("a.js", "whole"), ("index.html", "hello")];
        rig.fetches.start(&page("p"), &version(&files), false);
        rig.send();
        rig.list(1, &files);
        rig.send();
        rig.part(2, 0, 5, "whole");
        rig.part(3, 0, 5, "he");
        let host = rig.host.clone();
        assert_eq!(rig.fetches.disconnected(&host), [page("p")]);
        assert_eq!(rig.part(3, 2, 5, "llo"), None);
        rig.fetches.start(&page("p"), &version(&files), false);
        let (request, _) = rig.send()[0];
        rig.list(request, &files);
        let sent = rig.send();
        assert_eq!(sent.len(), 1, "the file that came whole isn't read again");
        assert_eq!(texts(rig.part(sent[0].0, 0, 5, "hello")).len(), 2);
    }

    /// The approval is for one version of one page. A list that is of anything else is worth
    /// nothing, whatever it says it is.
    #[test]
    fn a_list_must_be_the_version_asked_for() {
        type Change = fn(&mut PageFiles);
        let changes: [(&str, Change); 9] = [
            ("another space", |list| list.space = "/other".to_owned()),
            ("another panel", |list| list.panel = "q".to_owned()),
            ("another version", |list| list.version = "0".repeat(64)),
            ("a site more", |list| {
                list.hosts = vec!["evil.example.com".to_owned()];
            }),
            ("every site", |list| list.hosts = vec!["*".to_owned()]),
            ("another file's bytes", |list| {
                list.files[0].hash = sha256_hex(b"other");
            }),
            ("another name", |list| {
                list.files[0].path = "b.js".to_owned();
            }),
            ("a file more", |list| {
                let mut more = list.files[0].clone();
                more.path = "c.js".to_owned();
                list.files.push(more);
            }),
            ("a file less", |list| {
                list.files.remove(0);
            }),
        ];
        let files = [("a.js", "same"), ("index.html", "hello")];
        for (what, change) in changes {
            let mut rig = Rig::new();
            rig.fetches.start(&page("p"), &version(&files), false);
            rig.send();
            let mut list = list_of(1, &files);
            change(&mut list);
            let said = rig.fetches.listed(&rig.host, list, &rig.cache);
            assert!(matches!(said, Some(Fetched::Failed { .. })), "{what}");
            assert!(rig.send().is_empty(), "{what}");
        }
    }

    #[test]
    fn a_size_is_checked_for_what_the_cache_has_and_what_is_there_twice() {
        let files = [("a.js", "same"), ("b.js", "same"), ("index.html", "hello")];
        for (cached, at) in [(true, 0), (true, 2), (false, 1)] {
            let mut rig = Rig::new();
            if cached {
                for (_, text) in files {
                    let hash = sha256_hex(text.as_bytes());
                    rig.cache.put(&hash, text.as_bytes()).unwrap();
                }
            }
            rig.fetches.start(&page("p"), &version(&files), false);
            rig.send();
            let mut list = list_of(1, &files);
            list.files[at].size += 1;
            let said = rig.fetches.listed(&rig.host, list, &rig.cache);
            assert!(matches!(said, Some(Fetched::Failed { .. })), "{at}");
        }
    }

    #[test]
    fn an_answer_of_the_wrong_kind_fails() {
        let files = [("index.html", "hello")];
        let mut rig = Rig::new();
        rig.fetches.start(&page("p"), &version(&files), false);
        rig.send();
        let said = rig.part(1, 0, 5, "hello");
        assert!(matches!(said, Some(Fetched::Failed { .. })));
        rig.fetches.start(&page("p"), &version(&files), false);
        rig.send();
        rig.list(2, &files);
        rig.send();
        let said = rig.list(3, &files);
        assert!(matches!(said, Some(Fetched::Failed { .. })));
    }
}
