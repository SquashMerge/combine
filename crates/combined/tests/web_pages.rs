#![cfg(feature = "test-support")]
//! `WebPages` with no disk and no clock: when a page is read, which version it is at, and what
//! its status says of it.

use combine_protocol::PageHosts;
use combined::core::{
    page_version, PageAsk, PageMade, PagePanel, WebPageRefusal, WebPages, PAGE_CHANGED_MAX,
    PAGE_QUIET_MS, PAGE_WAIT_MAX_MS,
};
use combined::model::{ContentHash, Millis, PageGrant, SpaceId, TrustFile};
use combined::ports::{PageFile, PageProblem, PageScan, PageWrite};
use sha2::{Digest, Sha256};

const KEY: &str = "00000000000000000000000000000000000000000000000000000000000000aa";

fn space() -> SpaceId {
    SpaceId("/work/shop".to_owned())
}

fn file(path: &str, text: &str) -> PageFile {
    PageFile {
        path: path.to_owned(),
        size: text.len() as u64,
        hash: ContentHash(Sha256::digest(text.as_bytes()).into()),
    }
}

/// The pages of one space with one panel, `p`, and the trust.json its writes are made to.
struct Rig {
    pages: WebPages,
    trust: TrustFile,
    now: u64,
    folder: &'static str,
    /// The look under way.
    look: Option<u64>,
    /// The files as last read.
    files: Vec<PageFile>,
}

impl Rig {
    fn new(hosts: &[&str]) -> Rig {
        let mut rig = Rig {
            pages: WebPages::default(),
            trust: TrustFile::empty(),
            now: 10_000,
            folder: "f-1",
            look: None,
            files: Vec::new(),
        };
        rig.hosts(hosts);
        rig
    }

    fn hosts(&mut self, hosts: &[&str]) {
        let hosts = PageHosts::parse(hosts).unwrap();
        self.pages
            .set_space(&space(), vec![("p".to_owned(), hosts)], Millis(self.now));
    }

    fn due(&mut self) -> bool {
        let due = self.pages.take_due(Millis(self.now));
        self.look = due.first().map(|(_, look)| *look).or(self.look);
        !due.is_empty()
    }

    /// A look at the page after some change in its folder.
    fn look(&mut self) {
        self.pages.changed(&space(), "p", Millis(self.now));
        self.now += PAGE_QUIET_MS;
        assert!(self.due());
    }

    /// An agent's create made the page in `folder`.
    fn made(&mut self, folder: &str, hosts: &[&str]) {
        let made = PageMade {
            folder: Some(folder.to_owned()),
            hosts: PageHosts::parse(hosts).unwrap(),
            revoked: false,
        };
        self.pages.made(&space(), "p", made, Millis(self.now));
        self.now += PAGE_QUIET_MS;
    }

    /// The look under way, or a new one, found this.
    fn scanned(&mut self, files: Result<Vec<PageFile>, PageProblem>) {
        if self.look.is_none() {
            self.look();
        }
        let look = self.look.take().unwrap();
        self.scanned_as(look, files);
    }

    fn scanned_as(&mut self, look: u64, files: Result<Vec<PageFile>, PageProblem>) {
        if let Ok(files) = &files {
            self.files.clone_from(files);
        }
        let scan = PageScan {
            folder: Some(self.folder.to_owned()),
            files,
        };
        let (now, key) = (Millis(self.now), Some(KEY.to_owned()));
        self.pages
            .scanned(&space(), "p", look, scan, key, &self.trust, now, 7);
    }

    /// Works out what changed and makes the writes asked for; whether `p` changed.
    fn settle(&mut self) -> bool {
        let changed = self.pages.take_changed(&self.trust);
        for write in self.pages.take_writes() {
            self.write(&write);
        }
        !changed.is_empty()
    }

    fn write(&mut self, write: &PageWrite) {
        self.trust = write.apply(&self.trust).unwrap();
        self.pages.trust_changed(&self.trust);
        self.pages.landed(write, &self.trust);
    }

    fn ask(&self) -> Option<PageAsk> {
        self.pages.status(&space(), "p").unwrap().ask.clone()
    }

    fn version(&self) -> String {
        let status = self.pages.status(&space(), "p").unwrap();
        status.version.clone().unwrap()
    }

    fn click(&mut self, version: &str) -> Result<u64, WebPageRefusal> {
        self.pages.click(&space(), "p", version, false, &self.trust)
    }

    /// What the one click looked at asks for.
    fn clicked(&mut self) -> (u64, Result<PageWrite, WebPageRefusal>) {
        let mut clicks = self.pages.take_clicks(&self.trust, 8);
        assert_eq!(clicks.len(), 1);
        clicks.remove(0)
    }

    /// A click on `version` whose look finds the files as they were: its number and write.
    fn approve(&mut self, version: &str) -> (u64, PageWrite) {
        let click = self.click(version).unwrap();
        assert!(self.due(), "a click has the page looked at at once");
        self.scanned(Ok(self.files.clone()));
        let (id, write) = self.clicked();
        assert_eq!(id, click);
        (id, write.unwrap())
    }

    fn revoke(&mut self) -> (Vec<u64>, Option<PageWrite>) {
        self.pages.revoke(&space(), "p", &self.trust)
    }

    fn refusal(&self, version: &str) -> Option<WebPageRefusal> {
        self.pages
            .version_files(&space(), "p", Some(version), &self.trust)
            .err()
    }
}

#[test]
fn a_page_is_read_once_its_files_rest_or_after_two_seconds() {
    let mut rig = Rig::new(&[]);
    assert!(rig.due(), "a new page is read at once");
    assert!(!rig.due(), "one read at a time");
    rig.scanned(Ok(vec![file("index.html", "1")]));
    assert_eq!(rig.pages.next_deadline(), None);

    let changed = |rig: &mut Rig| rig.pages.changed(&space(), "p", Millis(rig.now));
    changed(&mut rig);
    assert_eq!(
        rig.pages.next_deadline(),
        Some(Millis(rig.now + PAGE_QUIET_MS))
    );
    rig.now += PAGE_QUIET_MS - 1;
    assert!(!rig.due());
    changed(&mut rig);
    rig.now += 1;
    assert!(!rig.due(), "the last change starts the rest again");
    rig.now += PAGE_QUIET_MS - 1;
    assert!(rig.due());

    // A change during a read is read after it.
    changed(&mut rig);
    rig.now += 10 * PAGE_QUIET_MS;
    assert!(!rig.due());
    rig.scanned(Ok(vec![file("index.html", "2")]));
    assert!(rig.due());
    rig.scanned(Ok(vec![file("index.html", "3")]));

    // One that never rests is read after two seconds all the same.
    let start = rig.now;
    changed(&mut rig);
    while rig.now < start + PAGE_WAIT_MAX_MS - 1 {
        rig.now = (rig.now + PAGE_QUIET_MS / 2).min(start + PAGE_WAIT_MAX_MS - 1);
        assert!(!rig.due());
        changed(&mut rig);
    }
    rig.now += 1;
    assert!(rig.due());
}

#[test]
fn the_last_version_stays_while_the_files_have_a_problem() {
    let mut rig = Rig::new(&[]);
    rig.due();
    rig.scanned(Err(PageProblem::NoIndex));
    assert!(rig.settle());
    let status = rig.pages.status(&space(), "p").unwrap().clone();
    assert_eq!((status.version.clone(), status.allowed()), (None, false));
    assert_eq!(
        status.problem.as_deref(),
        Some("page/index.html is missing")
    );
    let problem = Err(WebPageRefusal::Problem(PageProblem::NoIndex));
    assert_eq!(rig.click("v"), problem);
    assert_eq!(rig.refusal("v"), Some(WebPageRefusal::NoVersion));

    rig.scanned(Ok(vec![file("index.html", "1")]));
    rig.settle();
    let version = rig.version();
    rig.scanned(Err(PageProblem::TooLarge));
    assert!(rig.settle(), "the note is told");
    assert_eq!(rig.version(), version);

    // Another folder in its place has none of its files.
    rig.folder = "f-2";
    rig.scanned(Err(PageProblem::NoIndex));
    rig.settle();
    let status = rig.pages.status(&space(), "p").unwrap();
    assert_eq!(status.version, None);
}

/// "A problem" says that the version asked for may load, so it isn't said without that version.
#[test]
fn a_problem_is_only_told_of_a_version_that_is_held_and_allowed() {
    let index = || vec![file("index.html", "1")];
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.due();
    rig.scanned(Ok(index()));
    rig.settle();
    let version = rig.version();
    rig.scanned(Err(PageProblem::NoIndex));
    rig.settle();
    let problem = Some(WebPageRefusal::Problem(PageProblem::NoIndex));
    assert_eq!(rig.refusal(&version), problem);
    assert_eq!(rig.refusal("v"), Some(WebPageRefusal::VersionChanged));

    for revoked in [false, true] {
        let without = if revoked {
            let (_, write) = rig.revoke();
            rig.write(&write.unwrap());
            WebPageRefusal::NotApproved
        } else {
            WebPageRefusal::NoVersion
        };
        // The daemon started again: not looked at yet, and then with the problem.
        let mut again = Rig::new(&[]);
        again.trust = rig.trust.clone();
        assert_eq!(again.refusal(&version), Some(without.clone()));
        again.due();
        again.scanned(Err(PageProblem::NoIndex));
        again.settle();
        assert_eq!(again.refusal(&version), Some(without.clone()));
        // Another folder took the place of the one it was read from.
        again.scanned(Ok(index()));
        again.folder = "f-2";
        again.scanned(Err(PageProblem::NoIndex));
        again.settle();
        assert_eq!(again.refusal(&version), Some(without));
    }
    assert_eq!(rig.refusal(&version), Some(WebPageRefusal::NotApproved));
}

#[test]
fn a_page_whose_files_keep_changing_is_read_again() {
    let mut rig = Rig::new(&[]);
    rig.due();
    rig.scanned(Err(PageProblem::Changing));
    assert_eq!(
        rig.pages.next_deadline(),
        Some(Millis(rig.now + PAGE_QUIET_MS))
    );
}

#[test]
fn an_agents_page_opens_and_a_site_added_outside_asks() {
    let mut rig = Rig::new(&["a.example"]);
    rig.made("f-1", &["a.example"]);
    rig.due();
    rig.scanned(Ok(vec![file("index.html", "1")]));
    rig.settle();
    assert_eq!(rig.ask(), None);
    assert!(rig.trust.page("/work/shop", "p").is_some());

    // The version moves with the sites, without another read of the files.
    let before = rig.version();
    rig.hosts(&["a.example", "b.example"]);
    rig.settle();
    assert_ne!(rig.version(), before);
    assert_eq!(
        rig.version(),
        page_version(
            &PageHosts::parse(&["a.example", "b.example"]).unwrap(),
            &[file("index.html", "1")]
        )
    );
    assert_eq!(
        rig.ask(),
        Some(PageAsk::Sites(vec!["b.example".to_owned()]))
    );

    // The same edit by the agent's tool doesn't ask.
    let wider = PageHosts::parse(&["a.example", "b.example"]).unwrap();
    let set = |rig: &mut Rig, folder| {
        rig.pages
            .sites_set(&space(), "p", folder, &wider, &rig.trust);
        rig.settle();
    };
    for elsewhere in [Some("f-2"), None] {
        set(&mut rig, elsewhere);
        assert!(rig.ask().is_some(), "written in another folder");
    }
    set(&mut rig, Some("f-1"));
    assert_eq!(rig.ask(), None);

    // Dropped by hand and added again, it asks.
    rig.hosts(&["b.example"]);
    rig.settle();
    rig.hosts(&["a.example", "b.example"]);
    rig.settle();
    assert_eq!(
        rig.ask(),
        Some(PageAsk::Sites(vec!["a.example".to_owned()]))
    );
}

#[test]
fn the_status_names_the_files_changed_since_the_allowed_version() {
    let mut rig = Rig::new(&[]);
    rig.due();
    rig.scanned(Ok(vec![
        file("a.js", "1"),
        file("gone.js", "1"),
        file("index.html", "1"),
    ]));
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Found));
    let (click, write) = rig.approve(&rig.version());
    assert_eq!(rig.ask(), Some(PageAsk::Found), "not before it is written");
    rig.write(&write);
    assert!(rig.pages.click_ended(click, true));
    assert!(rig.settle());
    assert_eq!(rig.ask(), None);

    rig.scanned(Ok(vec![
        file("a.js", "2"),
        file("index.html", "1"),
        file("new.js", "1"),
    ]));
    rig.settle();
    let status = rig.pages.status(&space(), "p").unwrap();
    assert_eq!(status.ask, Some(PageAsk::Changed));
    assert_eq!(status.changed, ["a.js", "gone.js", "new.js"]);

    let many: Vec<PageFile> = (0..PAGE_CHANGED_MAX + 3)
        .map(|n| file(&format!("n{n:03}.js"), "1"))
        .collect();
    let mut files = vec![
        file("a.js", "1"),
        file("gone.js", "1"),
        file("index.html", "1"),
    ];
    files.extend(many);
    rig.scanned(Ok(files));
    rig.settle();
    let status = rig.pages.status(&space(), "p").unwrap();
    assert_eq!(
        (status.changed.len(), status.changed_more),
        (PAGE_CHANGED_MAX, 3)
    );
}

#[test]
fn only_the_allowed_version_gives_its_files() {
    let mut rig = Rig::new(&[]);
    rig.due();
    rig.scanned(Ok(vec![file("index.html", "1")]));
    rig.settle();
    let version = rig.version();
    assert_eq!(rig.refusal(&version), Some(WebPageRefusal::NotApproved));
    assert_eq!(rig.refusal("other"), Some(WebPageRefusal::VersionChanged));
    let (click, write) = rig.approve(&version);
    rig.write(&write);
    assert!(rig.pages.click_ended(click, true));
    assert_eq!(rig.refusal(&version), None);

    // A revoke holds before anything is written, and before the status is worked out again.
    let write = rig.revoke().1.unwrap();
    assert_eq!(rig.refusal(&version), Some(WebPageRefusal::NotApproved));
    assert!(rig.settle());
    assert_eq!(rig.ask(), Some(PageAsk::Revoked));
    rig.write(&write);
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Revoked));
    assert!(rig.revoke().1.is_none());

    let gone = SpaceId("/work/other".to_owned());
    let unknown = rig.pages.version_files(&gone, "p", None, &rig.trust);
    assert_eq!(unknown.err(), Some(WebPageRefusal::Unknown));
    rig.pages.set_space(&space(), Vec::new(), Millis(rig.now));
    assert_eq!(rig.pages.take_changed(&rig.trust).len(), 1);
    assert!(rig.pages.status(&space(), "p").is_none());
}

fn index(text: &str) -> Vec<PageFile> {
    vec![file("index.html", text)]
}

#[test]
fn a_revoke_before_the_first_look_stands() {
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.due();
    // No record yet, so nothing to write: the look must remember it.
    assert_eq!(rig.revoke(), (Vec::new(), None));
    rig.scanned(Ok(index("1")));
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Revoked));
    let grant = rig.trust.page("/work/shop", "p").map(|record| record.grant);
    assert_eq!(grant, Some(PageGrant::Revoked));
    // The user can still open it.
    let (click, write) = rig.approve(&rig.version());
    rig.write(&write);
    assert!(rig.pages.click_ended(click, true));
    rig.settle();
    assert_eq!(rig.ask(), None);
}

#[test]
fn a_create_grants_the_folder_and_sites_it_wrote() {
    // The folder was replaced before the first look.
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.folder = "f-2";
    rig.scanned(Ok(index("somebody's")));
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Found));
    // Nor is it granted later, when the first folder is back.
    rig.folder = "f-1";
    rig.scanned(Ok(index("1")));
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Found));

    // An outside edit named a site before the first look.
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.hosts(&["b.example"]);
    rig.scanned(Ok(index("1")));
    rig.settle();
    let sites = PageAsk::Sites(vec!["b.example".to_owned()]);
    assert_eq!(rig.ask(), Some(sites));

    // The agent's own update did.
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.hosts(&["b.example"]);
    let hosts = PageHosts::parse(&["b.example"]).unwrap();
    rig.pages
        .sites_set(&space(), "p", Some("f-1"), &hosts, &rig.trust);
    rig.scanned(Ok(index("1")));
    rig.settle();
    assert_eq!(rig.ask(), None);
}

#[test]
fn a_look_at_a_removed_page_says_nothing_of_the_next_one() {
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.due();
    let old = rig.look.take().unwrap();
    rig.pages.removed(&space(), "p", &rig.trust);
    rig.hosts(&[]);
    rig.made("f-2", &[]);
    rig.scanned_as(old, Ok(index("old")));
    rig.settle();
    assert_eq!(rig.pages.status(&space(), "p").unwrap().version, None);
    assert_eq!(rig.trust.page("/work/shop", "p"), None);
    rig.folder = "f-2";
    rig.scanned(Ok(index("new")));
    rig.settle();
    assert_eq!(rig.ask(), None);
}

#[test]
fn a_page_made_again_under_its_name_has_a_record_of_its_own() {
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &["a.example"]);
    rig.scanned(Ok(index("1")));
    rig.settle();
    assert!(rig.trust.page("/work/shop", "p").is_some());

    // The drop of the first record is still to be written when the second page is looked at.
    rig.pages.removed(&space(), "p", &rig.trust);
    let forget = rig.pages.take_writes();
    rig.hosts(&[]);
    rig.made("f-2", &[]);
    rig.folder = "f-2";
    rig.scanned(Ok(index("2")));
    rig.pages.take_changed(&rig.trust);
    assert_eq!(rig.ask(), None);
    let put = rig.pages.take_writes();
    // Whether the drop can be written or not, the second record can.
    let kept = put[0].apply(&rig.trust).unwrap();
    assert_eq!(kept.page("/work/shop", "p").unwrap().folder, "f-2");
    for write in forget.iter().chain(&put) {
        rig.write(write);
    }
    assert_eq!(rig.trust.page("/work/shop", "p").unwrap().folder, "f-2");
    rig.settle();
    assert_eq!(rig.ask(), None);
}

#[test]
fn a_click_approves_only_what_a_look_after_it_finds() {
    let mut rig = Rig::new(&[]);
    rig.scanned(Ok(index("1")));
    rig.settle();
    let version = rig.version();

    // It changed on disk, and nothing reported it yet.
    rig.click(&version).unwrap();
    assert!(rig.due());
    rig.scanned(Ok(index("2")));
    assert_eq!(rig.clicked().1, Err(WebPageRefusal::VersionChanged));
    rig.settle();

    // A look that was under way at the click doesn't count.
    let version = rig.version();
    rig.look();
    rig.click(&version).unwrap();
    rig.scanned(Ok(index("2")));
    assert!(rig.pages.take_clicks(&rig.trust, 8).is_empty());
    assert!(rig.due());
    rig.scanned(Ok(index("2")));
    assert!(rig.clicked().1.is_ok());

    // Reported changes are waited for.
    rig.pages.changed(&space(), "p", Millis(rig.now));
    rig.click(&version).unwrap();
    assert!(!rig.due());
    rig.now += PAGE_QUIET_MS;
    assert!(rig.due());
    rig.scanned(Ok(index("3")));
    assert_eq!(rig.clicked().1, Err(WebPageRefusal::VersionChanged));
    rig.settle();

    // One that changes during every look is given up, and one with a problem is refused.
    let version = rig.version();
    rig.click(&version).unwrap();
    for _ in 0..3 {
        assert!(rig.pages.take_clicks(&rig.trust, 8).is_empty());
        rig.now += PAGE_QUIET_MS;
        assert!(rig.due());
        rig.pages.changed(&space(), "p", Millis(rig.now));
        rig.scanned(Ok(index("3")));
    }
    let changing = WebPageRefusal::Problem(PageProblem::Changing);
    assert_eq!(rig.clicked().1, Err(changing));
    rig.now += PAGE_QUIET_MS;
    rig.click(&version).unwrap();
    assert!(rig.due());
    rig.scanned(Err(PageProblem::NoIndex));
    let missing = WebPageRefusal::Problem(PageProblem::NoIndex);
    assert_eq!(rig.clicked().1, Err(missing));

    // Its panel went.
    rig.scanned(Ok(index("3")));
    rig.click(&version).unwrap();
    rig.pages.set_space(&space(), Vec::new(), Millis(rig.now));
    assert_eq!(rig.clicked().1, Err(WebPageRefusal::Unknown));
    assert!(rig.trust.pages().is_empty());
}

#[test]
fn a_revoke_ends_the_clicks_before_it() {
    // One that waits for its look, and one whose look is done.
    let mut rig = Rig::new(&[]);
    rig.scanned(Ok(index("1")));
    rig.settle();
    let version = rig.version();
    for looked in [false, true] {
        let click = rig.click(&version).unwrap();
        assert!(rig.due());
        if looked {
            rig.scanned(Ok(index("1")));
        }
        assert_eq!(rig.revoke(), (vec![click], None));
        if !looked {
            rig.scanned(Ok(index("1")));
        }
        assert!(rig.pages.take_clicks(&rig.trust, 8).is_empty());
    }

    // One that is being written.
    let (click, write) = rig.approve(&version);
    let revoke = rig.revoke().1.expect("a write");
    rig.write(&write);
    assert!(!rig.pages.click_ended(click, true));
    assert_eq!(rig.refusal(&version), Some(WebPageRefusal::NotApproved));
    rig.write(&revoke);
    rig.settle();
    assert_eq!(rig.ask(), Some(PageAsk::Revoked));

    // The command line's, made while the click waited for its look.
    let (click, write) = rig.approve(&version);
    rig.write(&write);
    assert!(rig.pages.click_ended(click, true));
    rig.click(&version).unwrap();
    rig.write(&revoke);
    assert!(rig.due());
    rig.scanned(Ok(index("1")));
    assert_eq!(rig.clicked().1, Err(WebPageRefusal::TakenBack));
}

#[test]
fn a_problem_is_not_another_version() {
    let mut rig = Rig::new(&[]);
    rig.made("f-1", &[]);
    rig.scanned(Ok(index("1")));
    rig.settle();
    let version = rig.version();
    assert_eq!(rig.refusal(&version), None);
    rig.scanned(Err(PageProblem::NoIndex));
    let missing = Some(WebPageRefusal::Problem(PageProblem::NoIndex));
    assert_eq!(rig.refusal(&version), missing);
    assert_eq!(rig.refusal("other"), Some(WebPageRefusal::VersionChanged));
    rig.scanned(Ok(index("1")));
    rig.settle();
    assert_eq!(rig.refusal(&version), None);

    // A file that couldn't be read is told, and told again once the page was looked at.
    rig.pages.read_failed(&space(), "p", Millis(rig.now));
    assert!(rig.settle());
    let changing = Some(WebPageRefusal::Problem(PageProblem::Changing));
    assert_eq!(rig.refusal(&version), changing);
    rig.now += PAGE_QUIET_MS;
    assert!(rig.due());
    rig.scanned(Ok(index("1")));
    assert!(rig.settle());
    assert_eq!(rig.refusal(&version), None);
}

/// As in a daemon that has just started, before `trust.json` was read.
#[test]
fn a_plugins_panel_that_nobody_evaluated_yet_may_be_a_page() {
    let mut pages = WebPages::default();
    assert!(!pages.is_plugins(&space(), "p"));
    let now = Some((1, PagePanel::Unsettled(None)));
    pages.plugins.set(&space(), "p", now);
    assert!(pages.is_plugins(&space(), "p"));
    let file = TrustFile::empty();
    let found = pages.version_files(&space(), "p", None, &file);
    assert_eq!(found.unwrap_err(), WebPageRefusal::NoVersion);
    let now = Some((1, PagePanel::NoPage));
    pages.plugins.set(&space(), "p", now);
    assert!(!pages.is_plugins(&space(), "p"));
}
