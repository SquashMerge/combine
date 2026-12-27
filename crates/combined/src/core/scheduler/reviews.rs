//! The private view behind Reviews in Local changes: one entry among a watched space's panels,
//! under a name no panel can have, run as long as `git.reviews` names a view.

use combine_protocol::{DetailModalView, PanelError, REVIEWS_HANDLE};

use super::*;
use crate::core::plugins::REVIEWS_SETTING;
use crate::model::{HostSettings, PluginRef};

const REVIEWS_SECS: u32 = 60;
const REVIEWS_TITLE: &str = "Reviews";
const REVIEWS_KIND: &str = "branch-review";

/// What a space's view was made for.
pub(super) struct Reviews {
    setting: String,
    /// The branch the space's changes were last read on; `None` before a read.
    branch: Option<Option<String>>,
}

impl Scheduler {
    /// Makes and drops the views so that the spaces of `watched` that set `git.reviews` have
    /// one, for the setting and the branch they have now. True when that changed any.
    pub fn sync_reviews(&mut self, watched: &BTreeSet<SpaceId>, now: Millis, wall: u64) -> bool {
        let gone: Vec<SpaceId> = self
            .reviews
            .keys()
            .filter(|space| !watched.contains(space))
            .cloned()
            .collect();
        let mut changed = !gone.is_empty();
        for space in &gone {
            self.drop_reviews(space);
        }
        for space in watched {
            let Some(sp) = self.spaces.get(space) else {
                continue;
            };
            let setting = reviews_setting(sp);
            let branch = changes_branch(sp);
            if let Some(held) = self.reviews.get_mut(space) {
                // A branch first known now may not be the one the view's run started on.
                let moved = branch.is_some() && held.branch != branch;
                if setting.as_deref() == Some(held.setting.as_str()) && !moved {
                    continue;
                }
                self.drop_reviews(space);
                changed = true;
            }
            if let Some(setting) = setting {
                self.make_reviews(space, setting, branch, wall);
                changed = true;
            }
        }
        if changed {
            self.withdraw_stale();
            self.pump(now);
        }
        changed
    }

    fn make_reviews(
        &mut self,
        space: &SpaceId,
        setting: String,
        branch: Option<Option<String>>,
        wall: u64,
    ) {
        let reference = PluginRef::parse(&setting);
        self.reviews
            .insert(space.clone(), Reviews { setting, branch });
        let (Ok(reference), Some(sp)) = (reference, self.spaces.get_mut(space)) else {
            return;
        };
        // A revision of its own, so a run of the view this one replaces is never taken for its.
        self.reviews_made += 1;
        let file = PluginPanelFile {
            reference,
            params: BTreeMap::new(),
        };
        sp.panels.insert(
            REVIEWS_HANDLE.to_owned(),
            PanelSched::new(self.reviews_made, file),
        );
        self.reevaluate(&(space.clone(), REVIEWS_HANDLE.to_owned()), wall);
    }

    fn drop_reviews(&mut self, space: &SpaceId) {
        self.reviews.remove(space);
        self.remove_panel(&(space.clone(), REVIEWS_HANDLE.to_owned()));
    }

    /// The space's view as its watchers are shown it. Rows are shown only while the manifest
    /// that read them may run.
    pub fn reviews_view(
        &self,
        space: &SpaceId,
        settings: Option<&HostSettings>,
    ) -> Option<DetailModalView> {
        let sp = self.spaces.get(space)?;
        let panel = sp.panels.get(REVIEWS_HANDLE)?;
        let mut announcement = announcement_of(REVIEWS_HANDLE, panel, active_fill(sp, panel));
        if self.reviews_result(space).is_none() {
            announcement.result = None;
        }
        Some(announcement.detail_view(REVIEWS_TITLE, settings))
    }

    /// Why `git.reviews` names nothing that could be run.
    pub fn reviews_error(&self, space: &SpaceId) -> Option<PanelError> {
        let held = self.reviews.get(space)?;
        PluginRef::parse(&held.setting).err().map(|_| PanelError {
            code: ProblemCode::InvalidParams.as_str().to_owned(),
            message: format!("{REVIEWS_SETTING} must be <plugin>@<major>/<panel type>"),
            line: None,
            column: None,
            snippet: None,
        })
    }

    pub(crate) fn reviews_result(&self, space: &SpaceId) -> Option<&LastGood> {
        let panel = self.spaces.get(space)?.panels.get(REVIEWS_HANDLE)?;
        let eval = panel.eval.as_ref().filter(|eval| eval.problem.is_none())?;
        panel
            .last_good
            .as_ref()
            .filter(|good| eval.hash.as_deref() == Some(good.manifest_hash.as_str()))
    }

    /// The revision a manifest of the space's view is asked for.
    pub(crate) fn reviews_revision(&self, space: &SpaceId) -> Option<u64> {
        Some(self.spaces.get(space)?.panels.get(REVIEWS_HANDLE)?.revision)
    }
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

/// The branch of the newest read of the space's local changes.
fn changes_branch(sp: &SpaceSched) -> Option<Option<String>> {
    sp.panels
        .values()
        .filter_map(|panel| panel.last_good.as_ref())
        .filter_map(|good| Some((good.result_id, good.changes.as_deref()?)))
        .filter(|(_, changes)| changes.head.worktree.is_none())
        .max_by_key(|(result, _)| *result)
        .map(|(_, changes)| changes.head.branch.clone())
}
