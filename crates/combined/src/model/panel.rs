//! Panels the daemon stores: where one lives and what a view panel's `panel.json` holds.

use std::collections::BTreeMap;

use combine_protocol::{CreatedBy, PageHosts, Renderer};
use serde_json::Value;

use crate::model::{FollowedPath, PluginRef};

/// Where a panel lives: in the project, or in the daemon's own data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifetime {
    Persistent,
    Scratch,
}

/// What a plugin panel's `panel.json` holds besides the common fields: the panel type it uses
/// and the parameter values it sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPanelFile {
    pub reference: PluginRef,
    /// Scalar values only, by parameter name.
    pub params: BTreeMap<String, Value>,
}

/// What draws a view panel: a built-in renderer, or a plugin's panel type. A `File` panel is a
/// Markdown panel whose text is a project file's; it has no content file of its own. A
/// `Web` panel is a page the panel's folder holds, with the sites it may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelBody {
    Static(Renderer),
    Plugin(PluginPanelFile),
    File(FollowedPath),
    Web(PageHosts),
}

impl PanelBody {
    /// The renderer of a static, file or web panel; a plugin panel has none.
    pub fn renderer(&self) -> Option<Renderer> {
        match self {
            PanelBody::Static(renderer) => Some(*renderer),
            PanelBody::File(_) => Some(Renderer::Markdown),
            PanelBody::Web(_) => Some(Renderer::Web),
            PanelBody::Plugin(_) => None,
        }
    }

    /// The renderer a client is told: `records` for a plugin panel, which a client draws as
    /// records.
    pub fn wire_renderer(&self) -> Renderer {
        match self {
            PanelBody::Static(renderer) => *renderer,
            PanelBody::File(_) => Renderer::Markdown,
            PanelBody::Web(_) => Renderer::Web,
            PanelBody::Plugin(_) => Renderer::Records,
        }
    }
}

/// The fields of a view panel's `panel.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewPanelFile {
    pub body: PanelBody,
    pub title: Option<String>,
    pub idempotency_key: Option<String>,
    pub created_by: Option<CreatedBy>,
    /// The layout tile the creator asked to show the panel in; stored, applied by M2-S7.
    pub placement: Option<String>,
}
