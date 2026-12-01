//! What a plugin panel runs is its execution manifest; a user, or the agent that made the panel,
//! approves its hash (SPEC.md, Plugins). The manifest, its canonical text and hash, the lookups
//! over trust.json and the reasons a panel doesn't run. Pure: no I/O.

use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::params::{compact_json, ParamLevel, ParamResolution};
use super::plugins::Resolved;
use crate::model::{ContentHash, ManifestApproval, Origin, Release, Scope, TrustFile};

/// The one execution manifest version.
pub const EXECUTION_MANIFEST_VERSION: u64 = 1;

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

    /// Whether a user approved `value` for `key` in `space`. Agent records approve no value.
    pub fn value_approved(&self, space: &str, key: &str, value: &Value) -> bool {
        self.records().any(|record| {
            record.origin == Origin::User
                && record.space == space
                && record.settings.get(key) == Some(value)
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

/// The approval a panel an agent created earns by that write: only when the manifest's plugin is
/// the one the create resolved, every setting value it read is one a user approved, and no
/// approval of its hash exists.
pub fn agent_approval(
    manifest: &ExecutionManifest,
    panel: &str,
    mark_plugin_hash: &str,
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
        origin: Origin::Agent,
        at_ms: wall_ms,
        settings: manifest.settings.clone(),
    })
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
