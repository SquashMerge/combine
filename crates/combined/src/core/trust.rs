//! What a plugin panel runs is its execution manifest; a user, or the agent that made the panel,
//! approves its hash (SPEC.md, Plugins). The manifest, its canonical text and hash, the lookups
//! over trust.json and the reasons a panel doesn't run. Pure: no I/O.

use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::params::{compact_json, ParamLevel, ParamResolution, ResolvedParam};
use super::plugins::Resolved;
use crate::model::{ContentHash, ManifestApproval, Origin, Release, Scope, TrustFile};

/// The one execution manifest version.
pub const EXECUTION_MANIFEST_VERSION: u64 = 1;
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

/// The normalized manifest of one plugin panel: everything that decides what its loader runs
/// and what it may reach. A title, a placement and a panel ID are outside it.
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
    /// The panel type's paging as (mode, key).
    pub paging: Option<(String, String)>,
    pub params: BTreeMap<String, Value>,
    /// The space settings values the resolution read.
    pub settings: BTreeMap<String, Value>,
}

impl ExecutionManifest {
    /// The manifest of a panel in `space` whose plugin resolved to `resolved` and whose
    /// parameters resolved to `resolution`.
    pub fn from_resolution(
        space: &str,
        resolved: &Resolved<'_>,
        resolution: &ParamResolution,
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
            paging,
            params: resolution
                .params
                .iter()
                .map(|param| (param.name.clone(), param.value.clone()))
                .collect(),
            settings: resolution.settings_read.clone(),
        }
    }

    /// Compact JSON with its keys in byte order at every level.
    pub fn canonical_json(&self) -> String {
        let text = |value: &str| serde_json::to_string(value).unwrap_or_default();
        let capabilities: Vec<String> = self.capabilities.iter().map(|label| text(label)).collect();
        let paging = match &self.paging {
            Some((mode, key)) => format!("{{\"key\":{},\"mode\":{}}}", text(key), text(mode)),
            None => "null".to_owned(),
        };
        format!(
            "{{\"capabilities\":{{\"cli\":[{}]}},\"paging\":{},\"panel_type\":{},\"params\":{},\"plugin\":{{\"hash\":{},\"name\":{},\"release\":{},\"scope\":{}}},\"selection\":null,\"settings\":{},\"space\":{},\"version\":{}}}",
            capabilities.join(","),
            paging,
            text(&self.panel_type),
            compact_json(&self.params),
            text(&self.plugin_hash),
            text(&self.plugin_name),
            text(&self.plugin_release.to_string()),
            text(self.scope.as_str()),
            compact_json(&self.settings),
            text(&self.space),
            EXECUTION_MANIFEST_VERSION,
        )
    }

    /// The lowercase hex SHA-256 of the canonical text.
    pub fn manifest_hash(&self) -> String {
        ContentHash(Sha256::digest(self.canonical_json().as_bytes()).into()).to_hex()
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
    pub fn value_derived_approval(
        &self,
        manifest: &ExecutionManifest,
        panel: &str,
        params: &[ResolvedParam],
    ) -> Option<Origin> {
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
        candidates.sort_by_key(|record| (record.panel != panel, std::cmp::Reverse(record.at_ms)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> ExecutionManifest {
        ExecutionManifest {
            space: "/work/p".into(),
            plugin_name: "jira".into(),
            plugin_release: Release {
                major: 1,
                minor: 2,
                patch: 0,
            },
            scope: Scope::Host,
            plugin_hash: "a".repeat(64),
            panel_type: "issue-list".into(),
            capabilities: Vec::new(),
            paging: None,
            params: BTreeMap::new(),
            settings: BTreeMap::new(),
        }
    }

    fn view<'a>(
        file: &'a TrustFile,
        overlay: &'a BTreeMap<String, ManifestApproval>,
    ) -> TrustView<'a> {
        TrustView { file, overlay }
    }

    #[test]
    fn a_creation_approval_carries_the_origin_of_the_create() {
        let (file, overlay) = (TrustFile::empty(), BTreeMap::new());
        let m = manifest();
        for origin in [Origin::User, Origin::Agent] {
            let made = creation_approval(
                &m,
                "issues",
                &m.plugin_hash,
                origin,
                9,
                &view(&file, &overlay),
            )
            .expect("a create earns an approval");
            assert_eq!(made.origin, origin);
            assert_eq!((made.at_ms, made.panel.as_str()), (9, "issues"));
        }
        let other = "b".repeat(64);
        assert!(creation_approval(
            &m,
            "issues",
            &other,
            Origin::User,
            9,
            &view(&file, &overlay)
        )
        .is_none());
        let agent =
            agent_approval(&m, "issues", &m.plugin_hash, 9, &view(&file, &overlay)).unwrap();
        assert_eq!(agent.origin, Origin::Agent);
    }

    #[test]
    fn a_creation_approval_needs_every_setting_value_approved() {
        let overlay = BTreeMap::new();
        let mut m = manifest();
        m.settings.insert("jira.project".into(), json!("PROJ"));
        let file = TrustFile::empty();
        assert!(creation_approval(
            &m,
            "p",
            &m.plugin_hash,
            Origin::User,
            1,
            &view(&file, &overlay)
        )
        .is_none());
        let file = file.with_value(crate::model::ValueApproval {
            space: "/work/p".into(),
            key: "jira.project".into(),
            value: json!("PROJ"),
            at_ms: 1,
        });
        let made = creation_approval(
            &m,
            "p",
            &m.plugin_hash,
            Origin::User,
            1,
            &view(&file, &overlay),
        );
        assert_eq!(made.map(|a| a.hash), Some(m.manifest_hash()));
    }
}
