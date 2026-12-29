//! The private views behind Reviews in Local changes: entries among a watched space's panels,
//! under names no panel can have, run as long as `git.reviews` names a view. There is one for the
//! space's folder and one for each other worktree that a watched panel shows.

use combine_protocol::{
    ChangesReviews, DetailModalView, PanelError, WorktreeReviews, REVIEWS_HANDLE,
    REVIEWS_HANDLE_PREFIX,
};

use super::*;
use crate::core::plugins::REVIEWS_SETTING;
use crate::model::{ChangesError, Checkout, HostSettings, PluginRef};

const REVIEWS_SECS: u32 = 60;
const REVIEWS_TITLE: &str = "Reviews";
const REVIEWS_KIND: &str = "branch-review";

/// How many other worktrees of a space can have a view at once: each asks GitHub every minute.
pub const REVIEWS_WORKTREES_MAX: usize = 4;
const TOO_MANY: &str = "Reviews are shown for 4 other worktrees of a space at a time. Close the Local changes panel of one to see them here.";
const GONE: &str = "This worktree is gone, so there are no reviews to show.";
const UNREAD: &str = "The changes here can't be read, so the reviews aren't either.";

/// What a view was made for.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Reviews {
    setting: String,
    /// The branch it asks about, and where the newest read there found it checked out.
    checkout: Arc<Checkout>,
    /// The worktree, as git lists it; `None` for the one the space's folder is in.
    worktree: Option<String>,
}

/// Why folders have no view, `None` being the space's.
pub(super) type Refusals = BTreeMap<Option<String>, &'static str>;

/// What a watched local changes panel asks of Reviews.
enum Shown {
    /// What it has read: the space's folder, or another worktree by its path.
    Read(Option<String>),
    /// One that it couldn't read, by the name the panel's entry has for it.
    Refused(Option<String>, &'static str),
    /// A worktree whose folder isn't the one that was let in any more.
    Ended(String, &'static str),
    /// One it hasn't read yet, or not since the base changed, by the name the entry has for it.
    Unread(Option<String>),
}

/// The private name of the view of the worktree at `path`.
fn handle_of(worktree: Option<&str>) -> String {
    match worktree {
        None => REVIEWS_HANDLE.to_owned(),
        Some(path) => format!("{REVIEWS_HANDLE_PREFIX}{}", &sha256_hex(path)[..16]),
    }
}

impl Scheduler {
    /// Makes and drops the views so that each folder that a panel of `watched` shows has one,
    /// where the space sets `git.reviews`, for the setting and the branch it has now. A folder
    /// that wasn't read, or has no branch checked out, has none. True when that changed any.
    pub fn sync_reviews(
        &mut self,
        watched: &BTreeMap<SpaceId, Vec<String>>,
        now: Millis,
        wall: u64,
    ) -> bool {
        let spaces: BTreeSet<SpaceId> = self
            .reviews
            .keys()
            .chain(self.reviews_refused.keys())
            .chain(watched.keys())
            .cloned()
            .collect();
        let mut changed = false;
        for space in &spaces {
            let panels = watched.get(space).map_or(&[][..], Vec::as_slice);
            let (wanted, refused) = self.wanted_reviews(space, panels);
            if self.reviews_refused.get(space).unwrap_or(&BTreeMap::new()) != &refused {
                changed = true;
                self.reviews_refused.remove(space);
                if !refused.is_empty() {
                    self.reviews_refused.insert(space.clone(), refused);
                }
            }
            let held = self.reviews.get(space).cloned().unwrap_or_default();
            for (handle, view) in &held {
                if wanted.get(handle) != Some(view) {
                    self.drop_reviews(space, handle);
                    changed = true;
                }
            }
            for (handle, view) in wanted {
                let made = self.reviews.get(space);
                if made.is_none_or(|made| !made.contains_key(&handle)) {
                    self.make_reviews(space, handle, view, wall);
                    changed = true;
                }
            }
        }
        if changed {
            self.withdraw_stale();
            self.pump(now);
        }
        changed
    }

    /// The views the watched `panels` of `space` want, by handle, and the other worktrees they
    /// show that can't have one.
    fn wanted_reviews(
        &self,
        space: &SpaceId,
        panels: &[String],
    ) -> (BTreeMap<String, Reviews>, Refusals) {
        let (mut wanted, mut refused) = (BTreeMap::new(), BTreeMap::new());
        let Some(sp) = self.spaces.get(space) else {
            return (wanted, refused);
        };
        let Some(setting) = reviews_setting(sp) else {
            return (wanted, refused);
        };
        let (mut shown, mut ended) = (BTreeSet::new(), BTreeSet::new());
        let mut unread = BTreeSet::new();
        for panel in panels.iter().filter_map(|id| sp.panels.get(id)) {
            match shown_by(panel) {
                Shown::Read(worktree) => {
                    shown.insert(worktree);
                }
                Shown::Refused(name, why) => {
                    refused.insert(name, why);
                }
                Shown::Ended(name, why) => {
                    refused.insert(Some(name.clone()), why);
                    ended.insert(Some(name));
                }
                Shown::Unread(name) if panel_runs(panel) => {
                    unread.insert(name);
                }
                Shown::Unread(_) => {}
            }
        }
        // A panel that couldn't read what another one shows has that one's view.
        shown.retain(|worktree| !ended.contains(worktree));
        refused.retain(|name, _| !shown.contains(name));
        let held = self.reviews.get(space);
        // A view stays while its folder is only read again, as after a change of the base.
        let mut again = BTreeMap::new();
        for name in unread {
            let view = held.and_then(|held| held.get(&handle_of(name.as_deref())));
            if let Some(view) = view.filter(|view| view.setting == setting) {
                if !shown.contains(&name) && !refused.contains_key(&name) {
                    again.insert(name.clone(), Arc::clone(&view.checkout));
                    shown.insert(name);
                }
            }
        }
        let has = |worktree: &Option<String>| {
            held.is_some_and(|held| held.contains_key(&handle_of(worktree.as_deref())))
        };
        let mut shown: Vec<Option<String>> = shown.into_iter().collect();
        // The space's own comes first, and those that have a view keep it.
        shown.sort_by_key(|worktree| (worktree.is_some(), !has(worktree)));
        let mut free = REVIEWS_WORKTREES_MAX;
        for worktree in shown {
            let read = checkout_of(sp, worktree.as_deref());
            let Some(checkout) = read.or_else(|| again.get(&worktree).cloned()) else {
                continue;
            };
            if worktree.is_some() {
                if free == 0 {
                    refused.insert(worktree, TOO_MANY);
                    continue;
                }
                free -= 1;
            }
            let view = Reviews {
                setting: setting.clone(),
                checkout,
                worktree: worktree.clone(),
            };
            wanted.insert(handle_of(worktree.as_deref()), view);
        }
        (wanted, refused)
    }

    fn make_reviews(&mut self, space: &SpaceId, handle: String, view: Reviews, wall: u64) {
        let reference = PluginRef::parse(&view.setting);
        let checkout = Arc::clone(&view.checkout);
        let views = self.reviews.entry(space.clone()).or_default();
        views.insert(handle.clone(), view);
        let (Ok(reference), Some(sp)) = (reference, self.spaces.get_mut(space)) else {
            return;
        };
        // A revision of its own, so a run of the view this one replaces is never taken for its.
        self.reviews_made += 1;
        let file = PluginPanelFile {
            reference,
            params: BTreeMap::new(),
        };
        let mut panel = PanelSched::new(self.reviews_made, file);
        panel.checkout = Some(checkout);
        sp.panels.insert(handle.clone(), panel);
        self.reevaluate(&(space.clone(), handle), wall);
    }

    fn drop_reviews(&mut self, space: &SpaceId, handle: &str) {
        if let Some(views) = self.reviews.get_mut(space) {
            views.remove(handle);
            if views.is_empty() {
                self.reviews.remove(space);
            }
        }
        self.remove_panel(&(space.clone(), handle.to_owned()));
    }

    /// The view beside the local changes panel `key`, whether or not there is one.
    pub(super) fn reviews_beside(&self, key: &Key) -> String {
        match self.panel(key).map(shown_by) {
            Some(Shown::Read(worktree)) => handle_of(worktree.as_deref()),
            // No worktree has the empty path, so this names none.
            _ => handle_of(Some("")),
        }
    }

    /// The space's views as its watchers are shown them.
    pub fn reviews(&self, space: &SpaceId, settings: Option<&HostSettings>) -> ChangesReviews {
        let mut message = ChangesReviews {
            space: space.0.clone(),
            branch: None,
            view: None,
            error: None,
            worktrees: Vec::new(),
        };
        for (handle, held) in self.reviews.get(space).into_iter().flatten() {
            let view = self.reviews_view(space, handle, settings);
            let error = unnamed(&held.setting);
            // It is of the view: a setting that names no panel type has neither.
            let branch = view.as_ref().map(|_| held.checkout.branch.clone());
            match &held.worktree {
                None => (message.branch, message.view, message.error) = (branch, view, error),
                Some(worktree) => message.worktrees.push(WorktreeReviews {
                    worktree: worktree.clone(),
                    branch,
                    view,
                    error,
                }),
            }
        }
        for (worktree, why) in self.reviews_refused.get(space).into_iter().flatten() {
            let error = Some(PanelError {
                code: ProblemCode::PluginUnavailable.as_str().to_owned(),
                message: (*why).to_owned(),
                line: None,
                column: None,
                snippet: None,
            });
            match worktree {
                None => message.error = error,
                Some(worktree) => message.worktrees.push(WorktreeReviews {
                    worktree: worktree.clone(),
                    branch: None,
                    view: None,
                    error,
                }),
            }
        }
        let worktrees = &mut message.worktrees;
        worktrees.sort_by(|a, b| a.worktree.cmp(&b.worktree));
        message
    }

    /// Rows are shown only while the manifest that read them may run.
    fn reviews_view(
        &self,
        space: &SpaceId,
        handle: &str,
        settings: Option<&HostSettings>,
    ) -> Option<DetailModalView> {
        let sp = self.spaces.get(space)?;
        let panel = sp.panels.get(handle)?;
        let mut announcement = announcement_of(handle, panel, active_fill(sp, panel));
        if self.reviews_result(space, handle).is_none() {
            announcement.result = None;
        }
        Some(announcement.detail_view(REVIEWS_TITLE, settings))
    }

    pub(crate) fn reviews_result(&self, space: &SpaceId, handle: &str) -> Option<&LastGood> {
        let panel = self.spaces.get(space)?.panels.get(handle)?;
        let eval = panel.eval.as_ref().filter(|eval| eval.problem.is_none())?;
        panel
            .last_good
            .as_ref()
            .filter(|good| eval.hash.as_deref() == Some(good.manifest_hash.as_str()))
    }

    /// The revision a manifest of the view `handle` is asked for.
    pub(crate) fn reviews_revision(&self, space: &SpaceId, handle: &str) -> Option<u64> {
        let held = self.reviews.get(space)?.contains_key(handle);
        held.then(|| Some(self.spaces.get(space)?.panels.get(handle)?.revision))?
    }
}

/// Why `setting` names nothing that could be run.
fn unnamed(setting: &str) -> Option<PanelError> {
    PluginRef::parse(setting).err().map(|_| PanelError {
        code: ProblemCode::InvalidParams.as_str().to_owned(),
        message: format!("{REVIEWS_SETTING} must be <plugin>@<major>/<panel type>"),
        line: None,
        column: None,
        snippet: None,
    })
}

/// The folder a local changes panel shows, as far as its reads tell it. Another worktree counts
/// only once git listed it for this panel, and while the panel's result is of it.
fn shown_by(panel: &PanelSched) -> Shown {
    let name = chosen_worktree(&panel.file);
    let failed = panel.failed_in.as_ref().filter(|(at, _)| *at == name);
    // `None` for the space's own, whatever the name.
    let listed = match &name {
        None => Some(None),
        Some(name) => panel.worktree_named(name).cloned(),
    };
    let known = || listed.clone().unwrap_or_else(|| name.clone());
    let why = failed.and_then(|(_, why)| why.as_deref());
    if let (Some(why), Some(path)) = (why, known()) {
        if ChangesError::ends_worktree(why) {
            let gone = why == ChangesError::WorktreeGone.to_string();
            return Shown::Ended(path, if gone { GONE } else { UNREAD });
        }
    }
    let good = panel.last_good.as_ref();
    let head = good.and_then(|good| Some(&good.changes.as_deref()?.head));
    match (head, &listed) {
        (Some(head), Some(listed)) if head.worktree == *listed => Shown::Read(listed.clone()),
        _ if failed.is_some() => Shown::Refused(known(), UNREAD),
        _ => Shown::Unread(known()),
    }
}

/// Whether `panel` can run, so that a read of its folder comes.
fn panel_runs(panel: &PanelSched) -> bool {
    panel
        .eval
        .as_ref()
        .is_some_and(|eval| eval.problem.is_none())
}

/// An evaluation of the view's panel type, refused unless it fills the reviews kind without
/// reading a selection, and run every [`REVIEWS_SECS`] whatever the type says.
pub(super) fn evaluate_reviews(mut eval: Evaluation, kinds: &KindIndex) -> Evaluation {
    if eval.launch.is_none() {
        return eval;
    }
    let fills = kinds
        .built_in(1, REVIEWS_KIND)
        .zip(eval.fill.as_ref())
        .is_some_and(|(wanted, filled)| {
            wanted.id() == filled.id() && wanted.kind_hash() == filled.kind_hash()
        });
    if !fills || !eval.reads.is_empty() {
        let message = format!(
            "{} can't fill Reviews: it must fill combine@1/{REVIEWS_KIND} and read no selection",
            eval.facts.reference
        );
        let problem = Problem::new(ProblemCode::PluginUnavailable, message);
        return Evaluation::stopped(eval.facts, eval.policy, problem);
    }
    eval.policy = Some(RefreshPolicy::Interval { secs: REVIEWS_SECS });
    if let Some(launch) = &mut eval.launch {
        launch.triggers = Arc::from([]);
        launch.declared = Arc::from([]);
    }
    eval
}

fn reviews_setting(sp: &SpaceSched) -> Option<String> {
    let SlotState::Loaded(settings) = &sp.settings.state else {
        return None;
    };
    match settings.values.get(REVIEWS_SETTING)? {
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// The branch of the newest read of `worktree`, `None` being the space's folder.
fn checkout_of(sp: &SpaceSched, worktree: Option<&str>) -> Option<Arc<Checkout>> {
    sp.panels
        .values()
        .filter_map(|panel| panel.last_good.as_ref())
        .filter_map(|good| Some((good.result_id, good.changes.as_deref()?)))
        .filter(|(_, changes)| changes.head.worktree.as_deref() == worktree)
        .max_by_key(|(result, _)| *result)
        .and_then(|(_, changes)| changes.head.checkout.clone())
}
