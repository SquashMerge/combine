//! What a plugin panel runs is its execution manifest; a user, or the agent that made the panel,
//! approves its hash (SPEC.md, Plugins). The manifest, its canonical text and hash, the lookups
//! over trust.json and the reasons a panel doesn't run. Pure: no I/O.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::canonical::{canonical_json, sha256_hex};
use super::kinds::Kind;
use super::params::{compact_json, list_attributes, ParamLevel, ParamResolution, ResolvedParam};
use super::plugins::Resolved;
use super::records::PagingMode;
use crate::model::{
    ContentHash, KindRef, ManifestApproval, Origin, ParamSchema, PopupApproval, Release, Scope,
    TrustFile,
};

/// The one execution manifest version.
pub const EXECUTION_MANIFEST_VERSION: u64 = 2;
/// The most earlier approvals [`TrustView::value_derived_approval`] tries.
pub const VALUE_DERIVE_CANDIDATES_MAX: usize = 16;

/// Why a plugin panel doesn't run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemCode {
    PluginMissing,
    PluginWrongMajor,
    UnknownPanelType,
    PluginUnavailable,
    LockfileMismatch,
    LockfileUnusable,
    SettingsUnusable,
    InvalidParams,
    Untrusted,
    KindMissing,
}

impl ProblemCode {
    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ProblemCode::PluginMissing => "plugin_missing",
            ProblemCode::PluginWrongMajor => "plugin_wrong_major",
            ProblemCode::UnknownPanelType => "unknown_panel_type",
            ProblemCode::PluginUnavailable => "plugin_unavailable",
            ProblemCode::LockfileMismatch => "lockfile_mismatch",
            ProblemCode::LockfileUnusable => "lockfile_unusable",
            ProblemCode::SettingsUnusable => "settings_unusable",
            ProblemCode::InvalidParams => "invalid_params",
            ProblemCode::Untrusted => "untrusted",
            ProblemCode::KindMissing => "kind_missing",
        }
    }
}

/// A code and the daemon's message for why a plugin panel doesn't run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: ProblemCode,
    pub message: String,
    /// The parameter at fault, when one is.
    pub param: Option<String>,
    /// Where that parameter's value came from; none for a missing required value.
    pub level: Option<ParamLevel>,
    /// The space settings key, for a value from a setting.
    pub setting: Option<String>,
}

impl Problem {
    /// A problem with a code and a message and nothing else.
    pub fn new(code: ProblemCode, message: String) -> Problem {
        Problem {
            code,
            message,
            param: None,
            level: None,
            setting: None,
        }
    }

    /// The problem of a manifest nobody approved.
    pub fn untrusted(manifest_hash: &str) -> Problem {
        Problem::new(
            ProblemCode::Untrusted,
            format!(
                "the execution manifest isn't approved on this host; the user approves it with combine trust approve {manifest_hash}"
            ),
        )
    }
}

/// The kind a panel type fills, as the manifest holds it: everything that decides how the
/// panel's records are checked and which selection it sets. A kind's view and title are
/// outside it.
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestKind {
    /// `<plugin>/<kind>`.
    pub id: String,
    pub major: u32,
    /// The kind's contract hash.
    pub contract: String,
    /// The kind file's `record`: a registry record type's name or a schema object.
    pub record: Value,
    /// The kind file's `selection` member as written, when it has one.
    pub selection: Option<Value>,
    /// The kind's paging as (mode, key).
    pub paging: Option<(String, String)>,
}

impl ManifestKind {
    /// The manifest's view of `kind`.
    pub fn of(kind: &Kind) -> ManifestKind {
        let member = |name: &str| kind.definition().get(name).cloned();
        ManifestKind {
            id: kind.id().to_string(),
            major: kind.major(),
            contract: kind.contract_hash().to_owned(),
            record: member("record").unwrap_or(Value::Null),
            selection: member("selection"),
            paging: kind.paging().map(|paging| {
                let mode = match paging.mode {
                    PagingMode::Append => "append",
                    PagingMode::Snapshot => "snapshot",
                };
                (mode.to_owned(), paging.key.clone())
            }),
        }
    }
}

/// One selection key a panel reads.
#[derive(Debug, Clone, PartialEq)]
pub enum ManifestRead {
    /// A key without a kind's contract: the filled kind's own default read, `selection.reads` of
    /// the kind file, or a key a page type's `loads_for` names.
    Default { key: String },
    /// A kind the panel type names in `reads`: the key it sets, the pointer of the value it
    /// sets there and that value's schema.
    Reference {
        key: String,
        /// The reference as the panel type wrote it.
        kind: String,
        value: String,
        schema: Value,
    },
}

impl ManifestRead {
    /// The read of the key the kind `kind` sets, for the reference `r`; none when the kind sets
    /// no key.
    pub fn reference(r: &KindRef, kind: &Kind) -> Option<ManifestRead> {
        let selection = kind.selection()?;
        Some(ManifestRead::Reference {
            key: selection.sets()?.to_owned(),
            kind: r.to_string(),
            value: selection.value()?.to_owned(),
            schema: kind.definition().get("selection")?.get("schema")?.clone(),
        })
    }

    /// The read of the key the kind's own selection reads; none when it reads none.
    pub fn default_of(kind: &Kind) -> Option<ManifestRead> {
        Some(ManifestRead::Default {
            key: kind.selection()?.reads()?.to_owned(),
        })
    }
}

/// The kinds a plugin panel's manifest holds: the kind its panel type fills and the keys it
/// reads, in the panel type's order.
#[derive(Debug, Clone)]
pub struct PanelKinds {
    pub filled: Option<Arc<Kind>>,
    pub reads: Vec<ManifestRead>,
}

impl PanelKinds {
    /// A panel type that fills no kind and reads no key.
    pub fn none() -> PanelKinds {
        PanelKinds {
            filled: None,
            reads: Vec::new(),
        }
    }
}

/// What decides whether a panel runs again: the manifest hash, and the filled kind's hash when
/// the panel fills one.
pub fn input_hash(manifest_hash: &str, kind_hash: Option<&str>) -> String {
    match kind_hash {
        None => manifest_hash.to_owned(),
        Some(kind_hash) => sha256_hex(&format!("{manifest_hash}\n{kind_hash}")),
    }
}

/// The normalized manifest of one plugin panel: everything that decides what its loader runs
/// and what it may reach. A title, a placement and a panel ID are outside it.
///
/// Its canonical text is version 2 (SPEC.md, Security model).
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionManifest {
    pub space: String,
    pub plugin_name: String,
    pub plugin_release: Release,
    pub scope: Scope,
    pub plugin_hash: String,
    pub panel_type: String,
    /// The CLI labels the plugin declares, in byte order.
    pub capabilities: Vec<String>,
    /// The MCP `server/tool` names the plugin declares, in byte order.
    pub mcp_capabilities: Vec<String>,
    /// The panel type's paging as (mode, key).
    pub paging: Option<(String, String)>,
    pub params: BTreeMap<String, Value>,
    /// The space settings values the resolution read.
    pub settings: BTreeMap<String, Value>,
    /// The kind the panel type fills, when it fills one.
    pub kind: Option<ManifestKind>,
    /// Whether the plugin's own page draws the panel. The text says so only when it does, so every
    /// other panel keeps the text and hash it was approved with.
    pub page: bool,
    /// The selection keys the panel reads, in order.
    pub reads: Vec<ManifestRead>,
}

impl ExecutionManifest {
    /// The manifest of a panel in `space` whose plugin resolved to `resolved`, whose parameters
    /// resolved to `resolution` and whose kinds resolved to `kinds`.
    pub fn from_resolution(
        space: &str,
        resolved: &Resolved<'_>,
        resolution: &ParamResolution,
        kinds: &PanelKinds,
    ) -> ExecutionManifest {
        let manifest = &resolved.plugin.manifest;
        let paging = resolved.panel_type.paging.as_ref().and_then(|paging| {
            let text = |name: &str| paging.get(name)?.as_str().map(str::to_owned);
            Some((text("mode")?, text("key")?))
        });
        ExecutionManifest {
            space: space.to_owned(),
            plugin_name: manifest.name.clone(),
            plugin_release: manifest.release,
            scope: resolved.install.scope.clone(),
            plugin_hash: resolved.plugin.hash.clone(),
            panel_type: resolved.panel_type_name.clone(),
            capabilities: manifest.capabilities.clone(),
            mcp_capabilities: manifest.mcp_capabilities.clone(),
            paging,
            params: resolution
                .params
                .iter()
                .map(|param| (param.name.clone(), param.value.clone()))
                .collect(),
            settings: resolution.settings_read.clone(),
            kind: kinds.filled.as_deref().map(ManifestKind::of),
            page: resolved.panel_type.page.is_some(),
            reads: kinds.reads.clone(),
        }
    }

    /// Compact JSON with its keys in byte order at every level.
    pub fn canonical_json(&self) -> String {
        self.text_in(Some(&self.space))
    }

    /// The canonical text for `space`, or with `null` in its place for every space.
    fn text_in(&self, space: Option<&str>) -> String {
        let text = |value: &str| serde_json::to_string(value).unwrap_or_default();
        let labels = |names: &[String]| {
            names
                .iter()
                .map(|name| text(name))
                .collect::<Vec<_>>()
                .join(",")
        };
        let paging = |paging: &Option<(String, String)>| match paging {
            Some((mode, key)) => format!("{{\"key\":{},\"mode\":{}}}", text(key), text(mode)),
            None => "null".to_owned(),
        };
        let kind = match &self.kind {
            Some(kind) => format!(
                "{{\"contract\":{},\"id\":{},\"major\":{},\"paging\":{},\"record\":{},\"selection\":{}}}",
                text(&kind.contract),
                text(&kind.id),
                kind.major,
                paging(&kind.paging),
                canonical_json(&kind.record),
                kind.selection
                    .as_ref()
                    .map_or("null".to_owned(), canonical_json),
            ),
            None => "null".to_owned(),
        };
        let reads: Vec<String> = self
            .reads
            .iter()
            .map(|read| match read {
                ManifestRead::Default { key } => {
                    format!(
                        "{{\"key\":{},\"kind\":null,\"schema\":null,\"value\":null}}",
                        text(key)
                    )
                }
                ManifestRead::Reference {
                    key,
                    kind,
                    value,
                    schema,
                } => format!(
                    "{{\"key\":{},\"kind\":{},\"schema\":{},\"value\":{}}}",
                    text(key),
                    text(kind),
                    canonical_json(schema),
                    text(value),
                ),
            })
            .collect();
        format!(
            "{{\"capabilities\":{{\"cli\":[{}],\"mcp\":[{}]}},\"kind\":{},{}\"paging\":{},\"panel_type\":{},\"params\":{},\"plugin\":{{\"hash\":{},\"name\":{},\"release\":{},\"scope\":{}}},\"reads\":[{}],\"settings\":{},\"space\":{},\"version\":{}}}",
            labels(&self.capabilities),
            labels(&self.mcp_capabilities),
            kind,
            if self.page { "\"page\":true," } else { "" },
            paging(&self.paging),
            text(&self.panel_type),
            compact_json(&self.params),
            text(&self.plugin_hash),
            text(&self.plugin_name),
            text(&self.plugin_release.to_string()),
            text(self.scope.as_str()),
            reads.join(","),
            compact_json(&self.settings),
            space.map_or_else(|| "null".to_owned(), text),
            EXECUTION_MANIFEST_VERSION,
        )
    }

    /// The lowercase hex SHA-256 of the canonical text.
    pub fn manifest_hash(&self) -> String {
        text_hash(&self.canonical_json())
    }

    /// What one approval of this View of a detail popup covers in every space on this host: the
    /// hash of the canonical text with `null` as its space, which no panel's own manifest has.
    /// `None` when the approval counts for its space only: the plugin is a project's, or the
    /// View declares a parameter (`params` is its panel type's) that a space setting or the list
    /// panel's own file can fill, whether or not either does here. For a given manifest hash the
    /// answer never changes.
    pub fn every_space_hash(&self, params: &ParamSchema) -> Option<String> {
        let passed = list_attributes(&self.plugin_name, self.plugin_release.major);
        let bound = params.properties.iter().any(|(name, prop)| {
            prop.setting.is_some() || passed.iter().any(|(given, _)| given == name)
        });
        (self.scope == Scope::Host && !bound).then(|| text_hash(&self.text_in(None)))
    }
}

fn text_hash(text: &str) -> String {
    ContentHash(Sha256::digest(text.as_bytes()).into()).to_hex()
}

/// What an update of a panel's plugin lets the panel do that its approval didn't cover.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateAdds {
    /// CLI labels.
    pub commands: Vec<String>,
    /// MCP `server/tool` names.
    pub tools: Vec<String>,
    /// The filled kind's id, when its contract is another one.
    pub kind: Option<String>,
}

impl ExecutionManifest {
    /// What this manifest adds to the approved one `before`, when an update of the plugin is all
    /// that sets them apart: its release within the major, its hash, the commands and tools it declares, and the
    /// contract, record type and paging of the kind the panel fills, if the plugin owns it.
    /// `None` when the plugin is the same or anything else differs. The comparison is of the
    /// whole of `before` with only those fields replaced, so a field it doesn't name counts.
    pub fn updated_from(&self, before: &ExecutionManifest) -> Option<UpdateAdds> {
        if self.plugin_hash == before.plugin_hash {
            return None;
        }
        // As the resolver has it: another major of the plugin is another install.
        let owned = |kind: &ManifestKind| {
            let owner = kind.id.split_once('/').map(|(plugin, _)| plugin);
            owner == Some(self.plugin_name.as_str()) && kind.major == self.plugin_release.major
        };
        let mut same = before.clone();
        // The major stays: with the plugin and the panel type it is the panel's own reference.
        same.plugin_release = Release {
            major: before.plugin_release.major,
            ..self.plugin_release
        };
        same.plugin_hash.clone_from(&self.plugin_hash);
        same.capabilities.clone_from(&self.capabilities);
        same.mcp_capabilities.clone_from(&self.mcp_capabilities);
        let kind = self.kind.as_ref().filter(|kind| owned(kind));
        if let (Some(old), Some(new)) = (&mut same.kind, kind) {
            old.contract.clone_from(&new.contract);
            old.record.clone_from(&new.record);
            old.paging.clone_from(&new.paging);
        }
        if same != *self {
            return None;
        }
        let added = |now: &[String], then: &[String]| {
            let new = now.iter().filter(|name| !then.contains(name));
            new.cloned().collect()
        };
        Some(UpdateAdds {
            commands: added(&self.capabilities, &before.capabilities),
            tools: added(&self.mcp_capabilities, &before.mcp_capabilities),
            kind: (self.kind != before.kind)
                .then(|| self.kind.as_ref().map(|kind| kind.id.clone()))
                .flatten(),
        })
    }
}

/// trust.json together with the approvals the daemon holds in memory until they are written.
#[derive(Debug, Clone, Copy)]
pub struct TrustView<'a> {
    pub file: &'a TrustFile,
    pub overlay: &'a BTreeMap<String, ManifestApproval>,
}

impl TrustView<'_> {
    fn records(&self) -> impl Iterator<Item = &ManifestApproval> {
        self.file.manifests().iter().chain(self.overlay.values())
    }

    /// Who approved the manifest with this hash, if anyone did.
    pub fn approval(&self, hash: &str) -> Option<Origin> {
        self.records()
            .filter(|record| record.hash == hash)
            .map(|record| record.origin)
            .min()
    }

    /// Whether the user approved the popup View with this [`ExecutionManifest::every_space_hash`]
    /// for every space.
    pub fn every_space_approval(&self, hash: &str) -> Option<Origin> {
        let approved = self.file.popups().iter().any(|held| held.hash == hash);
        approved.then_some(Origin::User)
    }

    /// Whether a user approved `value` for `key` in `space`, by an approval of a manifest that
    /// read it or by a value approval. Agent records approve no value.
    pub fn value_approved(&self, space: &str, key: &str, value: &Value) -> bool {
        self.records().any(|record| {
            record.origin == Origin::User
                && record.space == space
                && record.settings.get(key) == Some(value)
        }) || self
            .file
            .values()
            .iter()
            .any(|record| record.space == space && record.key == key && record.value == *value)
    }

    /// The origin of an earlier approval the manifest follows by value alone: one of the same
    /// space whose manifest matches this one in every respect except the setting values, where
    /// every value that differs is one a user approved. It is a rule, not a record, and writes
    /// nothing. At most [`VALUE_DERIVE_CANDIDATES_MAX`] earlier approvals are tried: those of
    /// `panel` first, then the others, newest first in each group.
    pub fn value_derived_approval<'p>(
        &self,
        manifest: &ExecutionManifest,
        panel: impl Into<Option<&'p str>>,
        params: &[ResolvedParam],
    ) -> Option<Origin> {
        let panel = panel.into();
        if manifest.settings.is_empty() {
            return None;
        }
        let mut candidates: Vec<&ManifestApproval> = self
            .records()
            .filter(|record| {
                record.space == manifest.space
                    && record.settings.keys().eq(manifest.settings.keys())
            })
            .collect();
        candidates.sort_by_key(|record| {
            (
                panel.is_some_and(|panel| record.panel != panel),
                std::cmp::Reverse(record.at_ms),
            )
        });
        candidates.truncate(VALUE_DERIVE_CANDIDATES_MAX);
        candidates.into_iter().find_map(|record| {
            let differing: Vec<&String> = manifest
                .settings
                .iter()
                .filter(|(key, value)| record.settings.get(*key) != Some(*value))
                .map(|(key, _)| key)
                .collect();
            if differing.is_empty()
                || !differing
                    .iter()
                    .all(|key| self.value_approved(&manifest.space, key, &manifest.settings[*key]))
            {
                return None;
            }
            let mut derived = manifest.clone();
            for key in differing {
                let earlier = &record.settings[key];
                derived.settings.insert(key.clone(), earlier.clone());
                for param in params {
                    if param.from == ParamLevel::Setting && param.setting.as_ref() == Some(key) {
                        derived.params.insert(param.name.clone(), earlier.clone());
                    }
                }
            }
            (derived.manifest_hash() == record.hash).then_some(record.origin)
        })
    }

    /// The settings keys the manifest read whose values nobody approved, in byte order.
    pub fn unapproved_settings(&self, manifest: &ExecutionManifest) -> Vec<String> {
        manifest
            .settings
            .iter()
            .filter(|(key, value)| !self.value_approved(&manifest.space, key, value))
            .map(|(key, _)| key.clone())
            .collect()
    }
}

/// The approval a panel earns by the write that created it, with `origin`: only when the
/// manifest's plugin is the one the create resolved, every setting value it read is one a user
/// approved, and no approval of its hash exists.
pub fn creation_approval(
    manifest: &ExecutionManifest,
    panel: &str,
    mark_plugin_hash: &str,
    origin: Origin,
    wall_ms: u64,
    view: &TrustView<'_>,
) -> Option<ManifestApproval> {
    let hash = manifest.manifest_hash();
    let earned = manifest.plugin_hash == mark_plugin_hash
        && view.unapproved_settings(manifest).is_empty()
        && view.approval(&hash).is_none();
    earned.then(|| ManifestApproval {
        hash,
        space: manifest.space.clone(),
        panel: panel.to_owned(),
        origin,
        at_ms: wall_ms,
        settings: manifest.settings.clone(),
    })
}

/// The approval a panel an agent created earns by that write.
pub fn agent_approval(
    manifest: &ExecutionManifest,
    panel: &str,
    mark_plugin_hash: &str,
    wall_ms: u64,
    view: &TrustView<'_>,
) -> Option<ManifestApproval> {
    creation_approval(
        manifest,
        panel,
        mark_plugin_hash,
        Origin::Agent,
        wall_ms,
        view,
    )
}

/// The approval a user gives the panel's manifest from the app: it approves every space-settings
/// value the manifest read, as `combine trust approve` does.
pub fn user_approval(manifest: &ExecutionManifest, panel: &str, wall_ms: u64) -> ManifestApproval {
    ManifestApproval {
        hash: manifest.manifest_hash(),
        space: manifest.space.clone(),
        panel: panel.to_owned(),
        origin: Origin::User,
        at_ms: wall_ms,
        settings: manifest.settings.clone(),
    }
}

/// The approval a user gives a View of a detail popup for every space, by its
/// [`ExecutionManifest::every_space_hash`].
pub fn popup_approval(manifest: &ExecutionManifest, hash: &str, wall_ms: u64) -> PopupApproval {
    PopupApproval {
        plugin: manifest.plugin_name.clone(),
        release: manifest.plugin_release,
        panel_type: manifest.panel_type.clone(),
        hash: hash.to_owned(),
        at_ms: wall_ms,
    }
}
