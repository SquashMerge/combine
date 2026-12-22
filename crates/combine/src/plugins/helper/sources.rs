//! The source definitions and grants one click in the app writes to settings.json. Unlike
//! `plugin setup`, the app's review also approves a stored definition that is pending or
//! changed, and a declared tool that isn't approved yet, and names each first.

use serde_json::{json, Value};

use combine_protocol::{SourceKind, SourceReview, SourceState, ToolReview};

use super::super::review::{
    cli_source, declared_tools, mcp_source, missing_source, stored_server, stored_state,
};
use super::super::setup::put_definition;
use super::super::starter_sources::Sources;
use crate::approvals::quote_word;
use crate::plugin_manifest::PluginManifest;
use crate::settings::{self, Settings, SETTINGS_MAX_BYTES};

/// The review of each source a plugin declares, and the settings.json that grants them.
pub(super) struct Planned {
    pub(super) reviews: Vec<SourceReview>,
    /// The new settings.json, when there is something to add or approve.
    pub(super) replacement: Option<Vec<u8>>,
}

/// Plans the sources of `manifest` over `current`, which was parsed from `original`. A stored
/// definition wins over the `shipped` one unless `replace` is set, and a definition that is
/// neither stored nor shipped is left missing. `None` when settings.json can't take the result.
pub(super) fn plan(
    original: Option<&[u8]>,
    current: &Settings,
    manifest: &PluginManifest,
    shipped: Option<&Sources>,
    replace: bool,
) -> Option<Planned> {
    let text = original.unwrap_or(b"{\"version\":1}");
    let mut proposed: Value = serde_json::from_slice(text).ok()?;
    let mut changed = false;
    let mut reviews = Vec::new();

    for label in &manifest.capabilities {
        let index = current
            .entries()
            .iter()
            .position(|entry| &entry.label == label);
        let stored = index.map(|index| &current.entries()[index]);
        let offered =
            shipped.and_then(|sources| sources.cli.iter().find(|(entry, _)| &entry.label == label));
        let (review, grant) = match (stored, offered) {
            (Some(old), Some((new, raw)))
                if replace && old.definition_hash != new.definition_hash =>
            {
                put_definition(&mut proposed["cli"], index, raw.clone());
                (
                    cli_source(new, SourceState::Replace),
                    Some(&new.definition_hash),
                )
            }
            (Some(old), _) => {
                let state = stored_state(current.state(old));
                let grant = (state != SourceState::Approved).then_some(&old.definition_hash);
                (cli_source(old, state), grant)
            }
            (None, Some((new, raw))) => {
                put_definition(&mut proposed["cli"], None, raw.clone());
                (
                    cli_source(new, SourceState::Add),
                    Some(&new.definition_hash),
                )
            }
            (None, None) => (missing_source(SourceKind::Cli, label, Vec::new()), None),
        };
        if let Some(hash) = grant {
            proposed["approvals"][label.as_str()] = json!(hash);
            changed = true;
        }
        reviews.push(review);
    }

    let mcp = current.mcp();
    for (label, declared) in declared_tools(manifest) {
        let index = mcp
            .servers()
            .iter()
            .position(|server| server.label == label);
        let stored = index.map(|index| &mcp.servers()[index]);
        let offered = shipped.and_then(|sources| {
            sources
                .mcp
                .iter()
                .find(|(server, _, _)| server.label == label)
        });
        // What is recorded for the label and this plugin doesn't declare.
        let dropped = || -> Vec<String> {
            mcp.approvals()
                .get(label)
                .into_iter()
                .flat_map(|approval| &approval.tools)
                .filter(|tool| !declared.contains(&tool.as_str()))
                .map(|tool| quote_word(tool))
                .collect()
        };
        let unapproved = || -> Vec<ToolReview> {
            declared
                .iter()
                .map(|tool| ToolReview {
                    name: quote_word(tool),
                    approved: false,
                    added: false,
                })
                .collect()
        };
        let (review, hash) = match (stored, offered) {
            (Some(old), Some((new, raw, _)))
                if replace && old.definition_hash != new.definition_hash =>
            {
                put_definition(&mut proposed["mcp"]["servers"], index, raw.clone());
                (
                    mcp_source(new, SourceState::Replace, unapproved(), dropped()),
                    Some(&new.definition_hash),
                )
            }
            (None, Some((new, raw, _))) => {
                put_definition(&mut proposed["mcp"]["servers"], None, raw.clone());
                (
                    mcp_source(new, SourceState::Add, unapproved(), dropped()),
                    Some(&new.definition_hash),
                )
            }
            _ => (
                stored_server(current, label, &declared),
                stored.map(|server| &server.definition_hash),
            ),
        };
        let grant = !matches!(review.state, SourceState::Approved | SourceState::Missing);
        if let Some(hash) = hash.filter(|_| grant) {
            let mut tools: Vec<&str> = declared.clone();
            if review.state == SourceState::AddTools {
                let approved = stored.map_or(&[][..], |server| mcp.effective_tools(server));
                tools.extend(approved.iter().map(String::as_str));
            }
            tools.sort_unstable();
            tools.dedup();
            proposed["mcp"]["approvals"][label] = json!({ "hash": hash, "tools": tools });
            changed = true;
        }
        reviews.push(review);
    }

    let replacement = if changed {
        let text = serde_json::to_string_pretty(&proposed).ok()? + "\n";
        if text.len() > SETTINGS_MAX_BYTES {
            return None;
        }
        settings::parse(&text).ok()?;
        Some(text.into_bytes())
    } else {
        None
    };
    Some(Planned {
        reviews,
        replacement,
    })
}
