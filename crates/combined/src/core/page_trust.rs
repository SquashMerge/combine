//! Which web pages this host lets load (SPEC.md, Security model): the rules over the page
//! records of trust.json, and the records the daemon holds in memory until they are written.
//! Pure: no I/O.

use std::collections::BTreeMap;

use combine_protocol::PageHosts;

use crate::model::{Origin, PageGrant, PageRecord, TrustFile};
use crate::ports::PageWrite;

/// The most earlier records a held one remembers it may replace.
const OVER_MAX: usize = 8;

/// A page as it is on disk now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageNow<'a> {
    /// The identity of the panel's folder; `None` when the disk gives none.
    pub folder: Option<&'a str>,
    pub hosts: &'a PageHosts,
    pub version: &'a str,
}

/// Why a page waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageAsk {
    /// This host has no record of it.
    Found,
    /// The record is of another folder: the panel's was deleted and came back.
    Elsewhere,
    /// The user approved another version.
    Changed,
    /// It names these sites beyond the ones it may reach.
    Sites(Vec<String>),
    /// The user took the approval back.
    Revoked,
    /// The disk doesn't tell this folder from another, so no approval can hold.
    NoIdentity,
    /// It is a plugin's page, and its panel isn't approved.
    Panel,
}

/// Whether a page may load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageStanding {
    Allowed,
    Waits(PageAsk),
}

/// Whether `record` lets the page load as it is now.
pub fn page_standing(record: Option<&PageRecord>, now: &PageNow<'_>) -> PageStanding {
    use PageStanding::{Allowed, Waits};
    let Some(folder) = now.folder else {
        return Waits(PageAsk::NoIdentity);
    };
    let Some(record) = record else {
        return Waits(PageAsk::Found);
    };
    if record.folder != folder {
        return Waits(PageAsk::Elsewhere);
    }
    match record.grant {
        PageGrant::Revoked => Waits(PageAsk::Revoked),
        PageGrant::Changes if record.hosts.covers(now.hosts) => Allowed,
        PageGrant::Changes => Waits(PageAsk::Sites(now.hosts.beyond(&record.hosts))),
        PageGrant::Version if record.version == now.version => Allowed,
        PageGrant::Version => Waits(PageAsk::Changed),
    }
}

/// The record of a page an agent just made through `create_panel`. `None` when the disk gives its
/// folder no identity.
pub fn page_made(
    space: &str,
    panel: &str,
    now: &PageNow<'_>,
    key: String,
    at_ms: u64,
) -> Option<PageRecord> {
    Some(PageRecord {
        space: space.to_owned(),
        panel: panel.to_owned(),
        folder: now.folder?.to_owned(),
        origin: Origin::Agent,
        grant: PageGrant::Changes,
        hosts: now.hosts.clone(),
        version: now.version.to_owned(),
        key,
        at_ms,
    })
}

/// The record once the page names fewer sites, so that a dropped site asks again when a later
/// edit adds it. `None` when nothing was dropped.
pub fn page_narrowed(record: &PageRecord, now: &PageNow<'_>) -> Option<PageRecord> {
    if record.grant != PageGrant::Changes || now.folder != Some(record.folder.as_str()) {
        return None;
    }
    let hosts = match (&record.hosts, now.hosts) {
        (PageHosts::Any, hosts) => hosts.clone(),
        (hosts, PageHosts::Any) => hosts.clone(),
        (PageHosts::Names(mine), PageHosts::Names(theirs)) => {
            PageHosts::Names(mine.intersection(theirs).cloned().collect())
        }
    };
    (hosts != record.hosts).then(|| PageRecord {
        hosts,
        ..record.clone()
    })
}

/// The record once an agent has set the page's sites with `update_panel`. `None` for a page that
/// wasn't made here, whose sites only the user approves.
pub fn page_sites_set(
    record: &PageRecord,
    folder: Option<&str>,
    hosts: &PageHosts,
) -> Option<PageRecord> {
    let made_here = record.grant == PageGrant::Changes && folder == Some(record.folder.as_str());
    (made_here && record.hosts != *hosts).then(|| PageRecord {
        hosts: hosts.clone(),
        ..record.clone()
    })
}

/// Why a user's click approved nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageClickRefusal {
    /// The page isn't the version the click was made on.
    Changed,
    NoIdentity,
}

/// The record a user's click makes: of the version it showed, or, with `changes`, of a page made
/// here. `key` is used unless the page's folder has one already.
#[allow(clippy::too_many_arguments)]
pub fn page_clicked(
    space: &str,
    panel: &str,
    record: Option<&PageRecord>,
    now: &PageNow<'_>,
    shown: &str,
    changes: bool,
    key: String,
    at_ms: u64,
) -> Result<PageRecord, PageClickRefusal> {
    let folder = now.folder.ok_or(PageClickRefusal::NoIdentity)?;
    if shown != now.version {
        return Err(PageClickRefusal::Changed);
    }
    let same_folder = record.filter(|record| record.folder == folder);
    // Approving a version of a page made here, one that names a new site, keeps it made here.
    let made_here = same_folder.is_some_and(|record| record.grant == PageGrant::Changes);
    Ok(PageRecord {
        space: space.to_owned(),
        panel: panel.to_owned(),
        folder: folder.to_owned(),
        origin: Origin::User,
        grant: if changes || made_here {
            PageGrant::Changes
        } else {
            PageGrant::Version
        },
        hosts: now.hosts.clone(),
        version: now.version.to_owned(),
        key: same_folder.map_or(key, |record| record.key.clone()),
        at_ms,
    })
}

/// A record in force before trust.json holds it.
#[derive(Debug, Clone)]
struct Held {
    next: PageRecord,
    /// What the file may say of the page while `next` is in force. Anything else is a later
    /// word, such as a revoke from the command line, and wins.
    over: Vec<Option<PageRecord>>,
    /// Set on a user's revoke until its write has landed: when it was made. It is in force
    /// whatever the file says, so no write that started before it can open the page again.
    revoked: Option<u64>,
}

type RecordKey = (String, String);

/// The page records in force: trust.json's, and the held ones over them. A held record goes once
/// the file says the same, so one that can't be written lasts until the daemon stops.
///
/// Every grant is bound to the folder, sites and version it was given for, and a revoke beats
/// every grant that was asked for before it, in whatever order their writes land.
#[derive(Debug, Default)]
pub struct PageRecords {
    held: BTreeMap<RecordKey, Held>,
    /// Records by page and random value that a remove dropped and the file may still have.
    forgotten: Vec<(RecordKey, String)>,
    /// The users' approvals being written, oldest first.
    clicks: Vec<(u64, PageRecord)>,
    /// Numbers clicks and revokes in the order they were made.
    last: u64,
}

fn key_of(space: &str, panel: &str) -> RecordKey {
    (space.to_owned(), panel.to_owned())
}

impl PageRecords {
    /// What the file says of a page, unless a remove dropped that record.
    fn in_file<'a>(&self, file: &'a TrustFile, space: &str, panel: &str) -> Option<&'a PageRecord> {
        file.page(space, panel).filter(|record| {
            !self
                .forgotten
                .iter()
                .any(|((of, id), key)| of == space && id == panel && *key == record.key)
        })
    }

    fn held(&self, file: &TrustFile, space: &str, panel: &str) -> Option<&Held> {
        if self.held.is_empty() {
            return None;
        }
        let held = self.held.get(&key_of(space, panel))?;
        let written = self.in_file(file, space, panel);
        (held.revoked.is_some() || held.over.iter().any(|over| over.as_ref() == written))
            .then_some(held)
    }

    /// The record in force for a page.
    pub fn get<'a>(
        &'a self,
        file: &'a TrustFile,
        space: &str,
        panel: &str,
    ) -> Option<&'a PageRecord> {
        match self.held(file, space, panel) {
            Some(held) => Some(&held.next),
            None => self.in_file(file, space, panel),
        }
    }

    /// What the file may say when a record made from the one in force is written.
    fn over(&self, file: &TrustFile, space: &str, panel: &str) -> Vec<Option<PageRecord>> {
        let mut over = match self.held(file, space, panel) {
            Some(held) => {
                let mut over = held.over.clone();
                over.push(Some(held.next.clone()));
                over
            }
            None => vec![self.in_file(file, space, panel).cloned()],
        };
        // A record whose drop isn't written yet, or couldn't be, or that a revoke is held over.
        let written = file.page(space, panel);
        if !over.iter().any(|over| over.as_ref() == written) {
            over.push(written.cloned());
        }
        if over.len() > OVER_MAX {
            over.drain(1..=over.len() - OVER_MAX);
        }
        over
    }

    /// Puts `next` in force now. The answer is the write that makes it last.
    pub fn hold(&mut self, file: &TrustFile, next: PageRecord) -> PageWrite {
        let over = self.over(file, &next.space, &next.panel);
        let write = PageWrite::Put {
            record: next.clone(),
            over: over.clone(),
        };
        let held = Held {
            next,
            over,
            revoked: None,
        };
        self.held
            .insert(key_of(&held.next.space, &held.next.panel), held);
        write
    }

    /// The number of a click made now.
    pub fn clicked(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// The write of the user's approval `record`, which isn't in force before
    /// [`PageRecords::click_ended`].
    pub fn approve(&mut self, file: &TrustFile, click: u64, record: PageRecord) -> PageWrite {
        let over = self.over(file, &record.space, &record.panel);
        self.clicks.push((click, record.clone()));
        PageWrite::Put { record, over }
    }

    /// The write of a click ended, or was given up. Whether the approval is in force: not when
    /// it wasn't written, and not when the page was revoked after the click.
    pub fn click_ended(&mut self, click: u64, written: bool) -> bool {
        let Some(at) = self.clicks.iter().position(|(id, _)| *id == click) else {
            return false;
        };
        let (_, record) = self.clicks.remove(at);
        if !written {
            return false;
        }
        let key = key_of(&record.space, &record.panel);
        match self.held.get(&key).and_then(|held| held.revoked) {
            Some(revoked) if revoked > click => false,
            Some(_) => {
                self.held.remove(&key);
                true
            }
            None => true,
        }
    }

    /// The newest record of a page there is: that of a click being written, or the one in force.
    fn latest<'a>(
        &'a self,
        file: &'a TrustFile,
        space: &str,
        panel: &str,
    ) -> Option<&'a PageRecord> {
        let mut clicked = self.clicks.iter().rev().map(|(_, record)| record);
        clicked
            .find(|record| record.space == space && record.panel == panel)
            .or_else(|| self.get(file, space, panel))
    }

    /// Takes the page's approval back now, and every one being written. `None` when it has none
    /// and the file says no other.
    pub fn revoke(&mut self, file: &TrustFile, space: &str, panel: &str) -> Option<PageWrite> {
        let key = key_of(space, panel);
        let latest = self.latest(file, space, panel)?;
        if latest.grant == PageGrant::Revoked && !self.held.contains_key(&key) {
            return None;
        }
        let next = PageRecord {
            grant: PageGrant::Revoked,
            ..latest.clone()
        };
        let mut over = self.over(file, space, panel);
        over.extend(
            self.clicks
                .iter()
                .filter(|(_, record)| record.space == space && record.panel == panel)
                .map(|(_, record)| Some(record.clone())),
        );
        let number = self.clicked();
        let write = PageWrite::Revoke {
            record: next.clone(),
            number,
        };
        let revoked = Some(number);
        self.held.insert(
            key,
            Held {
                next,
                over,
                revoked,
            },
        );
        Some(write)
    }

    /// The write of the revoke `number` landed, so what the file says from now on is newer. After one that
    /// failed this isn't called: the page stays closed until the daemon stops, or the user
    /// approves it again.
    pub fn revoke_landed(&mut self, space: &str, panel: &str, number: u64) {
        let held = self.held.get_mut(&key_of(space, panel));
        if let Some(held) = held.filter(|held| held.revoked == Some(number)) {
            held.revoked = None;
        }
    }

    /// Drops the page's record: its panel was removed.
    pub fn forget(&mut self, file: &TrustFile, space: &str, panel: &str) -> Option<PageWrite> {
        let dropped = self.latest(file, space, panel)?.key.clone();
        let key = key_of(space, panel);
        self.held.remove(&key);
        self.forgotten.push((key, dropped.clone()));
        Some(PageWrite::Forget {
            space: space.to_owned(),
            panel: panel.to_owned(),
            key: dropped,
        })
    }

    /// The write that drops the record with this random value landed.
    pub fn forget_landed(&mut self, space: &str, panel: &str, key: &str) {
        self.forgotten
            .retain(|((of, id), dropped)| of != space || id != panel || dropped != key);
    }

    /// Lets go of the held records the file has caught up with or gone past.
    pub fn settle(&mut self, file: &TrustFile) {
        let mut held = std::mem::take(&mut self.held);
        held.retain(|(space, panel), held| {
            let written = self.in_file(file, space, panel);
            held.revoked.is_some()
                || written != Some(&held.next)
                    && held.over.iter().any(|over| over.as_ref() == written)
        });
        self.held = held;
    }
}
