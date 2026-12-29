//! The web pages of the spaces' panels: which version each is at, when its files are read again,
//! and whether it may load (SPEC.md, Agent interface: panels). Pure: the caller runs the scans
//! and the writes asked for, and hands back what they found. Whoever asks about a panel's page asks
//! here, also about one that a plugin's panel draws, which `plugin_pages.rs` decides.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use combine_protocol::{PageHosts, PagePlugin};
use sha2::{Digest, Sha256};

use super::page_trust::{
    page_clicked, page_made, page_narrowed, page_sites_set, page_standing, PageAsk,
    PageClickRefusal, PageNow, PageRecords, PageStanding,
};
use super::plugin_pages::{plugin_data_file, PageRun, PageStore, PluginPages};
use crate::model::{ContentHash, Millis, PageGrant, PageRecord, SpaceId, TrustFile};
use crate::ports::{DataPlace, PageFile, PageProblem, PageScan, PageWrite, PAGE_DATA_FILE};

/// How long a page's files must rest before they are read.
pub const PAGE_QUIET_MS: u64 = 300;
/// How long a page that keeps changing can put the read off.
pub const PAGE_WAIT_MAX_MS: u64 = 2_000;
/// The most names of changed files a page's status lists, and the most bytes they take.
pub const PAGE_CHANGED_MAX: usize = 20;
const PAGE_CHANGED_MAX_BYTES: usize = 1_024;

/// The version of a page: a hash over its sites and the path and bytes of each of its files,
/// which must be sorted by path.
pub fn page_version(hosts: &PageHosts, files: &[PageFile]) -> String {
    let mut text = Sha256::new();
    // Every part has its length before it, so no two pages give the same text.
    let mut part = |bytes: &[u8]| {
        text.update((bytes.len() as u64).to_be_bytes());
        text.update(bytes);
    };
    part(b"combine page 1");
    let hosts = hosts.to_list();
    part(&(hosts.len() as u64).to_be_bytes());
    for host in &hosts {
        part(host.as_bytes());
    }
    for file in files {
        part(file.path.as_bytes());
        part(&file.hash.0);
    }
    ContentHash(text.finalize().into()).to_hex()
}

/// A page an agent's `create_panel` wrote: what its approval is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageMade {
    /// The identity of the folder the create wrote in; `None` when the disk gives none.
    pub folder: Option<String>,
    pub hosts: PageHosts,
    /// The user revoked the page before it was first read.
    pub revoked: bool,
}

/// A user's click that waits for a look at the page made after it.
#[derive(Debug)]
struct Click {
    id: u64,
    version: String,
    changes: bool,
    /// The page was revoked already when the user clicked.
    revoked: bool,
    /// A look that started after the click is under way or done.
    looked: bool,
    tries: u32,
}

/// Someone who waits for a look at the page made after they asked, for what it is now.
#[derive(Debug)]
struct Asked {
    id: u64,
    looked: bool,
    tries: u32,
}

/// The files of a page as last read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Good {
    folder: Option<String>,
    files: Arc<Vec<PageFile>>,
    version: String,
}

#[derive(Debug, Default)]
struct Page {
    hosts: PageHosts,
    good: Option<Good>,
    problem: Option<PageProblem>,
    /// The first and the last change since the last read started.
    changed: Option<(Millis, Millis)>,
    /// The number of the look under way. The end of any other look is of a panel that is gone.
    reading: Option<u64>,
    /// The first good read of a page an agent just made makes its record, when it is of the
    /// folder the create wrote in.
    made: Option<PageMade>,
    clicks: Vec<Click>,
    asked: Vec<Asked>,
    /// The version last allowed to load, while the daemon has run, to say what changed since.
    allowed: Option<(String, Arc<Vec<PageFile>>)>,
}

impl Page {
    fn due(&self) -> Option<Millis> {
        if self.reading.is_some() {
            return None;
        }
        let Some((first, last)) = self.changed else {
            // They wait for no rest: nothing is known to have changed.
            let waits = !self.clicks.is_empty() || !self.asked.is_empty();
            return waits.then_some(Millis(0));
        };
        Some(
            last.saturating_add(Millis(PAGE_QUIET_MS))
                .min(first.saturating_add(Millis(PAGE_WAIT_MAX_MS))),
        )
    }

    fn bump(&mut self, now: Millis) {
        let first = self.changed.map_or(now, |(first, _)| first);
        self.changed = Some((first, now));
    }

    fn now(&self) -> Option<PageNow<'_>> {
        let good = self.good.as_ref()?;
        Some(PageNow {
            folder: good.folder.as_deref(),
            hosts: &self.hosts,
            version: &good.version,
        })
    }
}

/// One page as the daemon tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPageStatus {
    pub hosts: PageHosts,
    /// The version its files were last read whole at; `None` before the first good read.
    pub version: Option<String>,
    pub files: usize,
    pub size: u64,
    /// Why it waits for the user; `None` when it may load, or has no version yet.
    pub ask: Option<PageAsk>,
    /// An agent of this host made it, or the user allowed its changes.
    pub made_here: bool,
    /// The files that differ from the version last allowed, when the daemon saw that one.
    pub changed: Vec<String>,
    /// How many more than `changed` lists.
    pub changed_more: usize,
    /// Why its files, as they are now, aren't the version.
    pub problem: Option<String>,
    /// The record's random value, once this folder has a record. A plugin's page has one made from
    /// its folder and owner.
    pub key: Option<String>,
    /// Set for a plugin's page.
    pub plugin: Option<PagePlugin>,
}

impl WebPageStatus {
    /// Whether the version may load.
    pub fn allowed(&self) -> bool {
        self.version.is_some() && self.ask.is_none()
    }
}

/// Why a request about a page's version is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebPageRefusal {
    /// The space has no such page.
    Unknown,
    /// Its files haven't been read whole yet.
    NoVersion,
    /// The page isn't at the version asked for.
    VersionChanged,
    /// The version waits for the user.
    NotApproved,
    /// The version has no such file.
    NoFile,
    /// The disk gives the folder no identity, so no approval can hold.
    NoIdentity,
    /// The page is at that version, but its files, as they are now, aren't it.
    Problem(PageProblem),
    /// No random value could be had for the record.
    NoKey,
    /// It is a plugin's page, and its panel isn't approved, or its plugin can't be used.
    PanelNotApproved,
    /// The page was revoked after the click.
    TakenBack,
    /// A file in the plugin store isn't the approved one any more.
    CopyChanged,
}

/// The files of a version that may load.
#[derive(Debug, Clone, Copy)]
pub struct VersionFiles<'a> {
    pub version: &'a str,
    /// The identity of the folder the approval is for.
    pub folder: &'a str,
    /// The approval's own random value.
    pub key: &'a str,
    /// Which approved install a plugin's page is of, `None` for an agent's.
    pub edition: Option<&'a str>,
    pub files: &'a Arc<Vec<PageFile>>,
    /// Where the files of a plugin's page are. An agent's are in the panel's folder.
    pub store: Option<&'a PageStore>,
}

/// How often a click's look is made again when the page changed during it.
const CLICK_TRIES: u32 = 3;

type PageKey = (SpaceId, String);

/// The pages of every space.
#[derive(Debug, Default)]
pub struct WebPages {
    pages: BTreeMap<PageKey, Page>,
    records: PageRecords,
    writes: Vec<PageWrite>,
    /// The pages whose status may differ from the last one told.
    stale: BTreeSet<PageKey>,
    told: BTreeMap<PageKey, WebPageStatus>,
    looks: u64,
    /// Clicks whose look is done, with the random value it brought.
    looked: Vec<(PageKey, Click, Option<String>)>,
    /// Clicks that approve nothing.
    refused: Vec<(u64, WebPageRefusal)>,
    asks: u64,
    /// The asks whose look is done.
    fresh: Vec<u64>,
    /// The pages that panels of plugins draw.
    pub plugins: PluginPages,
}

impl WebPages {
    /// Whether a plugin's panel draws this page, or may: nobody knows before it was evaluated.
    pub fn is_plugins(&self, space: &SpaceId, panel: &str) -> bool {
        self.plugins.status(space, panel).is_some()
            || self.plugins.page_run(space, panel) == Some(&PageRun::Unknown)
    }

    /// Drops what is known of a page whose panel is gone.
    fn drop_page(&mut self, at: PageKey) {
        if let Some(page) = self.pages.remove(&at) {
            let clicks = page.clicks.iter();
            self.refused
                .extend(clicks.map(|click| (click.id, WebPageRefusal::Unknown)));
            self.fresh.extend(page.asked.iter().map(|ask| ask.id));
        }
        self.stale.insert(at);
    }

    /// Sets which panels of the space are pages, with the sites each names. A new page is read
    /// at once.
    pub fn set_space(&mut self, space: &SpaceId, pages: Vec<(String, PageHosts)>, now: Millis) {
        let names: BTreeSet<&String> = pages.iter().map(|(panel, _)| panel).collect();
        let gone: Vec<PageKey> = self
            .pages
            .keys()
            .filter(|(of, panel)| of == space && !names.contains(panel))
            .cloned()
            .collect();
        for key in gone {
            self.drop_page(key);
        }
        for (panel, hosts) in pages {
            let key = (space.clone(), panel);
            match self.pages.get_mut(&key) {
                Some(page) if page.hosts == hosts => continue,
                Some(page) => {
                    if let Some(good) = &mut page.good {
                        good.version = page_version(&hosts, &good.files);
                    }
                    page.hosts = hosts;
                }
                None => {
                    // Far enough back that the read is due now.
                    let since = Millis(now.0.saturating_sub(PAGE_WAIT_MAX_MS));
                    let page = Page {
                        hosts,
                        changed: Some((since, since)),
                        ..Page::default()
                    };
                    self.pages.insert(key.clone(), page);
                }
            }
            self.stale.insert(key);
        }
    }

    /// Something in the page's folder changed.
    pub fn changed(&mut self, space: &SpaceId, panel: &str, now: Millis) {
        if let Some(page) = self.pages.get_mut(&(space.clone(), panel.to_owned())) {
            page.bump(now);
        }
    }

    /// Anything in the space's panel folders may have changed.
    pub fn all_changed(&mut self, space: &SpaceId, now: Millis) {
        for ((of, _), page) in &mut self.pages {
            if of == space {
                page.bump(now);
            }
        }
    }

    /// The panel is one an agent's `create_panel` just wrote.
    pub fn made(&mut self, space: &SpaceId, panel: &str, made: PageMade, now: Millis) {
        if let Some(page) = self.pages.get_mut(&(space.clone(), panel.to_owned())) {
            page.made = Some(made);
            page.bump(now);
        }
    }

    /// The pages whose files are to be read now, each with the number of the look, and answered
    /// with [`WebPages::scanned`].
    pub fn take_due(&mut self, now: Millis) -> Vec<(PageKey, u64)> {
        let mut due = Vec::new();
        for (key, page) in &mut self.pages {
            if page.due().is_some_and(|at| at <= now) {
                page.changed = None;
                self.looks += 1;
                page.reading = Some(self.looks);
                for click in &mut page.clicks {
                    click.looked = true;
                }
                for ask in &mut page.asked {
                    ask.looked = true;
                }
                due.push((key.clone(), self.looks));
            }
        }
        due
    }

    /// When [`WebPages::take_due`] next has something.
    pub fn next_deadline(&self) -> Option<Millis> {
        self.pages.values().filter_map(Page::due).min()
    }

    /// The look `look` at the page's files ended. `key` is a fresh random value, used when the
    /// look makes a record.
    #[allow(clippy::too_many_arguments)]
    pub fn scanned(
        &mut self,
        space: &SpaceId,
        panel: &str,
        look: u64,
        scan: PageScan,
        key: Option<String>,
        file: &TrustFile,
        now: Millis,
        wall_ms: u64,
    ) {
        let at = (space.clone(), panel.to_owned());
        let page = self.pages.get_mut(&at);
        let Some(page) = page.filter(|page| page.reading == Some(look)) else {
            return;
        };
        page.reading = None;
        // What was made is another folder than the one there now.
        if page.made.as_ref().is_some_and(|made| {
            made.folder.is_none() || scan.folder.is_some() && scan.folder != made.folder
        }) {
            page.made = None;
        }
        match scan.files {
            Ok(files) => {
                page.problem = None;
                page.good = Some(Good {
                    folder: scan.folder,
                    version: page_version(&page.hosts, &files),
                    files: Arc::new(files),
                });
            }
            Err(problem) => {
                if problem == PageProblem::Changing {
                    page.bump(now);
                }
                // The last version stays, but only of this folder: one that was replaced has
                // none of its files.
                if page
                    .good
                    .as_ref()
                    .is_some_and(|good| good.folder != scan.folder)
                {
                    page.good = None;
                }
                page.problem = Some(problem);
            }
        }
        if let (Some(made), Some(good), None) = (&page.made, &page.good, &page.problem) {
            let as_made = PageNow {
                folder: made.folder.as_deref(),
                hosts: &made.hosts,
                version: &good.version,
            };
            if let Some(key) = &key {
                let record = page_made(&space.0, panel, &as_made, key.clone(), wall_ms);
                if let Some(mut record) = record {
                    if made.revoked {
                        record.grant = PageGrant::Revoked;
                    }
                    self.writes.push(self.records.hold(file, record));
                }
                page.made = None;
            } else {
                // No random value could be had: the page is read again for another.
                page.bump(now);
            }
        }
        for mut click in std::mem::take(&mut page.clicks) {
            if !click.looked {
                page.clicks.push(click);
            } else if let Some(problem) = &page.problem {
                self.refused
                    .push((click.id, WebPageRefusal::Problem(problem.clone())));
            } else if page.changed.is_none() {
                self.looked.push((at.clone(), click, key.clone()));
            } else if click.tries + 1 < CLICK_TRIES {
                // It changed during the look, so what was found may be gone already.
                click.tries += 1;
                click.looked = false;
                page.clicks.push(click);
            } else {
                self.refused
                    .push((click.id, WebPageRefusal::Problem(PageProblem::Changing)));
            }
        }
        let resting = page.changed.is_none();
        for mut ask in std::mem::take(&mut page.asked) {
            ask.tries += u32::from(ask.looked);
            if ask.looked && (resting || ask.tries >= CLICK_TRIES) {
                self.fresh.push(ask.id);
            } else {
                ask.looked = false;
                page.asked.push(ask);
            }
        }
        self.stale.insert(at);
    }

    /// Looks at the page as it is now, after changes nobody may have told of yet. The number
    /// answered is in [`WebPages::take_fresh`] once that is done.
    pub fn look(&mut self, space: &SpaceId, panel: &str) -> Result<u64, WebPageRefusal> {
        let page = self
            .pages
            .get_mut(&(space.clone(), panel.to_owned()))
            .ok_or(WebPageRefusal::Unknown)?;
        self.asks += 1;
        page.asked.push(Asked {
            id: self.asks,
            looked: false,
            tries: 0,
        });
        Ok(self.asks)
    }

    /// The looks that are done. The page may be gone or have a problem.
    pub fn take_fresh(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.fresh)
    }

    /// A file of the version isn't what it was any more, or its folder isn't: the page is read
    /// again, and says so until then.
    pub fn read_failed(&mut self, space: &SpaceId, panel: &str, now: Millis) {
        let at = (space.clone(), panel.to_owned());
        if let Some(page) = self.pages.get_mut(&at) {
            page.problem = Some(PageProblem::Changing);
            page.bump(now);
            self.stale.insert(at);
        }
    }

    /// Applies trust.json as it is now to every page.
    pub fn trust_changed(&mut self, file: &TrustFile) {
        self.records.settle(file);
        self.stale.extend(self.pages.keys().cloned());
    }

    /// An agent's `update_panel` wrote the page's sites in `folder`.
    pub fn sites_set(
        &mut self,
        space: &SpaceId,
        panel: &str,
        folder: Option<&str>,
        hosts: &PageHosts,
        file: &TrustFile,
    ) {
        let at = (space.clone(), panel.to_owned());
        let made = self.pages.get_mut(&at).and_then(|page| page.made.as_mut());
        if let Some(made) = made.filter(|made| folder.is_some() && made.folder.as_deref() == folder)
        {
            made.hosts = hosts.clone();
            return;
        }
        let next = self
            .records
            .get(file, &space.0, panel)
            .and_then(|record| page_sites_set(record, folder, hosts));
        if let Some(next) = next {
            self.writes.push(self.records.hold(file, next));
            self.stale.insert(at);
        }
    }

    /// The panel was removed, so its record goes with it.
    pub fn removed(&mut self, space: &SpaceId, panel: &str, file: &TrustFile) {
        self.writes
            .extend(self.records.forget(file, &space.0, panel));
        self.drop_page((space.clone(), panel.to_owned()));
    }

    /// A user's click on `version`. The page is looked at first, and the click is then in
    /// [`WebPages::take_clicks`] under the number answered.
    pub fn click(
        &mut self,
        space: &SpaceId,
        panel: &str,
        version: &str,
        changes: bool,
        file: &TrustFile,
    ) -> Result<u64, WebPageRefusal> {
        let page = self
            .pages
            .get_mut(&(space.clone(), panel.to_owned()))
            .ok_or(WebPageRefusal::Unknown)?;
        let good = page
            .good
            .as_ref()
            .ok_or_else(|| no_version(&page.problem))?;
        if good.version != version {
            return Err(WebPageRefusal::VersionChanged);
        }
        let id = self.records.clicked();
        page.clicks.push(Click {
            id,
            version: version.to_owned(),
            changes,
            revoked: is_revoked(self.records.get(file, &space.0, panel)),
            looked: false,
            tries: 0,
        });
        Ok(id)
    }

    /// The clicks whose page was looked at, each with the write it asks for. Nothing is allowed
    /// until that is written and [`WebPages::click_ended`] is told.
    pub fn take_clicks(
        &mut self,
        file: &TrustFile,
        wall_ms: u64,
    ) -> Vec<(u64, Result<PageWrite, WebPageRefusal>)> {
        let refused = std::mem::take(&mut self.refused).into_iter();
        let mut ended: Vec<_> = refused.map(|(id, why)| (id, Err(why))).collect();
        for (at, click, key) in std::mem::take(&mut self.looked) {
            let record = self.clicked(&at, &click, key, file, wall_ms);
            let write = record.map(|record| self.records.approve(file, click.id, record));
            ended.push((click.id, write));
        }
        ended
    }

    fn clicked(
        &self,
        at: &PageKey,
        click: &Click,
        key: Option<String>,
        file: &TrustFile,
        wall_ms: u64,
    ) -> Result<PageRecord, WebPageRefusal> {
        let page = self.pages.get(at).ok_or(WebPageRefusal::Unknown)?;
        let now = page.now().ok_or(WebPageRefusal::NoVersion)?;
        let (space, panel) = (&at.0 .0, &at.1);
        let record = self.records.get(file, space, panel);
        if is_revoked(record) && !click.revoked {
            return Err(WebPageRefusal::TakenBack);
        }
        page_clicked(
            space,
            panel,
            record,
            &now,
            &click.version,
            click.changes,
            key.ok_or(WebPageRefusal::NoKey)?,
            wall_ms,
        )
        .map_err(|refusal| match refusal {
            PageClickRefusal::Changed => WebPageRefusal::VersionChanged,
            PageClickRefusal::NoIdentity => WebPageRefusal::NoIdentity,
        })
    }

    /// The write of a click ended, or was given up. Whether its approval is in force.
    pub fn click_ended(&mut self, click: u64, written: bool) -> bool {
        self.stale.extend(self.pages.keys().cloned());
        self.records.click_ended(click, written)
    }

    /// Takes the page's approval back at once, with everything asked for before it. The answer
    /// is the clicks that end with it, and the write that makes it last: `None` when the page
    /// has no approval to take back in the file.
    pub fn revoke(
        &mut self,
        space: &SpaceId,
        panel: &str,
        file: &TrustFile,
    ) -> (Vec<u64>, Option<PageWrite>) {
        let at = (space.clone(), panel.to_owned());
        let mut ended = Vec::new();
        if let Some(page) = self.pages.get_mut(&at) {
            ended.extend(page.clicks.drain(..).map(|click| click.id));
            if let Some(made) = &mut page.made {
                made.revoked = true;
            }
        }
        self.looked.retain(|(of, click, _)| {
            if *of == at {
                ended.push(click.id);
            }
            *of != at
        });
        self.stale.insert(at);
        (ended, self.records.revoke(file, &space.0, panel))
    }

    /// `write`, one of [`WebPages::take_writes`] or [`WebPages::revoke`], was made,
    /// and `file` is what trust.json says since.
    pub fn landed(&mut self, write: &PageWrite, file: &TrustFile) {
        match write {
            PageWrite::Put { .. } => {}
            PageWrite::Revoke { record, number } => {
                self.records
                    .revoke_landed(&record.space, &record.panel, *number);
            }
            PageWrite::Forget { space, panel, key } => {
                self.records.forget_landed(space, panel, key);
            }
        }
        self.trust_changed(file);
    }

    /// The writes asked for, in order: they must be made one after another.
    pub fn take_writes(&mut self) -> Vec<PageWrite> {
        std::mem::take(&mut self.writes)
    }

    /// Works out the status of every page that may have changed, and answers with those that
    /// did, or are gone.
    pub fn take_changed(&mut self, file: &TrustFile) -> Vec<PageKey> {
        let mut changed = Vec::new();
        for at in std::mem::take(&mut self.stale) {
            let (space, panel) = &at;
            let Some(page) = self.pages.get_mut(&at) else {
                if self.told.remove(&at).is_some() {
                    changed.push(at);
                }
                continue;
            };
            let narrowed = page
                .now()
                .and_then(|now| page_narrowed(self.records.get(file, &space.0, panel)?, &now));
            if let Some(narrowed) = narrowed {
                self.writes.push(self.records.hold(file, narrowed));
            }
            let record = self.records.get(file, &space.0, panel);
            let status = status_of(page, record);
            if let Some(good) = page.good.as_ref().filter(|_| status.allowed()) {
                page.allowed = Some((good.version.clone(), Arc::clone(&good.files)));
            }
            if self.told.get(&at) != Some(&status) {
                self.told.insert(at.clone(), status);
                changed.push(at);
            }
        }
        changed.extend(self.plugins.take_changed());
        changed
    }

    /// The page's status as [`WebPages::take_changed`] last worked it out.
    pub fn status(&self, space: &SpaceId, panel: &str) -> Option<&WebPageStatus> {
        let own = self.plugins.status(space, panel);
        own.or_else(|| self.told.get(&(space.clone(), panel.to_owned())))
    }

    /// The status for the panel's entry in `panels`. That of a panel whose plugin is gone has none,
    /// though [`WebPages::status`] still says that its page may not run.
    pub fn listed(&self, space: &SpaceId, panel: &str) -> Option<&WebPageStatus> {
        let own = self.plugins.listed(space, panel);
        own.or_else(|| self.told.get(&(space.clone(), panel.to_owned())))
    }

    /// The files of `version`, when the page is at it and may load.
    pub fn version_files<'a>(
        &'a self,
        space: &SpaceId,
        panel: &str,
        version: Option<&str>,
        file: &'a TrustFile,
    ) -> Result<VersionFiles<'a>, WebPageRefusal> {
        if let Some(run) = self.plugins.page_run(space, panel) {
            return run.version_files(version);
        }
        let page = self
            .pages
            .get(&(space.clone(), panel.to_owned()))
            .ok_or(WebPageRefusal::Unknown)?;
        let record = self.records.get(file, &space.0, panel);
        let Some((good, now)) = page.good.as_ref().zip(page.now()) else {
            // A problem would say that the version asked for may load, which nobody knows.
            return Err(if is_revoked(record) {
                WebPageRefusal::NotApproved
            } else {
                WebPageRefusal::NoVersion
            });
        };
        if version.is_some_and(|version| version != good.version) {
            return Err(WebPageRefusal::VersionChanged);
        }
        // Asked of the records themselves, not of the status last told.
        let standing = page_standing(record, &now);
        let allowed = now.folder.zip(record);
        let Some((folder, record)) = allowed.filter(|_| standing == PageStanding::Allowed) else {
            return Err(WebPageRefusal::NotApproved);
        };
        if let Some(problem) = &page.problem {
            return Err(WebPageRefusal::Problem(problem.clone()));
        }
        Ok(VersionFiles {
            version: &good.version,
            folder,
            key: &record.key,
            edition: None,
            files: &good.files,
            store: None,
        })
    }

    /// Where the page with this key, and of this edition when it is a plugin's, may keep its data
    /// now.
    pub fn data_place(
        &self,
        space: &SpaceId,
        panel: &str,
        key: &str,
        edition: Option<&str>,
        file: &TrustFile,
    ) -> Result<DataPlace, WebPageRefusal> {
        let Some(run) = self.plugins.page_run(space, panel) else {
            let folder = self.data_folder(space, panel, key, file)?;
            // Only a plugin's page has an edition: one was at this panel before.
            if edition.is_some() {
                return Err(WebPageRefusal::NotApproved);
            }
            return Ok(DataPlace {
                folder: folder.to_owned(),
                file: PAGE_DATA_FILE.to_owned(),
            });
        };
        let run = run.running()?;
        if run.key != key || edition != Some(run.edition.as_str()) {
            return Err(WebPageRefusal::NotApproved);
        }
        Ok(DataPlace {
            folder: run.folder.clone(),
            file: plugin_data_file(&run.page.owner),
        })
    }

    /// Whether the refusal says nothing of what is under way: an agent's page whose files are only
    /// being read again. A plugin's page must run, also for what it began before.
    pub fn may_go_on(&self, space: &SpaceId, panel: &str, refusal: &WebPageRefusal) -> bool {
        let passing = matches!(
            refusal,
            WebPageRefusal::NoVersion | WebPageRefusal::Problem(_)
        );
        passing && self.plugins.page_run(space, panel).is_none()
    }

    /// Whether what an agent began in the page may not go on: the page has another key or edition
    /// now, reaches fewer sites, or may not load. While nobody can say, it goes on.
    pub fn run_ended(
        &self,
        space: &SpaceId,
        panel: &str,
        key: &str,
        edition: Option<&str>,
        hosts: &PageHosts,
    ) -> bool {
        if let Some(run) = self.plugins.page_run(space, panel) {
            return match run {
                PageRun::Runs(run) => run.key != key || edition != Some(run.edition.as_str()),
                PageRun::Denied(_) => true,
                PageRun::Unknown => false,
            };
        }
        let status = self.status(space, panel);
        let same = status.filter(|now| now.allowed()).is_some_and(|now| {
            now.key.as_deref() == Some(key) && edition.is_none() && now.hosts.covers(hosts)
        });
        !same
    }

    /// The identity of the folder that the page with this key may keep its data in. The page must
    /// be allowed to load as it is on disk now, but its files may have a problem: a page that is
    /// open runs on then.
    pub fn data_folder<'a>(
        &'a self,
        space: &SpaceId,
        panel: &str,
        key: &str,
        file: &'a TrustFile,
    ) -> Result<&'a str, WebPageRefusal> {
        let at = (space.clone(), panel.to_owned());
        let page = self.pages.get(&at).ok_or(WebPageRefusal::Unknown)?;
        let record = self.records.get(file, &space.0, panel);
        if record.is_some_and(|record| record.key != key) || is_revoked(record) {
            return Err(WebPageRefusal::NotApproved);
        }
        let now = page.now().ok_or(WebPageRefusal::NoVersion)?;
        match page_standing(record, &now) {
            PageStanding::Allowed => now.folder.ok_or(WebPageRefusal::NotApproved),
            PageStanding::Waits(_) => Err(WebPageRefusal::NotApproved),
        }
    }

    /// The key of the page's record, also when its files have a problem.
    pub fn key<'a>(&'a self, space: &SpaceId, panel: &str, file: &'a TrustFile) -> Option<&'a str> {
        let record = self.records.get(file, &space.0, panel)?;
        Some(&record.key)
    }

    /// What is wrong with the page's files as they are now. None for a page the user revoked.
    pub fn problem(&self, space: &SpaceId, panel: &str, file: &TrustFile) -> Option<PageProblem> {
        let page = self.pages.get(&(space.clone(), panel.to_owned()))?;
        let record = self.records.get(file, &space.0, panel);
        page.problem.clone().filter(|_| !is_revoked(record))
    }

    /// The sites the page names.
    pub fn hosts(&self, space: &SpaceId, panel: &str) -> Option<&PageHosts> {
        let page = self.pages.get(&(space.clone(), panel.to_owned()))?;
        Some(&page.hosts)
    }

    /// The files of the page as last read whole, whether it may load or not.
    pub fn known_files(&self, space: &SpaceId, panel: &str) -> Option<Arc<Vec<PageFile>>> {
        let page = self.pages.get(&(space.clone(), panel.to_owned()))?;
        page.good.as_ref().map(|good| Arc::clone(&good.files))
    }
}

fn no_version(problem: &Option<PageProblem>) -> WebPageRefusal {
    match problem {
        Some(problem) => WebPageRefusal::Problem(problem.clone()),
        None => WebPageRefusal::NoVersion,
    }
}

fn is_revoked(record: Option<&PageRecord>) -> bool {
    record.is_some_and(|record| record.grant == PageGrant::Revoked)
}

fn status_of(page: &Page, record: Option<&PageRecord>) -> WebPageStatus {
    let good = page.good.as_ref();
    let here = record.filter(|record| {
        good.is_some_and(|good| good.folder.as_deref() == Some(record.folder.as_str()))
    });
    let ask = page
        .now()
        .and_then(|now| match page_standing(record, &now) {
            PageStanding::Allowed => None,
            PageStanding::Waits(ask) => Some(ask),
        });
    let (changed, changed_more) = match (&page.allowed, good) {
        (Some((version, before)), Some(good)) if ask.is_some() && *version != good.version => {
            changed_files(before, &good.files)
        }
        _ => (Vec::new(), 0),
    };
    WebPageStatus {
        hosts: page.hosts.clone(),
        version: good.map(|good| good.version.clone()),
        files: good.map_or(0, |good| good.files.len()),
        size: good.map_or(0, |good| good.files.iter().map(|file| file.size).sum()),
        ask,
        made_here: here.is_some_and(|record| record.grant == PageGrant::Changes),
        changed,
        changed_more,
        problem: page.problem.as_ref().map(PageProblem::to_string),
        key: here.map(|record| record.key.clone()),
        plugin: None,
    }
}

/// The paths added, removed or changed between two lists, both sorted by path.
fn changed_files(before: &[PageFile], after: &[PageFile]) -> (Vec<String>, usize) {
    let index = |files: &[PageFile]| -> BTreeMap<String, ContentHash> {
        files
            .iter()
            .map(|file| (file.path.clone(), file.hash))
            .collect()
    };
    let (before, after) = (index(before), index(after));
    let paths: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let differing: Vec<&String> = paths
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    let mut bytes = 0;
    let shown: Vec<String> = differing
        .iter()
        .take(PAGE_CHANGED_MAX)
        .take_while(|path| {
            bytes += path.len();
            bytes <= PAGE_CHANGED_MAX_BYTES
        })
        .map(|path| (*path).clone())
        .collect();
    let more = differing.len() - shown.len();
    (shown, more)
}
