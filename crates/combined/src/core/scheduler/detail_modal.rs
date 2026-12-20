//! Proof of the offered row, and private detail Views in the ordinary scheduler.

use combine_protocol::{DetailModalView, DetailOutcome, SelectDetailRow};
use sha2::{Digest, Sha256};

use super::*;
use crate::core::params::detail_overrides;
use crate::core::selection::{NonNullSelectionValue, SelectionStore};
use crate::model::PluginRef;

#[derive(Default)]
pub(super) struct DetailModalTargets {
    pub(super) entries: BTreeMap<Key, DetailTarget>,
}

pub(super) struct DetailTarget {
    pub(super) owner: ConnectionId,
    pub(super) panel: PanelSched,
    turn: Option<u64>,
    title: String,
    reads: Vec<String>,
}

struct DetailSpec {
    title: String,
    file: PluginPanelFile,
    reads: Vec<String>,
    context: SelectionContext,
}

/// Prepared but neither retained nor authorized. The writer must take the initial snapshot
/// before these targets can enter the scheduler.
pub(crate) struct PreparedDetail {
    targets: Vec<(Key, DetailTarget)>,
    pub views: Vec<DetailModalView>,
}

impl Scheduler {
    pub(super) fn detail_paused(&self, key: &TargetKey) -> bool {
        self.details
            .entries
            .get(&key.panel)
            .is_some_and(|entry| !self.detail_ready(&key.panel, entry.owner))
    }

    /// The last offered later page, if any, is still in the page cache.
    fn detail_tail_retained(&self, space: &SpaceId, id: &str, later: &[u64]) -> bool {
        later
            .last()
            .is_none_or(|tail| self.selection.pages.get_by_id(space, id, *tail).is_some())
    }

    /// A private continuation extends the exact draw and tail it was offered from. Page-cache
    /// eviction leaves the kept IDs in place, so once either result is gone the pending page is
    /// dropped: queued work never starts, an unclaimed run stops being current and is withdrawn
    /// by `withdraw_stale`, and a claimed run's completion is discarded, not rerun. The ask then
    /// reads `Superseded` once. `withdraw_stale` and every terminal transition (`finish_terminal`)
    /// apply it, so one turn's earlier publication can't let a later one extend an evicted tail.
    pub(super) fn drop_unbased_detail_pages(&mut self) {
        let unbased: Vec<TargetKey> = self
            .details
            .entries
            .iter()
            .filter_map(|(key, entry)| {
                let target = entry.panel.clients.get(&entry.owner)?;
                target.pages.pending.as_ref()?;
                let based =
                    target.drawn.is_some_and(|first| {
                        self.selection
                            .cache
                            .get_by_id(&key.0, &key.1, first)
                            .is_some()
                    }) && self.detail_tail_retained(&key.0, &key.1, &target.later_page_ids());
                (!based).then(|| TargetKey {
                    panel: key.clone(),
                    audience: Audience::Client(entry.owner),
                })
            })
            .collect();
        for key in unbased {
            let Some(target) = self.target_mut(&key) else {
                continue;
            };
            let dispatched = target.running.is_some();
            target.pages.cancel_pending();
            if !dispatched {
                // Only the page run waits: admitting it took the target's single queue place.
                self.unqueue(&key);
            }
            self.page_ends.insert(key.panel.0.clone());
        }
    }

    fn detail_source_kind(
        &self,
        space: &SpaceId,
        panel: &str,
    ) -> Option<(&PanelSched, &Evaluation, &Kind)> {
        let sp = self
            .spaces
            .get(space)
            .filter(|space| space.inputs_current())?;
        let entry = sp.panels.get(panel)?;
        let eval = entry.eval.as_ref().filter(|eval| eval.runnable())?;
        Some((entry, eval, eval.fill.as_deref()?))
    }

    pub(crate) fn detail_source_identity(
        &self,
        space: &SpaceId,
        row: &SelectDetailRow,
        selections: &SelectionStore,
    ) -> Option<(u64, String, String)> {
        let (entry, eval, kind) = self.detail_source_kind(space, &row.source_panel)?;
        if !selections.canonical_ref_setter(
            space,
            &row.source_panel,
            entry.revision,
            kind,
            &row.key,
        ) {
            return None;
        }
        Some((
            entry.revision,
            eval.hash.clone()?,
            kind.kind_hash().to_owned(),
        ))
    }

    pub(crate) fn prove_detail_row(
        &self,
        space: &SpaceId,
        conn: ConnectionId,
        row: &SelectDetailRow,
        offer: (u64, u64, u64),
        later: &[u64],
    ) -> bool {
        let Some((source, eval, kind)) = self.detail_source_kind(space, &row.source_panel) else {
            return false;
        };
        let (revision, generation, first) = offer;
        if revision != source.revision
            || first != row.first_result_id
            || row
                .target_generation
                .is_some_and(|proof| proof != generation)
            || (source.dependent && row.target_generation.is_none())
        {
            return false;
        }
        let panel = &row.source_panel;
        let (first, audience) = if source.dependent {
            if source
                .clients
                .get(&conn)
                .is_none_or(|target| target.generation != generation)
            {
                return false;
            }
            (
                self.current_client_result(space, panel, conn, first).ok(),
                Audience::Client(conn),
            )
        } else {
            (
                source
                    .last_good
                    .as_ref()
                    .filter(|good| good.result_id == first),
                Audience::Shared,
            )
        };
        let Some(first) = first else { return false };
        if eval.hash.as_deref() != Some(first.manifest_hash.as_str())
            || first
                .kind
                .as_ref()
                .is_none_or(|result| result.hash != kind.kind_hash())
        {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(row.value.as_str()) else {
            return false;
        };
        let digest = Sha256::digest(canonical_json(&value).as_bytes()).into();
        let index = usize::from(row.row_index);
        let matches = |result: &LastGood| {
            result.result_id == row.row_result_id
                && result.row_refs.as_ref().and_then(|refs| refs.get(index)) == Some(&digest)
        };
        let Some(paging) = paging_of(&first.descriptor) else {
            return matches(first);
        };
        let kept = self.kept_pages(space, panel, audience);
        let get = |id| {
            kept.iter()
                .find(|page| page.result_id == id)
                .and_then(|page| page.result)
        };
        match paging.mode {
            PagingMode::Snapshot => later
                .last()
                .map_or(Some(first), |id| get(*id))
                .is_some_and(matches),
            PagingMode::Append if paging.key == "/ref" => {
                let prefix = std::iter::once(first).chain(later.iter().map_while(|id| get(*id)));
                let mut remaining = prefix.skip_while(|page| page.result_id != row.row_result_id);
                let Some(claimed) = remaining.next().and_then(|page| page.row_refs.as_deref())
                else {
                    return false;
                };
                let indexes: Option<Vec<_>> =
                    remaining.map(|page| page.row_refs.as_deref()).collect();
                indexes.is_some_and(|later| append_winner(claimed, index, &digest, later))
            }
            PagingMode::Append => false,
        }
    }

    /// Checks append precedence directly, including duplicates that page validation rejects.
    #[cfg(feature = "test-support")]
    pub fn append_winner_for_test(
        page: &[RefDigest],
        index: usize,
        wanted: &RefDigest,
        later: impl IntoIterator<Item = impl AsRef<[RefDigest]>>,
    ) -> bool {
        append_winner(page, index, wanted, later)
    }

    /// A plan before selection counts its slots without requiring the clicked value
    /// to have won yet. The commit check uses the same resolver, with the committed context.
    pub(crate) fn detail_slots(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        row: &SelectDetailRow,
        selection: &SelectionStore,
    ) -> Option<usize> {
        Some(self.detail_specs(space, owner, row, selection)?.len())
    }

    fn detail_specs(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        row: &SelectDetailRow,
        selection: &SelectionStore,
    ) -> Option<Vec<DetailSpec>> {
        let (entry, eval, fill) = self.detail_source_kind(space, &row.source_panel)?;
        let sp = self.spaces.get(space)?;
        let lock = lock_input(&sp.lock);
        let settings = settings_input(&sp.settings);
        let resolved = resolve(&entry.file.reference, &space.0, &self.trust.plugins, &lock).ok()?;
        let manifest = &resolved.plugin.manifest;
        let attributes: &[(&str, &str)] = match (manifest.name.as_str(), manifest.release.major) {
            ("jira", 2) => &[("site", "jira.site")],
            ("linear", 1) => &[("workspace", "linear.workspace"), ("team", "linear.team")],
            _ => &[],
        };
        let (types, attributes) =
            if let Some(explicit) = manifest.detail_panels.get(&resolved.panel_type_name) {
                (explicit.clone(), &[][..])
            } else {
                let wanted: &[&str] = match (
                    manifest.name.as_str(),
                    manifest.release.major,
                    fill.id().plugin(),
                    fill.id().kind(),
                    fill.major(),
                ) {
                    ("github" | "jira", 2, "combine", "issue-list", 1)
                    | ("linear", 1, "combine", "issue-list", 1) => &["issue-detail"],
                    ("github", 2, "combine", "pr-list", 1) => &["pr-detail", "checks", "diff"],
                    _ => return None,
                };
                let mut types = Vec::new();
                for wanted in wanted {
                    let mut fills = manifest.panels.iter().filter(|(_, panel)| {
                        panel.kind.as_ref().is_some_and(|fill| {
                            fill.plugin == "combine" && fill.major == 1 && fill.kind == *wanted
                        })
                    });
                    let (name, _) = fills.next()?;
                    if fills.next().is_some() {
                        return None;
                    }
                    types.push(name.clone());
                }
                (types, attributes)
            };
        types
            .into_iter()
            .map(|panel_type| {
                let reference = PluginRef {
                    panel_type,
                    ..entry.file.reference.clone()
                };
                let target = resolve(&reference, &space.0, &self.trust.plugins, &lock).ok()?;
                if target.install != resolved.install {
                    return None;
                }
                let reads =
                    target.detail_reads(fill, &space.0, &self.trust.plugins, &lock, &self.kinds)?;
                let params = detail_overrides(
                    attributes,
                    eval.params.as_deref()?,
                    &target.panel_type.params,
                    settings,
                )?;
                let context = selection.detail_context(space, owner, &reads);
                Some(DetailSpec {
                    title: target.panel_type.title.clone(),
                    file: PluginPanelFile { reference, params },
                    reads,
                    context,
                })
            })
            .collect()
    }

    pub(crate) fn prepare_detail(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        row: &SelectDetailRow,
        selection: &SelectionStore,
        serial: u64,
    ) -> Result<PreparedDetail, DetailOutcome> {
        let specs = self
            .detail_specs(space, owner, row, selection)
            .ok_or(DetailOutcome::Unavailable)?;
        let value = serde_json::from_str::<Value>(row.value.as_str())
            .ok()
            .and_then(NonNullSelectionValue::from_json)
            .ok_or(DetailOutcome::StaleSource)?;
        let sp = self.spaces.get(space).ok_or(DetailOutcome::NotReady)?;
        let mut targets = Vec::new();
        let mut views = Vec::new();
        for (slot, spec) in specs.into_iter().enumerate() {
            if spec.context.last.as_deref() != Some(&row.key)
                || spec
                    .context
                    .state
                    .get(&row.key)
                    .cloned()
                    .and_then(NonNullSelectionValue::from_json)
                    .as_ref()
                    != Some(&value)
            {
                return Err(DetailOutcome::Superseded);
            }
            let id = format!("@detail/{serial}/{slot}");
            let mut target = DetailTarget::new(owner, sp.turn, spec);
            target.panel.eval = Some(evaluate(
                space,
                &id,
                sp,
                &target.panel,
                &self.trust,
                &self.overlay,
                &self.kinds,
            ));
            views.push(target.view(&id, None, None));
            targets.push(((space.clone(), id), target));
        }
        Ok(PreparedDetail { targets, views })
    }

    pub(crate) fn commit_detail(&mut self, detail: PreparedDetail) {
        for (key, target) in detail.targets {
            let audience = Audience::Client(target.owner);
            self.details.entries.insert(key.clone(), target);
            self.activate_detail_target(&TargetKey {
                panel: key,
                audience,
            });
        }
    }

    /// Compare source-dependent specs before admitting work for a new settled turn.
    pub(crate) fn reconcile_detail(
        &mut self,
        space: &SpaceId,
        owner: ConnectionId,
        row: &SelectDetailRow,
        selection: &SelectionStore,
        handles: &[String],
    ) -> bool {
        let Some(sp) = self.spaces.get(space) else {
            return false;
        };
        let turn = sp.turn;
        if handles.iter().all(|handle| {
            self.details
                .entries
                .get(&(space.clone(), handle.clone()))
                .is_some_and(|entry| entry.owner == owner && entry.turn == Some(turn))
        }) {
            return true;
        }
        let Some(specs) = self.detail_specs(space, owner, row, selection) else {
            return false;
        };
        if specs.len() != handles.len() {
            return false;
        }
        let mut evaluated = Vec::new();
        for (handle, spec) in handles.iter().zip(specs) {
            let key = (space.clone(), handle.clone());
            let Some(entry) = self
                .details
                .entries
                .get(&key)
                .filter(|entry| entry.owner == owner)
            else {
                return false;
            };
            let target = &entry.panel.clients[&owner];
            if entry.panel.file != spec.file
                || entry.reads != spec.reads
                || canonical_json(&Value::Object(selection_input(target.selection.as_ref())))
                    != canonical_json(&Value::Object(selection_input(Some(&spec.context))))
            {
                return false;
            }
            if entry.turn != Some(turn) {
                evaluated.push((
                    key,
                    evaluate(
                        space,
                        handle,
                        sp,
                        &entry.panel,
                        &self.trust,
                        &self.overlay,
                        &self.kinds,
                    ),
                ));
            }
        }
        for (key, eval) in evaluated {
            let Some(entry) = self.details.entries.get_mut(&key) else {
                return false;
            };
            entry.turn = Some(turn);
            entry.panel.eval = Some(eval);
            self.activate_detail_target(&TargetKey {
                panel: key,
                audience: Audience::Client(owner),
            });
        }
        true
    }

    fn activate_detail_target(&mut self, key: &TargetKey) {
        let Some(entry) = self.details.entries.get(&key.panel) else {
            return;
        };
        let Some(target) = entry.panel.target(key.audience) else {
            return;
        };
        let input = entry
            .panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| {
                effective_input(eval, entry.panel.revision, target.selection.as_ref(), None)
            });
        if target.effective_input == input {
            return;
        }
        self.fence_target(key);
        self.drop_pages(key);
        if let Some(target) = self.target_mut(key) {
            target.drawn = None;
            target.last = None;
            target.effective_input = input.clone();
        }
        self.purge_dependent(&key.panel);
        if input.is_some() {
            self.admit(key, Priority::Initial, Cause::Request);
        }
    }

    pub(crate) fn pause_detail(
        &mut self,
        space: &SpaceId,
        owner: ConnectionId,
        handles: &[String],
    ) -> Vec<RunTicket> {
        let mut withdrawals = Vec::new();
        for handle in handles {
            let key = (space.clone(), handle.clone());
            if let Some(entry) = self
                .details
                .entries
                .get_mut(&key)
                .filter(|entry| entry.owner == owner)
            {
                entry.turn = None;
                if let Some(ticket) = entry.panel.clients[&owner].running {
                    if let Some(slot) = self
                        .running
                        .get_mut(&ticket)
                        .filter(|slot| !slot.withdrawn && slot.reply.is_none())
                    {
                        // As a settings or lockfile reread withdraws the space: initial loads,
                        // View refreshes and pages alike. Only an unclaimed order can be
                        // withdrawn; its Skipped reply waits for the settled turn, which
                        // requeues it only if it is still current. A claimed loader finishes once.
                        slot.withdrawn = true;
                        self.effects.push(SchedulerEffect::Cancel(ticket));
                        withdrawals.push(ticket);
                    }
                }
            }
        }
        withdrawals
    }

    pub(crate) fn retire_detail(
        &mut self,
        space: &SpaceId,
        owner: ConnectionId,
        handles: &[String],
    ) {
        for handle in handles {
            let key = (space.clone(), handle.clone());
            if self
                .details
                .entries
                .get(&key)
                .is_some_and(|entry| entry.owner == owner)
            {
                self.remove_target(&TargetKey {
                    panel: key.clone(),
                    audience: Audience::Client(owner),
                });
                self.details.entries.remove(&key);
                self.purge_dependent(&key);
            }
        }
        self.withdraw_stale();
    }

    pub(super) fn detail_ready(&self, key: &Key, owner: ConnectionId) -> bool {
        self.selection_bindings(&key.0).is_some()
            && self.details.entries.get(key).is_some_and(|entry| {
                entry.owner == owner && entry.turn == self.spaces.get(&key.0).map(|sp| sp.turn)
            })
    }

    pub(crate) fn detail_views(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        handles: &[String],
    ) -> Option<Vec<DetailModalView>> {
        handles
            .iter()
            .map(|id| {
                let key = (space.clone(), id.clone());
                if !self.detail_ready(&key, owner) {
                    return None;
                }
                let entry = self.details.entries.get(&key)?;
                let target = entry.panel.clients.get(&owner)?;
                let draw = target
                    .drawn
                    .and_then(|id_num| self.selection.cache.get_by_id(space, id, id_num))
                    .map(|hit| &hit.value);
                let pages = target.later_page_ids();
                Some(entry.view(id, draw, Some(pages)))
            })
            .collect()
    }

    /// A paused pull may wait only while the exact offered draw and requested page survive.
    pub(crate) fn detail_offered_result(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        first: (u64, u64, u64),
        result: u64,
    ) -> Result<&LastGood, SelectionReadRefusal> {
        let good = self
            .detail_retained_result(space, owner, id, first, result)
            .ok_or(SelectionReadRefusal::Gone)?;
        self.authorize_detail_read(space, owner, id)?;
        Ok(good)
    }

    fn detail_draw(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        (revision, generation, first): (u64, u64, u64),
    ) -> Option<(&TargetState, &LastGood)> {
        let key = (space.clone(), id.to_owned());
        let entry = self
            .details
            .entries
            .get(&key)
            .filter(|entry| entry.owner == owner && entry.panel.revision == revision)?;
        let target = entry.panel.clients.get(&owner)?;
        if !self.selection_connected(owner)
            || target.generation != generation
            || target.drawn != Some(first)
        {
            return None;
        }
        let base = &self.selection.cache.get_by_id(space, id, first)?.value;
        Some((target, base))
    }

    // Retention proves identity, not readiness. The RPC-facing reads apply both checks.
    fn detail_retained_result(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        first: (u64, u64, u64),
        result: u64,
    ) -> Option<&LastGood> {
        let (target, base) = self.detail_draw(space, owner, id, first)?;
        if result == base.result_id {
            return Some(base);
        }
        target
            .pages
            .kept(target.effective_input.as_ref())
            .iter()
            .find(|page| page.result_id == result)?;
        Some(&self.selection.pages.get_by_id(space, id, result)?.value)
    }

    pub(crate) fn detail_offered_result_kind(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        first: (u64, u64, u64),
        result: u64,
        hash: &str,
    ) -> Result<&KindDefinition, SelectionReadRefusal> {
        let kind = self
            .detail_retained_result(space, owner, id, first, result)
            .and_then(|good| good.kind.as_ref())
            .filter(|kind| kind.hash == hash)
            .ok_or(SelectionReadRefusal::Gone)?;
        self.authorize_detail_read(space, owner, id)?;
        Ok(&kind.definition)
    }

    pub(crate) fn detail_advertised_kind(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        advertised: &PanelKind,
    ) -> Result<&KindDefinition, SelectionReadRefusal> {
        let key = (space.clone(), id.to_owned());
        let fill = self
            .details
            .entries
            .get(&key)
            .filter(|entry| entry.owner == owner && self.selection_connected(owner))
            .and_then(|entry| entry.panel.eval.as_ref())
            .and_then(|eval| eval.fill.as_deref())
            .filter(|kind| {
                kind.kind_hash() == advertised.hash && kind.id().to_string() == advertised.id
            })
            .ok_or(SelectionReadRefusal::Gone)?;
        self.authorize_detail_read(space, owner, id)?;
        Ok(fill.raw_definition())
    }

    fn authorize_detail_read(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
    ) -> Result<(), SelectionReadRefusal> {
        if !self.detail_ready(&(space.clone(), id.to_owned()), owner) {
            return Err(SelectionReadRefusal::NotReady);
        }
        self.current_client_target(space, id, owner).map(|_| ())
    }

    /// Check the offered cursor and both retained ends before treating unreadiness as temporary.
    pub(crate) fn detail_page_offer(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        first: (u64, u64, u64),
        later: &[u64],
        cursor: &str,
    ) -> Result<(), PageRefusal> {
        let (target, base) = self
            .detail_draw(space, owner, id, first)
            .ok_or(PageRefusal::NotOffered)?;
        let mode = paging_of(&base.descriptor)
            .ok_or(PageRefusal::NotPaged)?
            .mode;
        let input = target.effective_input.as_ref();
        let kept = target.pages.kept(input);
        if !kept
            .iter()
            .map(|page| page.result_id)
            .eq(later.iter().copied())
            || !self.detail_tail_retained(space, id, later)
        {
            return Err(PageRefusal::NotOffered);
        }
        target.pages.check(input, mode, cursor)?;
        if !target.idle() {
            return Err(PageRefusal::Busy);
        }
        if !self.detail_ready(&(space.clone(), id.to_owned()), owner) {
            return Err(PageRefusal::Input(SelectionReadRefusal::NotReady));
        }
        Ok(())
    }

    /// A continuation may move the tail, but only its own run may do so for this reply. Its
    /// offered base and tail must still be retained: `detail_draw` checks the base, and an
    /// evicted append tail is no longer the prefix the reply would extend. A snapshot page
    /// replaces its predecessor by design.
    pub(crate) fn detail_page_run(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        first: (u64, u64, u64),
        later: &[u64],
        (cursor, generation): (&str, u64),
    ) -> PageRunState {
        let Some((target, base)) = self.detail_draw(space, owner, id, first) else {
            return PageRunState::Superseded;
        };
        let input = target.effective_input.as_ref();
        let kept = target.pages.kept(input);
        let run = self.page_run(space, id, Audience::Client(owner), generation);
        let exact = match run {
            PageRunState::Published(result) => kept.split_last().is_some_and(|(tail, prefix)| {
                tail.result_id == result
                    && tail.cursor.as_ref() == cursor
                    && tail.generation == generation
                    && match paging_of(&base.descriptor).map(|paging| paging.mode) {
                        Some(PagingMode::Append) => {
                            prefix
                                .iter()
                                .map(|page| page.result_id)
                                .eq(later.iter().copied())
                                && self.detail_tail_retained(space, id, later)
                        }
                        Some(PagingMode::Snapshot) => prefix.is_empty(),
                        None => false,
                    }
                    && self.selection.pages.get_by_id(space, id, result).is_some()
            }),
            PageRunState::Superseded => false,
            _ => {
                target.pages.offer(input) == Some(cursor)
                    && kept
                        .iter()
                        .map(|page| page.result_id)
                        .eq(later.iter().copied())
                    && self.detail_tail_retained(space, id, later)
            }
        };
        if !exact {
            PageRunState::Superseded
        } else if !self.detail_ready(&(space.clone(), id.to_owned()), owner) {
            PageRunState::Pending
        } else {
            run
        }
    }

    pub(crate) fn detail_manifest(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
    ) -> Result<ManifestView, ManifestRefusal> {
        let key = (space.clone(), id.to_owned());
        if !self.detail_ready(&key, owner) {
            return Err(ManifestRefusal::NoManifest(
                MANIFEST_INPUTS_READING.to_owned(),
            ));
        }
        let panel = self.panel(&key).ok_or(ManifestRefusal::NotPluginPanel)?;
        let (eval, manifest, hash) = manifest_of(panel).map_err(ManifestRefusal::NoManifest)?;
        let also = self
            .spaces
            .get(space)
            .into_iter()
            .flat_map(|sp| &sp.panels)
            .filter(|(_, panel)| {
                panel.eval.as_ref().and_then(|eval| eval.hash.as_deref()) == Some(hash)
            })
            .map(|(id, _)| id.clone())
            .collect();
        Ok(ManifestView {
            hash: hash.to_owned(),
            text: manifest.canonical_json(),
            approved: eval.approved.is_some(),
            params: eval.params.clone().unwrap_or_default(),
            unapproved: eval.unapproved.clone(),
            also,
        })
    }

    pub(crate) fn approve_detail(
        &self,
        space: &SpaceId,
        owner: ConnectionId,
        id: &str,
        hash: &str,
        wall: u64,
    ) -> Result<UserApproval, ApproveRefusal> {
        let key = (space.clone(), id.to_owned());
        if !self.detail_ready(&key, owner) {
            return Err(ApproveRefusal::Changed);
        }
        let panel = self.panel(&key).ok_or(ApproveRefusal::NotPluginPanel)?;
        let (eval, manifest, current) = manifest_of(panel).map_err(ApproveRefusal::NoManifest)?;
        if current != hash {
            return Err(ApproveRefusal::Changed);
        }
        if eval.approved.is_some() {
            Ok(UserApproval::Already)
        } else {
            Ok(UserApproval::Record(user_approval(manifest, id, wall)))
        }
    }
}

impl DetailTarget {
    fn new(owner: ConnectionId, turn: u64, spec: DetailSpec) -> Self {
        Self {
            owner,
            turn: Some(turn),
            title: spec.title,
            reads: spec.reads,
            panel: PanelSched {
                revision: 1,
                file: spec.file,
                eval: None,
                shared: TargetState::default(),
                dependent: true,
                approved_manifest: None,
                selection_priority: Priority::Initial,
                explicit_incarnation: None,
                clients: [(
                    owner,
                    TargetState {
                        selection: Some(spec.context),
                        eligible: true,
                        ..TargetState::default()
                    },
                )]
                .into(),
                explicit: None,
                last_good: None,
                last_good_manifest: None,
                prev_runnable_input: None,
                gate: EventGate::default(),
                emit_bucket: None,
                projection: ProjectionState::default(),
            },
        }
    }

    fn view(&self, id: &str, draw: Option<&LastGood>, pages: Option<Vec<u64>>) -> DetailModalView {
        let fill = self
            .panel
            .eval
            .as_ref()
            .and_then(|eval| eval.fill.as_deref());
        let mut announcement = announcement_of(id, &self.panel, fill);
        let target = &self.panel.clients[&self.owner];
        let mut mark = LastGoodMark::Current;
        if announcement.error.is_none() {
            match &target.last {
                Some(last) if last.outcome == RunOutcome::Failed => {
                    announcement.state = PanelState::Failed;
                    announcement.error = Some((
                        last.code.clone().unwrap_or_else(|| "failed".to_owned()),
                        last.message.clone().unwrap_or_default(),
                    ));
                    mark = LastGoodMark::Failed;
                }
                Some(_) => announcement.state = PanelState::Validated,
                None if !target.idle() => announcement.state = PanelState::Fetching,
                None => {}
            }
        }
        announcement.result = draw.map(|good| {
            let mut result = announced_good(
                good,
                mark,
                Some(target.generation),
                target.fresh_result == Some(good.result_id) && target.generation == good.generation,
            );
            result.later_pages = pages.unwrap_or_default();
            result
        });
        announcement.detail_view(&self.title)
    }
}

fn append_winner(
    page: &[RefDigest],
    index: usize,
    wanted: &RefDigest,
    later: impl IntoIterator<Item = impl AsRef<[RefDigest]>>,
) -> bool {
    page.get(index) == Some(wanted)
        && !page[index + 1..].contains(wanted)
        && !later.into_iter().any(|page| page.as_ref().contains(wanted))
}
