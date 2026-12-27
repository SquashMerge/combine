#![cfg(feature = "test-support")]
//! `FsPageFiles` on real folders: what a page may hold, its limits, its folder's identity, and
//! that a file is only ever read or removed as the version it belongs to had it. The last tests
//! read pages from a daemon.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod page_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

use combine_protocol::{DaemonMessage, ErrorCode, PageHosts, RequestId, MAX_PAGE_CHUNK};
use combined::adapters::fs::page_files::FsPageFiles;
use combined::core::page_version;
use combined::model::{ContentHash, SpaceId};
use combined::ports::{
    PageFile, PageFiles, PageProblem, PAGE_DEPTH_MAX, PAGE_FILES_MAX, PAGE_FILE_MAX_BYTES,
    PAGE_MAX_BYTES,
};
use combined::testing::ShortTempDir;
use page_support::{create, ok, read_file, PageRig, SlowReader, INDEX};
use sha2::{Digest, Sha256};

struct Page {
    dir: ShortTempDir,
    space: SpaceId,
}

impl Page {
    /// A space with the panel `p`, whose page is one `index.html`.
    fn new() -> Page {
        let dir = ShortTempDir::new();
        let space = SpaceId(dir.path().to_str().unwrap().to_owned());
        let page = Page { dir, space };
        page.write("index.html", "<h1>one</h1>");
        page
    }

    fn panel(&self) -> PathBuf {
        self.dir.path().join(".workspace/panels/p")
    }

    fn at(&self, path: &str) -> PathBuf {
        self.panel().join("page").join(path)
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        let at = self.at(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }

    /// A file of `size` bytes that takes no room on disk.
    fn sized(&self, path: &str, size: u64) {
        self.write(path, "");
        let file = fs::OpenOptions::new().write(true).open(self.at(path));
        file.unwrap().set_len(size).unwrap();
    }

    fn files(&self) -> Result<Vec<PageFile>, PageProblem> {
        FsPageFiles.scan(&self.space, "p").files
    }

    fn paths(&self) -> Vec<String> {
        let files = self.files().unwrap();
        files.into_iter().map(|file| file.path).collect()
    }

    fn folder(&self) -> Option<String> {
        FsPageFiles.scan(&self.space, "p").folder
    }
}

fn hash(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

#[test]
fn a_page_is_its_regular_files_by_path() {
    let page = Page::new();
    page.write("js/app.js", "run()");
    page.write("a b/é.css", "x");
    page.write(".DS_Store", "finder");
    page.write(".git/config", "git");
    page.write("js/.app.js.swp", "editor");
    let files = page.files().unwrap();
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["a b/é.css", "index.html", "js/app.js"]);
    assert_eq!((files[2].size, files[2].hash), (5, hash(b"run()")));
}

#[test]
fn a_page_without_an_index_has_none() {
    let page = Page::new();
    page.write("other.html", "x");
    fs::remove_file(page.at("index.html")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::NoIndex));
    fs::create_dir(page.at("index.html")).unwrap();
    assert_eq!(
        page.files(),
        Err(PageProblem::NotRegular("index.html".to_owned()))
    );
    fs::remove_dir_all(page.at("")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::NoIndex));
    fs::remove_dir_all(page.panel()).unwrap();
    let gone = FsPageFiles.scan(&page.space, "p");
    assert_eq!((gone.folder, gone.files), (None, Err(PageProblem::NoIndex)));
}

#[test]
fn links_and_devices_are_refused_by_name() {
    let secret = ShortTempDir::new();
    fs::write(secret.path().join("key"), "secret").unwrap();

    let page = Page::new();
    symlink(secret.path().join("key"), page.at("key.txt")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::Link("key.txt".to_owned())));

    let page = Page::new();
    symlink(secret.path(), page.at("assets")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::Link("assets".to_owned())));

    // A link within the page is one too.
    let page = Page::new();
    symlink(page.at("index.html"), page.at("home.html")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::Link("home.html".to_owned())));

    let page = Page::new();
    let _socket = UnixListener::bind(page.at("s")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::NotRegular("s".to_owned())));

    // The page's own folder, and the panel's.
    let page = Page::new();
    fs::rename(page.at(""), secret.path().join("page")).unwrap();
    symlink(secret.path().join("page"), page.panel().join("page")).unwrap();
    assert_eq!(page.files(), Err(PageProblem::Link("page".to_owned())));

    let page = Page::new();
    fs::rename(page.panel(), secret.path().join("p")).unwrap();
    symlink(secret.path().join("p"), page.panel()).unwrap();
    let scan = FsPageFiles.scan(&page.space, "p");
    assert_eq!((scan.folder, scan.files), (None, Err(PageProblem::NoIndex)));
}

#[test]
fn names_a_page_cannot_serve_are_refused() {
    for name in ["a\nb.js", "a\\b.js"] {
        let page = Page::new();
        page.write(name, "x");
        assert_eq!(page.files(), Err(PageProblem::BadName), "{name:?}");
    }
    let nested = |depth: usize| "d/".repeat(depth) + "f";
    let page = Page::new();
    page.write(&nested(PAGE_DEPTH_MAX - 1), "x");
    assert_eq!(page.paths().len(), 2);
    page.write(&nested(PAGE_DEPTH_MAX), "x");
    assert_eq!(page.files(), Err(PageProblem::BadName));
}

#[test]
fn the_limits_hold_at_and_one_over() {
    let page = Page::new();
    for n in 1..PAGE_FILES_MAX {
        page.write(&format!("f{n}"), "");
    }
    assert_eq!(page.paths().len(), PAGE_FILES_MAX);
    page.write("one-more", "");
    assert_eq!(page.files(), Err(PageProblem::TooManyFiles));

    let page = Page::new();
    page.sized("big", PAGE_FILE_MAX_BYTES);
    assert_eq!(page.paths(), ["big", "index.html"]);
    page.sized("big", PAGE_FILE_MAX_BYTES + 1);
    assert_eq!(
        page.files(),
        Err(PageProblem::FileTooLarge("big".to_owned()))
    );

    let page = Page::new();
    let index = page.files().unwrap()[0].size;
    page.sized("a", PAGE_FILE_MAX_BYTES);
    page.sized("b", PAGE_MAX_BYTES - PAGE_FILE_MAX_BYTES - index);
    let total: u64 = page.files().unwrap().iter().map(|file| file.size).sum();
    assert_eq!(total, PAGE_MAX_BYTES);
    page.sized("b", PAGE_MAX_BYTES - PAGE_FILE_MAX_BYTES - index + 1);
    assert_eq!(page.files(), Err(PageProblem::TooLarge));
}

#[test]
fn a_folder_keeps_its_identity_until_it_is_made_again() {
    let page = Page::new();
    let first = page
        .folder()
        .expect("this disk says when a folder was made");
    page.write("index.html", "two");
    fs::remove_dir_all(page.at("")).unwrap();
    page.write("index.html", "three");
    assert_eq!(page.folder().as_ref(), Some(&first), "only the page is new");

    fs::remove_dir_all(page.panel()).unwrap();
    page.write("index.html", "three");
    let second = page.folder().unwrap();
    assert_ne!(second, first);

    // A copy is another folder, a move is the same one.
    let copy = page.dir.path().join(".workspace/panels/q");
    fs::create_dir_all(copy.join("page")).unwrap();
    fs::copy(page.at("index.html"), copy.join("page/index.html")).unwrap();
    assert_ne!(FsPageFiles.scan(&page.space, "q").folder.unwrap(), second);
}

#[test]
fn a_version_is_the_sites_and_every_files_path_and_bytes() {
    let none = PageHosts::default();
    let file = |path: &str, text: &str| PageFile {
        path: path.to_owned(),
        size: text.len() as u64,
        hash: hash(text.as_bytes()),
    };
    let base = page_version(&none, &[file("index.html", "a")]);
    assert_eq!(base, page_version(&none, &[file("index.html", "a")]));
    let sites = PageHosts::parse(&["a.example"]).unwrap();
    let mut versions = vec![
        base,
        page_version(&none, &[file("index.html", "b")]),
        page_version(&none, &[file("index.htm", "a")]),
        page_version(&none, &[file("b", ""), file("index.html", "a")]),
        page_version(&sites, &[file("index.html", "a")]),
        page_version(&PageHosts::Any, &[file("index.html", "a")]),
    ];
    versions.sort();
    versions.dedup();
    assert_eq!(versions.len(), 6);
}

#[test]
fn a_file_is_read_and_removed_only_as_it_was_found() {
    let page = Page::new();
    page.write("js/app.js", "run()");
    page.write("js/lib/x.js", "x");
    let files = page.files().unwrap();
    let app = &files[1];
    let folder = FsPageFiles.folder(&page.space, "p").unwrap();
    assert_eq!(
        FsPageFiles.scan(&page.space, "p").folder,
        Some(folder.clone())
    );
    let read = || FsPageFiles.read(&page.space, "p", &folder, app);
    assert_eq!(read().as_deref(), Some(&b"run()"[..]));

    // The same size, a longer one, a link to the same bytes, and none.
    page.write("js/app.js", "nur()");
    assert_eq!(read(), None);
    page.write("js/app.js", "run() ");
    assert_eq!(read(), None);
    page.write("js/copy.js", "run()");
    fs::remove_file(page.at("js/app.js")).unwrap();
    symlink(page.at("js/copy.js"), page.at("js/app.js")).unwrap();
    assert_eq!(read(), None);
    fs::remove_file(page.at("js/app.js")).unwrap();
    assert_eq!(read(), None);
    let outside = PageFile {
        path: "../panel.json".to_owned(),
        ..app.clone()
    };
    fs::write(page.panel().join("panel.json"), "run()").unwrap();
    assert_eq!(FsPageFiles.read(&page.space, "p", &folder, &outside), None);

    // What was written since the scan stays, with the folders it is in.
    FsPageFiles.remove(&page.space, "p", &files);
    assert!(page.at("js/copy.js").exists());
    assert!(!page.at("index.html").exists() && !page.at("js/lib").exists());
    assert!(page.panel().join("panel.json").exists());

    fs::remove_file(page.panel().join("panel.json")).unwrap();
    fs::remove_file(page.at("js/copy.js")).unwrap();
    page.write("index.html", "x");
    page.write("a/b/c/d.js", "x");
    let files = page.files().unwrap();
    FsPageFiles.remove(&page.space, "p", &files);
    assert!(!page.panel().exists(), "nothing is left of it");

    // A folder with a dot name is no part of the page, so it isn't touched, empty or not.
    page.write("index.html", "x");
    fs::create_dir_all(page.at(".cache/empty")).unwrap();
    let files = page.files().unwrap();
    FsPageFiles.remove(&page.space, "p", &files);
    assert!(page.at(".cache/empty").is_dir());
}

#[test]
fn a_file_is_read_only_in_the_folder_that_was_approved() {
    let page = Page::new();
    page.write("index.html", "x");
    let files = page.files().unwrap();
    let folder = FsPageFiles.folder(&page.space, "p").unwrap();
    let read = |folder: &str| FsPageFiles.read(&page.space, "p", folder, &files[0]);
    assert!(read(&folder).is_some());
    assert_eq!(read("1-2-3"), None);

    // The same bytes in a folder that took its place.
    fs::rename(page.panel(), page.panel().with_file_name("old")).unwrap();
    page.write("index.html", "x");
    assert_eq!(page.files().unwrap(), files);
    assert_eq!(read(&folder), None);
}

#[test]
fn a_random_key_is_64_hex_digits_and_new_each_time() {
    let key = FsPageFiles.random_key().unwrap();
    assert!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(FsPageFiles.random_key().unwrap(), key);
}

/// Enough parts that the socket's buffers can't hold what comes after the first one.
fn big() -> Vec<u8> {
    (0..8 * MAX_PAGE_CHUNK).map(|at| (at / 251) as u8).collect()
}

#[test]
fn only_one_version_of_the_page() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    app.opens();
    project.write("data/big.bin", big());
    let first = app.page(|page| page.files == 2 && page.ask.is_none());
    let version = first.version.unwrap();

    // A file comes whole, and only by a path the version has.
    assert_eq!(app.read(&version, "index.html").unwrap(), INDEX.as_bytes());
    assert!(app.read(&version, "data/big.bin").unwrap() == big());
    for path in [
        "",
        "..",
        "../panel.json",
        "data/../index.html",
        "data",
        "/index.html",
        "nothing.js",
    ] {
        let refused = app.read(&version, path);
        assert_eq!(refused, Err(ErrorCode::InvalidRequest), "{path:?}");
    }

    // It changes between two parts: nothing of the new version is sent as the old one.
    let mut slow = SlowReader::open(&rig);
    let read = read_file(RequestId(1), &project.space.0, &version, "data/big.bin");
    slow.send(&read);
    let DaemonMessage::PageData(part) = slow.next() else {
        panic!("expected the first part");
    };
    assert!((part.offset, part.bytes.len()) == (0, MAX_PAGE_CHUNK));
    project.write("data/big.bin", "small now");
    let second = app.page(|page| page.version.as_ref() != Some(&version));
    let (got, code) = slow.until_error();
    assert_eq!(code, ErrorCode::VersionChanged);
    assert!(got < big().len() as u64);
    let refused = app.read(&version, "index.html");
    assert_eq!(refused, Err(ErrorCode::VersionChanged), "the old version");
    let version = second.version.unwrap();
    assert_eq!(app.read(&version, "data/big.bin").unwrap(), b"small now");

    // A link out, a file that is too big: the last version stays, and says why.
    let link = project.panel().join("page/link.js");
    symlink("/etc/hosts", &link).unwrap();
    let refused = app.page(|page| page.problem.is_some());
    assert_eq!(refused.version.as_ref(), Some(&version));
    assert!(refused.problem.unwrap().contains("link.js"));
    fs::remove_file(link).unwrap();
    app.page(|page| page.problem.is_none());
    project.write("huge.bin", "");
    let huge = project.panel().join("page/huge.bin");
    let file = fs::OpenOptions::new().write(true).open(&huge).unwrap();
    file.set_len(PAGE_FILE_MAX_BYTES + 1).unwrap();
    let refused = app.page(|page| page.problem.is_some());
    assert!(refused.problem.unwrap().contains("huge.bin"));
    fs::remove_file(huge).unwrap();
    app.page(|page| page.problem.is_none());

    // With no index.html the last version stays too, and none of its files that is gone is sent.
    fs::remove_file(project.panel().join("page/index.html")).unwrap();
    let kept = app.page(|page| page.problem.is_some());
    let kept = kept.version.unwrap();
    // The answer names the page: the same files could be another one's.
    let DaemonMessage::PageProblem(told) = app.version(&kept) else {
        panic!("expected its problem");
    };
    assert_eq!(told.version, kept);
    assert_eq!(told.key, rig.record(&project).unwrap().key);
    let refused = app.read(&kept, "index.html");
    assert_eq!(refused, Err(ErrorCode::PageProblem));
    // Put back as it was, it is the same version again.
    project.write("index.html", INDEX);
    let back = app.page(|page| page.problem.is_none());
    assert_eq!(back.version.as_ref(), Some(&kept));
    assert_eq!(app.read(&kept, "index.html").unwrap(), INDEX.as_bytes());
}

#[test]
fn a_connection_waits_for_eight_files_at_most() {
    let rig = PageRig::new();
    let project = rig.project();
    let mut agent = rig.agent(&project);
    let mut app = rig.app(&project);
    ok(create(&mut agent, &[]));
    app.opens();
    project.write("big.bin", big());
    let page = app.page(|page| page.files == 2 && page.ask.is_none());
    let version = page.version.unwrap();

    let mut slow = SlowReader::open(&rig);
    for request in 1..=9 {
        let ask = read_file(RequestId(request), &project.space.0, &version, "big.bin");
        slow.send(&ask);
    }
    let refused = loop {
        match slow.next() {
            DaemonMessage::PageData(part) => assert_eq!(part.request, RequestId(1)),
            DaemonMessage::Error(error) => break error,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(refused.request, Some(RequestId(9)));
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
}
