//! A panel kind's id, `<plugin>/<kind>` (SPEC.md, Panel kinds). Pure: no I/O.

use std::fmt;

use super::plugin_manifest::{number_part, valid_plugin_name, BUILT_IN_PLUGIN};

/// `[a-z][a-z0-9-]{0,31}`.
pub fn valid_kind_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A kind's id: the plugin that provides it and its name in that plugin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindId {
    plugin: String,
    kind: String,
}

impl KindId {
    /// The id of `kind` in `plugin`, when both are valid names.
    pub fn new(plugin: &str, kind: &str) -> Option<KindId> {
        (valid_plugin_name(plugin) && valid_kind_name(kind)).then(|| KindId {
            plugin: plugin.to_owned(),
            kind: kind.to_owned(),
        })
    }

    /// Parses `<plugin>/<kind>`.
    pub fn parse(text: &str) -> Option<KindId> {
        let (plugin, kind) = text.split_once('/')?;
        KindId::new(plugin, kind)
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Whether the id is in the reserved `combine/` namespace.
    pub fn is_built_in(&self) -> bool {
        self.plugin == BUILT_IN_PLUGIN
    }

    /// The name of the record type this kind defines at `major`: `<plugin>/<kind>@<major>`.
    pub fn record_type_name(&self, major: u32) -> String {
        format!("{}/{}@{major}", self.plugin, self.kind)
    }
}

impl fmt::Display for KindId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.plugin, self.kind)
    }
}

/// `<plugin>@<major>/<kind>`: a kind as a panel type names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindRef {
    pub plugin: String,
    pub major: u32,
    pub kind: String,
}

impl KindRef {
    /// Parses `<plugin>@<major>/<kind>`.
    pub fn parse(text: &str) -> Option<KindRef> {
        let (plugin, rest) = text.split_once('@')?;
        let (major, kind) = rest.split_once('/')?;
        let major = number_part(major)?;
        if !valid_plugin_name(plugin) || !valid_kind_name(kind) {
            return None;
        }
        Some(KindRef {
            plugin: plugin.to_owned(),
            major,
            kind: kind.to_owned(),
        })
    }

    /// The kind's id, without the major.
    pub fn id(&self) -> KindId {
        KindId {
            plugin: self.plugin.clone(),
            kind: self.kind.clone(),
        }
    }
}

impl fmt::Display for KindRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}/{}", self.plugin, self.major, self.kind)
    }
}
