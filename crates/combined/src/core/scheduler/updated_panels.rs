//! The panels an update of their plugin leaves waiting, though the user approved them before and
//! nothing but the plugin changed (#527). The user approves them all at once, by the manifest
//! hashes they were shown.
//!
//! An approval in trust.json holds a hash and the settings read, too little to say what changed
//! since. So each panel keeps in memory what it was last approved to run, for as long as this
//! daemon runs: a panel nobody ran since the daemon started asks one by one, as any other does.

use std::collections::BTreeSet;

use combine_protocol::{
    NotApprovedReason, PanelManifest, PanelNotApproved, UpdatedPanel, UpdatedPanels,
    UPDATED_PANELS_MAX,
};

use super::*;
use crate::core::trust::UpdateAdds;

/// The most bytes of spaces, panel IDs and titles the offers of one answer hold, as JSON. With
/// the helper's reply they fit a frame.
pub const UPDATED_PANELS_BYTES_MAX: usize = 262_144;

/// What a panel was last approved to run.
pub(super) struct InUse {
    manifest: ExecutionManifest,
    hash: String,
    params: Vec<ResolvedParam>,
}

/// Keeps what `eval` found approved. Anything else leaves `in_use` as it is, and so does a
/// manifest it holds already: an approval is of where its parameters came from then, and a
/// value moved since, though the same, has the same hash.
pub(super) fn note_in_use(in_use: &mut Option<InUse>, eval: &Evaluation) {
    let (Some(manifest), Some(hash), Some(params), Some(_)) =
        (&eval.manifest, &eval.hash, &eval.params, eval.approved)
    else {
        return;
    };
    if in_use.as_ref().is_some_and(|kept| kept.hash == *hash) {
        return;
    }
    *in_use = Some(InUse {
        manifest: manifest.clone(),
        hash: hash.clone(),
        params: params.clone(),
    });
}

/// What an update made of a panel in use.
struct Updated<'a> {
    hash: &'a str,
    /// The approval that `adds` is compared with.
    before: &'a str,
    adds: UpdateAdds,
}

/// Whether `eval` waits only for the user to accept an update: the panel's last approval still
/// stands, every setting value it reads is approved, and the plugin alone changed.
fn updated<'a>(
    view: &TrustView<'_>,
    id: &str,
    panel: &'a PanelSched,
    eval: &'a Evaluation,
) -> Option<Updated<'a>> {
    let before = panel.in_use.as_ref()?;
    let (manifest, hash) = eval.manifest.as_ref().zip(eval.hash.as_ref())?;
    let waits = eval.approved.is_none() && eval.unapproved.is_empty();
    let stands = || {
        let prior = (&before.manifest, &before.hash);
        approval_of(view, prior.0, prior.1, Some(id), &before.params).is_some()
    };
    if !waits || eval.params.as_ref() != Some(&before.params) || !stands() {
        return None;
    }
    Some(Updated {
        hash,
        before: &before.hash,
        adds: manifest.updated_from(&before.manifest)?,
    })
}

/// The bytes `panel` takes in an answer, at most: JSON escapes a byte in at most six.
fn shown_bytes(panel: &UpdatedPanel) -> usize {
    6 * (panel.space.len() + panel.panel.len() + panel.title.len()) + 300
}

impl Scheduler {
    /// The panels in use whose plugin `name`, installed for `scope`, was updated to the copy
    /// `hash` and that wait for nothing else, or would once `next`, which is that copy, is
    /// installed in its place. None when another copy is installed by now. `title_of` gives a
    /// panel's own title. `room` is what the answer has left of [`UPDATED_PANELS_BYTES_MAX`].
    pub fn updated_panels(
        &self,
        name: &str,
        scope: &Scope,
        hash: &str,
        next: Option<&LoadedPlugin>,
        title_of: impl Fn(&SpaceId, &str) -> Option<String>,
        room: &mut usize,
    ) -> Option<UpdatedPanels> {
        let staged = next.map(|next| {
            let mut trust = self.trust.clone();
            for plugin in Arc::make_mut(&mut trust.plugins) {
                if plugin.install.name == name && plugin.install.scope == *scope {
                    plugin.clone_from(next);
                }
            }
            let mut kinds = self.kinds.clone();
            kinds.refresh(&trust.plugins);
            (trust, kinds)
        });
        let plugins = staged.as_ref().map_or(&self.trust, |(trust, _)| trust);
        let types = plugins.plugins.iter().find_map(|plugin| {
            let install = &plugin.install;
            let this = install.name == name && install.scope == *scope && install.hash == hash;
            Some(
                &plugin
                    .approved
                    .as_ref()
                    .ok()
                    .filter(|_| this)?
                    .manifest
                    .panels,
            )
        })?;
        let view = TrustView {
            file: &self.trust.file,
            overlay: &self.overlay,
        };
        let mut offer = UpdatedPanels {
            panels: Vec::new(),
            more: 0,
            commands: Vec::new(),
            tools: Vec::new(),
            kinds: Vec::new(),
            pages: false,
        };
        let (mut commands, mut tools, mut kinds) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for (space, sp) in &self.spaces {
            for (id, panel) in &sp.panels {
                if panel.file.reference.plugin != name || is_reviews(id) {
                    continue;
                }
                let evaluated = staged.as_ref().map(|(trust, index)| {
                    evaluate(space, id, sp, panel, trust, &self.overlay, index)
                });
                let Some(eval) = evaluated.as_ref().or(panel.eval.as_ref()) else {
                    continue;
                };
                let here = eval
                    .manifest
                    .as_ref()
                    .is_some_and(|m| m.scope == *scope && m.plugin_hash == hash);
                let Some(updated) = updated(&view, id, panel, eval).filter(|_| here) else {
                    continue;
                };
                let title = title_of(space, id)
                    .or_else(|| {
                        let panel_type = types.get(&panel.file.reference.panel_type)?;
                        Some(panel_type.title.clone())
                    })
                    .unwrap_or_else(|| id.clone());
                let shown = UpdatedPanel {
                    space: space.0.clone(),
                    panel: id.clone(),
                    title,
                    manifest_hash: updated.hash.to_owned(),
                    approved_hash: updated.before.to_owned(),
                };
                let bytes = shown_bytes(&shown);
                if offer.panels.len() == UPDATED_PANELS_MAX || bytes > *room {
                    offer.more += 1;
                    continue;
                }
                *room -= bytes;
                offer.panels.push(shown);
                offer.pages |= eval.manifest.as_ref().is_some_and(|m| m.page);
                commands.extend(updated.adds.commands);
                tools.extend(updated.adds.tools);
                kinds.extend(updated.adds.kind);
            }
        }
        offer.commands = commands.into_iter().collect();
        offer.tools = tools.into_iter().collect();
        offer.kinds = kinds.into_iter().collect();
        (!offer.panels.is_empty()).then_some(offer)
    }

    /// What the user's approval of `panels` comes to: the approvals to write, and the panels it
    /// leaves out. Each panel is approved only if it resolves to the hash the user was shown and
    /// the plugin alone changed since its last approval, which must be the one the user was shown
    /// the news against; one approved already needs nothing.
    pub fn approve_updated(
        &self,
        panels: Vec<PanelManifest>,
        wall_ms: u64,
    ) -> (Vec<ManifestApproval>, Vec<PanelNotApproved>) {
        let view = TrustView {
            file: &self.trust.file,
            overlay: &self.overlay,
        };
        let mut approvals = Vec::new();
        let mut not_approved = Vec::new();
        for asked in panels {
            match self.approve_one(&view, &asked, wall_ms) {
                Ok(approval) => approvals.extend(approval),
                Err(reason) => not_approved.push(PanelNotApproved {
                    space: asked.space,
                    panel: asked.panel,
                    reason,
                }),
            }
        }
        (approvals, not_approved)
    }

    fn approve_one(
        &self,
        view: &TrustView<'_>,
        asked: &PanelManifest,
        wall_ms: u64,
    ) -> Result<Option<ManifestApproval>, NotApprovedReason> {
        let space = self.spaces.get(&SpaceId(asked.space.clone()));
        let (sp, panel) = space
            .and_then(|sp| Some((sp, sp.panels.get(&asked.panel)?)))
            .filter(|_| !is_reviews(&asked.panel))
            .ok_or(NotApprovedReason::Gone)?;
        let (eval, manifest, hash) = manifest_of(panel)
            .ok()
            .filter(|_| sp.inputs_current())
            .ok_or(NotApprovedReason::NotReady)?;
        if hash != asked.manifest_hash {
            return Err(NotApprovedReason::Changed);
        }
        if eval.approved.is_some() {
            return Ok(None);
        }
        let updated = updated(view, &asked.panel, panel, eval).ok_or(NotApprovedReason::Changed)?;
        if updated.before != asked.approved_hash {
            return Err(NotApprovedReason::ApprovalChanged);
        }
        Ok(Some(user_approval(manifest, &asked.panel, wall_ms)))
    }
}
