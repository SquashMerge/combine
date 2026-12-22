//! Starter sidecar admission. The settings parser checks the resolved definitions and
//! their dependencies in isolation, before any host settings are considered.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::plugin_manifest::PluginManifest;
use crate::settings::{self, Entry, McpServer};
use crate::strict_json::parse_strict;

const MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Program {
    Gh,
    Acli,
}

impl Program {
    fn parse(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "gh" => Some(Self::Gh),
            "acli" => Some(Self::Acli),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Gh => "gh",
            Self::Acli => "acli",
        }
    }

    pub(super) fn sign_in(self) -> &'static str {
        match self {
            Self::Gh => "gh auth login",
            Self::Acli => "acli jira auth login",
        }
    }
}

pub(super) struct Declarations {
    cli: Vec<(Program, Value)>,
    mcp: Vec<(Value, Vec<String>)>,
}

pub(super) struct Sources {
    pub cli: Vec<(Entry, Value)>,
    pub mcp: Vec<(McpServer, Value, Vec<String>)>,
}

fn has_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(fields) => fields.values().any(has_null),
        Value::Array(items) => items.iter().any(has_null),
        _ => false,
    }
}

fn has_keys(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == keys.len() && keys.iter().all(|k| object.contains_key(*k))
    })
}

impl Declarations {
    pub(super) fn parse(bytes: &[u8], manifest: &PluginManifest) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("sources.json exceeds 64 KiB".to_owned());
        }
        let root = parse_strict(bytes)
            .map_err(|e| format!("sources.json: {e}"))?
            .to_value();
        if !has_keys(&root, &["version", "cli", "mcp"])
            || root["version"].as_u64() != Some(1)
            || has_null(&root)
        {
            return Err(
                "sources.json must be a v1 object with cli and mcp arrays and no nulls".to_owned(),
            );
        }
        let cli = root["cli"]
            .as_array()
            .ok_or("sources.json cli must be an array")?;
        let mcp = root["mcp"]
            .as_array()
            .ok_or("sources.json mcp must be an array")?;
        if cli.len() > settings::CLI_ENTRIES_MAX || mcp.len() > settings::MCP_SERVERS_MAX {
            return Err("sources.json declares too many sources".to_owned());
        }

        let mut cli_labels = BTreeSet::new();
        let mut declared_cli = Vec::with_capacity(cli.len());
        for entry in cli {
            let label = entry["label"].as_str().filter(|l| settings::valid_label(l));
            let Some(label) = label.filter(|l| cli_labels.insert(*l)) else {
                return Err("sources.json has an invalid or repeated CLI label".to_owned());
            };
            let Some(program) = Program::parse(&entry["program"]) else {
                return Err(format!("sources.json CLI {label} must name gh or acli"));
            };
            if !entry["args"].is_array()
                || entry
                    .get("mode")
                    .is_some_and(|mode| mode.as_str() != Some("run"))
                || entry.get("env").is_some_and(|env| !has_keys(env, &[]))
                || entry.get("slots").is_some_and(|slots| {
                    slots
                        .as_object()
                        .is_none_or(|slots| slots.values().any(|slot| !slot.is_object()))
                })
                || entry
                    .get("not_found")
                    .is_some_and(|nf| !has_keys(nf, &["status", "check"]))
            {
                return Err(format!(
                    "sources.json CLI {label} has an invalid entry shape"
                ));
            }
            declared_cli.push((program, entry.clone()));
        }

        let mut server_labels = BTreeSet::new();
        let mut pairs = BTreeSet::new();
        let mut declared_mcp = Vec::with_capacity(mcp.len());
        for entry in mcp {
            let server = &entry["server"];
            if !has_keys(entry, &["server", "tools"])
                || !has_keys(
                    server,
                    &[
                        "label",
                        "transport",
                        "url",
                        "bearer_env",
                        "timeout_ms",
                        "ttl_ms",
                    ],
                )
                || server["transport"].as_str() != Some("http")
            {
                return Err("sources.json MCP entries require an HTTP server and tools".to_owned());
            }
            let label = server["label"]
                .as_str()
                .filter(|l| settings::valid_label(l));
            let Some(label) = label.filter(|l| server_labels.insert(*l)) else {
                return Err("sources.json has an invalid or repeated MCP label".to_owned());
            };
            let tools = entry["tools"]
                .as_array()
                .filter(|tools| (1..=settings::MCP_TOOLS_MAX).contains(&tools.len()))
                .ok_or_else(|| {
                    format!("sources.json MCP {label} requires a bounded, nonempty tool list")
                })?;
            let mut names = BTreeSet::new();
            for tool in tools {
                let name = tool.as_str().filter(|n| settings::valid_mcp_tool(n));
                let Some(name) = name.filter(|n| names.insert(*n)) else {
                    return Err(format!(
                        "sources.json MCP {label} has an invalid or repeated tool"
                    ));
                };
                pairs.insert(format!("{label}/{name}"));
            }
            declared_mcp.push((
                server.clone(),
                names.into_iter().map(str::to_owned).collect(),
            ));
        }
        if cli_labels != manifest.capabilities.iter().map(String::as_str).collect()
            || pairs != manifest.mcp_capabilities.iter().cloned().collect()
        {
            return Err(
                "sources.json labels and tool pairs don't match plugin.json capabilities"
                    .to_owned(),
            );
        }
        Ok(Self {
            cli: declared_cli,
            mcp: declared_mcp,
        })
    }

    pub(super) fn programs(&self) -> BTreeSet<Program> {
        self.cli.iter().map(|(program, _)| *program).collect()
    }

    /// The programs of the CLI definitions whose label `wanted` picks.
    pub(super) fn programs_of(&self, wanted: impl Fn(&str) -> bool) -> BTreeSet<Program> {
        self.cli
            .iter()
            .filter(|(_, definition)| definition["label"].as_str().is_some_and(&wanted))
            .map(|(program, _)| *program)
            .collect()
    }

    pub(super) fn resolve(self, paths: &BTreeMap<Program, String>) -> Result<Sources, String> {
        let cli = self
            .cli
            .into_iter()
            .map(|(program, mut definition)| {
                let path = paths
                    .get(&program)
                    .ok_or_else(|| format!("missing {} path", program.name()))?;
                definition["program"] = json!(path);
                Ok(definition)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let raw = json!({
            "version": 1, "cli": cli,
            "mcp": { "servers": self.mcp.iter().map(|(server, _)| server).collect::<Vec<_>>() },
        });
        let checked =
            settings::parse(&raw.to_string()).map_err(|e| format!("sources.json: {e}"))?;
        Ok(Sources {
            cli: checked.entries().iter().cloned().zip(cli).collect(),
            mcp: checked
                .mcp()
                .servers()
                .iter()
                .cloned()
                .zip(self.mcp)
                .map(|(checked, (definition, tools))| (checked, definition, tools))
                .collect(),
        })
    }
}
