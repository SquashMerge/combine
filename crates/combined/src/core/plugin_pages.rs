//! The pages that panels of plugins draw themselves with (#554): whether one may run now, as which
//! approved install, and whose data it keeps (SPEC.md, Web pages, A plugin's page). A plugin's page
//! has no approval of its own: its panel's is the page's too. Pure: the scheduler says what it made
//! of each panel, and the caller looks at the panels' folders.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use combine_protocol::{PageHosts, PagePlugin};
use sha2::{Digest, Sha256};

use super::canonical::sha256_hex;
use super::page_trust::PageAsk;
use super::plugins::Resolved;
use super::web_pages::{page_version, VersionFiles, WebPageRefusal, WebPageStatus};
use crate::model::{ContentHash, PluginRef, Scope, SpaceId};
use crate::ports::{PageFile, PanelIdentity};

/// Where the bytes of a plugin's page are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageStore {
    /// The hash of the plugin whose approved copy has them.
    pub plugin: String,
    /// The page's folder in it.
    pub folder: String,
}

/// The page of a panel type, as one install of its plugin has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPage {
    /// Whose data the page keeps: plugin, major and panel type. Another release or scope of the same
    /// is the same owner.
    pub owner: String,
    scope: Scope,
    pub version: String,
    /// By their path in the page's folder.
    pub files: Arc<Vec<PageFile>>,
    pub store: PageStore,
    selects: Vec<String>,
    follows: Vec<String>,
    without_pages: Option<String>,
}

/// A hash over the parts, each with its length before it.
fn hash_of(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    ContentHash(hash.finalize().into()).to_hex()
}

impl PluginPage {
    /// The page of the panel type that `reference` resolved to, if it has one.
    pub(crate) fn of(reference: &PluginRef, resolved: &Resolved<'_>) -> Option<PluginPage> {
        let page = resolved.panel_type.page.as_ref()?;
        let files: Vec<PageFile> = resolved
            .plugin
            .page_files
            .iter()
            .filter(|(path, _)| page.holds(path))
            .map(|(path, info)| PageFile {
                path: path[page.folder.len() + 1..].to_owned(),
                size: u64::from(info.size),
                hash: info.hash,
            })
            .collect();
        Some(PluginPage {
            owner: reference.to_string(),
            scope: resolved.install.scope.clone(),
            version: page_version(&PageHosts::default(), &files),
            files: Arc::new(files),
            store: PageStore {
                plugin: resolved.install.hash.clone(),
                folder: page.folder.clone(),
            },
            selects: page.selects.clone(),
            follows: page.follows.clone(),
            without_pages: page.without_pages.clone(),
        })
    }

    /// Whether both are the same page of the same install.
    fn is_same_install(&self, other: &PluginPage) -> bool {
        self.store == other.store && self.scope == other.scope && self.owner == other.owner
    }

    /// The name of the page's stored data, in the panel's folder with the identity `folder`.
    fn key(&self, folder: &str) -> String {
        hash_of(&["combine plugin page key 1", folder, &self.owner])
    }

    fn edition(&self, key: &str) -> String {
        let (scope, project) = match &self.scope {
            Scope::Host => ("host", ""),
            Scope::Project(path) => ("project", path.as_str()),
        };
        let name = "combine plugin page edition 1";
        hash_of(&[name, &self.store.plugin, scope, project, key])
    }

    fn told(&self, edition: String) -> PagePlugin {
        PagePlugin {
            edition,
            selects: self.selects.clone(),
            follows: self.follows.clone(),
            without_pages: self.without_pages.clone(),
        }
    }
}

/// The file in the panel's folder with what a page of `owner` saved.
pub fn plugin_data_file(owner: &str) -> String {
    format!("saved-{}.json", &sha256_hex(owner)[..16])
}

/// What the scheduler makes of a panel, for its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PagePanel {
    /// Its type draws no page.
    NoPage,
    /// It isn't evaluated yet, or its settings, lockfile or parameters can't be used now. The page
    /// is that of the install chosen for it, once that is known.
    Unsettled(Option<Arc<PluginPage>>),
    /// It isn't approved, or its plugin can't be used. The page is there when its type is known.
    Refused(Option<Arc<PluginPage>>),
    Approved(Arc<PluginPage>),
}

/// Whether a plugin's page may run now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRun {
    Runs(Arc<RunningPage>),
    /// One that is open must close.
    Denied(PageDenied),
    /// Nobody can say now. Nothing opens, and what is open stays.
    Unknown,
}

/// A page that may run.
#[derive(Debug, PartialEq, Eq)]
pub struct RunningPage {
    /// Which approved install it is of, and which page: another one than a view began with ends it.
    pub edition: String,
    pub key: String,
    /// The identity of the panel's folder.
    pub folder: String,
    pub page: Arc<PluginPage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageDenied {
    /// The panel isn't approved, or its plugin isn't installed or can't be used.
    Panel,
    /// The panel's type draws no page any more.
    NoPage,
    /// The disk gives the panel's folder no identity.
    NoIdentity,
}

impl PageRun {
    /// The files of `version`, when the page is at it and may run.
    pub(super) fn version_files(
        &self,
        version: Option<&str>,
    ) -> Result<VersionFiles<'_>, WebPageRefusal> {
        let run = self.running()?;
        if version.is_some_and(|version| version != run.page.version) {
            return Err(WebPageRefusal::VersionChanged);
        }
        Ok(VersionFiles {
            version: &run.page.version,
            folder: &run.folder,
            key: &run.key,
            edition: Some(&run.edition),
            files: &run.page.files,
            store: Some(&run.page.store),
        })
    }

    pub(super) fn running(&self) -> Result<&RunningPage, WebPageRefusal> {
        match self {
            PageRun::Runs(run) => Ok(run),
            PageRun::Denied(PageDenied::NoIdentity) => Err(WebPageRefusal::NoIdentity),
            PageRun::Denied(_) => Err(WebPageRefusal::PanelNotApproved),
            PageRun::Unknown => Err(WebPageRefusal::NoVersion),
        }
    }
}

#[derive(Debug)]
struct Entry {
    revision: u64,
    panel: PagePanel,
    /// The panel's folder as last looked at.
    folder: Option<PanelIdentity>,
    /// The number of the look under way.
    looking: Option<u64>,
    /// It is to be looked at, again when a look is under way.
    due: bool,
    run: PageRun,
    /// The page as it last might run, for what a denial is told of.
    last: Option<Arc<RunningPage>>,
    /// The page of the last install that was found, for the same when it never ran.
    seen: Option<Arc<PluginPage>>,
    /// The panel is closed or being deleted, so the scheduler has it no more.
    away: bool,
}

impl Entry {
    fn page(&self) -> Option<&Arc<PluginPage>> {
        match &self.panel {
            PagePanel::NoPage => None,
            PagePanel::Unsettled(page) | PagePanel::Refused(page) => page.as_ref(),
            PagePanel::Approved(page) => Some(page),
        }
    }

    /// Whether the install that the page last ran as is known to be another one now.
    fn replaced(&self) -> bool {
        let (Some(last), PagePanel::Unsettled(Some(now))) = (&self.last, &self.panel) else {
            return false;
        };
        !now.is_same_install(&last.page)
    }

    fn work_out(&mut self) {
        self.run = match (&self.panel, &self.folder) {
            (PagePanel::Unsettled(_), _) if self.replaced() => PageRun::Denied(PageDenied::Panel),
            (PagePanel::NoPage, _) => PageRun::Denied(PageDenied::NoPage),
            (PagePanel::Refused(_), _) => PageRun::Denied(PageDenied::Panel),
            (PagePanel::Unsettled(_), _)
            | (PagePanel::Approved(_), None | Some(PanelIdentity::Missing)) => PageRun::Unknown,
            (PagePanel::Approved(_), Some(PanelIdentity::Unknown)) => {
                PageRun::Denied(PageDenied::NoIdentity)
            }
            (PagePanel::Approved(page), Some(PanelIdentity::Is(folder))) => {
                let key = page.key(folder);
                PageRun::Runs(Arc::new(RunningPage {
                    edition: page.edition(&key),
                    key,
                    folder: folder.clone(),
                    page: Arc::clone(page),
                }))
            }
        };
        if let PageRun::Runs(run) = &self.run {
            self.last = Some(Arc::clone(run));
        }
    }

    /// What is told of the page, or `None` while nobody knows of one.
    fn told(&self) -> Option<Told> {
        let last = self.last.as_deref();
        let resolved = self.page();
        let page = resolved.or(self.seen.as_ref());
        let status = match &self.run {
            PageRun::Runs(run) => status_of(&run.page, &run.edition, Some(&run.key), true, None),
            PageRun::Unknown => match (last, page) {
                (Some(last), _) => status_of(&last.page, &last.edition, None, false, None),
                (None, Some(page)) => status_of(page, &page.edition(""), None, false, None),
                (None, None) => return None,
            },
            PageRun::Denied(why) => {
                let ask = Some(match why {
                    PageDenied::NoIdentity => PageAsk::NoIdentity,
                    PageDenied::Panel | PageDenied::NoPage => PageAsk::Panel,
                });
                match (last, page) {
                    (Some(last), _) => {
                        status_of(&last.page, &last.edition, Some(&last.key), true, ask)
                    }
                    (None, Some(page)) => {
                        let key = match &self.folder {
                            Some(PanelIdentity::Is(folder)) => Some(page.key(folder)),
                            _ => None,
                        };
                        let edition = page.edition(key.as_deref().unwrap_or_default());
                        status_of(page, &edition, key.as_deref(), true, ask)
                    }
                    (None, None) => return None,
                }
            }
        };
        Some(Told {
            status,
            listed: resolved.is_some() || self.run == PageRun::Unknown,
        })
    }
}

/// `known` says whether the page's version is told, which it isn't while nobody can say what holds.
fn status_of(
    page: &PluginPage,
    edition: &str,
    key: Option<&str>,
    known: bool,
    ask: Option<PageAsk>,
) -> WebPageStatus {
    let files: &[PageFile] = if known { &page.files } else { &[] };
    WebPageStatus {
        hosts: PageHosts::default(),
        version: known.then(|| page.version.clone()),
        files: files.len(),
        size: files.iter().map(|file| file.size).sum(),
        ask,
        made_here: false,
        changed: Vec::new(),
        changed_more: 0,
        problem: None,
        key: key.map(str::to_owned),
        plugin: Some(page.told(edition.to_owned())),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Told {
    status: WebPageStatus,
    /// Whether the panel's entry in `panels` has the page: not once its plugin is gone or its type
    /// draws none.
    listed: bool,
}

type PageKey = (SpaceId, String);

/// The panels of plugins that draw a page, or that may: one whose plugin isn't here now is followed
/// too.
#[derive(Debug, Default)]
pub struct PluginPages {
    panels: BTreeMap<PageKey, Entry>,
    /// The pages of which something else may be told than last.
    stale: BTreeSet<PageKey>,
    told: BTreeMap<PageKey, Told>,
    looks: u64,
}

impl PluginPages {
    /// Takes in what the scheduler makes of the panel at `revision` now; `None` when it is gone.
    pub fn set(&mut self, space: &SpaceId, panel: &str, now: Option<(u64, PagePanel)>) {
        let at = (space.clone(), panel.to_owned());
        // Of a panel that never drew a page there is nothing to follow.
        let followed = now.filter(|(_, now)| {
            let known = self.panels.get(&at);
            *now != PagePanel::NoPage
                || known.is_some_and(|known| known.last.is_some() || known.seen.is_some())
        });
        let Some((revision, now)) = followed else {
            if self.panels.remove(&at).is_some() {
                self.stale.insert(at);
            }
            return;
        };
        let entry = self.panels.entry(at.clone()).or_insert(Entry {
            revision,
            panel: PagePanel::Unsettled(None),
            folder: None,
            looking: None,
            due: true,
            run: PageRun::Unknown,
            last: None,
            seen: None,
            away: false,
        });
        // The panel may have been removed and made again, in another folder.
        entry.due |= entry.revision != revision;
        entry.revision = revision;
        entry.panel = now;
        entry.away = false;
        if let Some(page) = entry.page().cloned() {
            entry.seen = Some(page);
        }
        entry.work_out();
        self.stale.insert(at);
    }

    /// The panel is closed or being deleted. Its page may not run, but it isn't gone: it may be
    /// shown again, with what the page stored.
    pub fn put_away(&mut self, space: &SpaceId, panel: &str) {
        let at = (space.clone(), panel.to_owned());
        if let Some(entry) = self.panels.get_mut(&at) {
            entry.panel = PagePanel::Refused(entry.page().cloned());
            entry.away = true;
            entry.work_out();
            self.stale.insert(at);
        }
    }

    /// The panels that were put away and not shown again.
    pub fn away(&self) -> Vec<PageKey> {
        let away = self.panels.iter().filter(|(_, entry)| entry.away);
        away.map(|(at, _)| at.clone()).collect()
    }

    /// The panel's folder may be another one now.
    pub fn folder_changed(&mut self, space: &SpaceId, panel: &str) {
        if let Some(entry) = self.panels.get_mut(&(space.clone(), panel.to_owned())) {
            entry.due = true;
        }
    }

    /// Any of the space's panel folders may be another one now.
    pub fn folders_changed(&mut self, space: &SpaceId) {
        for ((of, _), entry) in &mut self.panels {
            entry.due |= of == space;
        }
    }

    /// The panel's folder was deleted. Nothing may run until the one there then was looked at.
    pub fn folder_removed(&mut self, space: &SpaceId, panel: &str) {
        let at = (space.clone(), panel.to_owned());
        if let Some(entry) = self.panels.get_mut(&at) {
            entry.folder = None;
            entry.looking = None;
            entry.due = true;
            entry.work_out();
            self.stale.insert(at);
        }
    }

    /// The panels whose folder is to be looked at now, each with the number of the look.
    pub fn take_looks(&mut self) -> Vec<(PageKey, u64)> {
        let mut looks = Vec::new();
        for (at, entry) in &mut self.panels {
            if entry.due && entry.looking.is_none() {
                self.looks += 1;
                entry.due = false;
                entry.looking = Some(self.looks);
                looks.push((at.clone(), self.looks));
            }
        }
        looks
    }

    /// The look `look` at the panel's folder ended; `None` when it told nothing. One that a newer
    /// change overtook tells nothing either: the folder counts as before until the next look.
    pub fn looked(
        &mut self,
        space: &SpaceId,
        panel: &str,
        look: u64,
        found: Option<PanelIdentity>,
    ) {
        let at = (space.clone(), panel.to_owned());
        let entry = self.panels.get_mut(&at);
        let Some(entry) = entry.filter(|entry| entry.looking == Some(look)) else {
            return;
        };
        entry.looking = None;
        if let Some(found) = found.filter(|_| !entry.due) {
            entry.folder = Some(found);
            entry.work_out();
            self.stale.insert(at);
        }
    }

    /// Whether the panel's page may run now. `None` for a panel that draws none.
    pub fn page_run(&self, space: &SpaceId, panel: &str) -> Option<&PageRun> {
        let entry = self.panels.get(&(space.clone(), panel.to_owned()))?;
        Some(&entry.run)
    }

    /// The pages of which something else is told now than before, or that are gone.
    pub(super) fn take_changed(&mut self) -> Vec<PageKey> {
        let mut changed = Vec::new();
        for at in std::mem::take(&mut self.stale) {
            let now = self.panels.get(&at).and_then(Entry::told);
            if self.told.get(&at) != now.as_ref() {
                match now {
                    Some(now) => self.told.insert(at.clone(), now),
                    None => self.told.remove(&at),
                };
                changed.push(at);
            }
        }
        changed
    }

    /// The page as [`PluginPages::take_changed`] last worked it out.
    pub(super) fn status(&self, space: &SpaceId, panel: &str) -> Option<&WebPageStatus> {
        let told = self.told.get(&(space.clone(), panel.to_owned()))?;
        Some(&told.status)
    }

    /// The same, for the panel's entry in `panels`.
    pub(super) fn listed(&self, space: &SpaceId, panel: &str) -> Option<&WebPageStatus> {
        let told = self.told.get(&(space.clone(), panel.to_owned()))?;
        told.listed.then_some(&told.status)
    }
}
