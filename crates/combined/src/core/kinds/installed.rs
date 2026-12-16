//! The kinds a plugin ships: phase 4 of the install checks, which parses each kind file and
//! checks the plugin's own `reads` against them, and the index of the kinds the installed
//! plugins hold (SPEC.md, Kinds across plugins).

use std::collections::BTreeMap;
use std::sync::Arc;

use super::built_in::{built_in_kinds, BUILT_IN_KIND_MAJOR};
use crate::core::canonical::canonical_json;
use crate::core::kinds::{parse_kind, Kind};
use crate::model::{KindId, ManifestError, ManifestErrorKind, PluginManifest};
use crate::ports::LoadedPlugin;

fn refuse(kind: ManifestErrorKind, detail: String) -> ManifestError {
    ManifestError::new(kind, detail)
}

/// The same compiled definitions the index resolves, retaining any structural error.
pub(crate) fn shipped_kinds() -> Result<&'static [Arc<Kind>], &'static super::KindError> {
    built_in_kinds()
}

/// Phase 4 of the plugin checks, after `check_loader_files`; the first failure wins.
///
/// 1. Each kind file parses, in list order, as `<plugin>/<name>` at the release's major.
/// 2. A kind that sets a key sets it with the same `selection.schema` as the first earlier kind
///    that sets it.
/// 3. For each panel type that fills a kind, in byte order, each own `reads` entry names a kind
///    that sets a key, and not a key an earlier own entry already names.
pub fn check_plugin_kinds(
    manifest: &PluginManifest,
    files: &[(&str, &[u8])],
) -> Result<(), ManifestError> {
    parse_plugin_kinds(manifest, files).map(drop)
}

/// The same phase 4 checks, retaining the parsed definitions in declaration order.
pub(crate) fn parse_plugin_kinds(
    manifest: &PluginManifest,
    files: &[(&str, &[u8])],
) -> Result<Vec<Kind>, ManifestError> {
    let major = manifest.release.major;
    let mut kinds: Vec<Kind> = Vec::new();
    let mut setters: Vec<(String, String, String)> = Vec::new();
    for name in &manifest.kinds {
        let path = format!("kinds/{name}.json");
        let Some((_, bytes)) = files.iter().find(|(file, _)| *file == path) else {
            continue;
        };
        let Some(id) = KindId::new(&manifest.name, name) else {
            continue;
        };
        let kind = parse_kind(id, major, bytes)
            .map_err(|error| refuse(ManifestErrorKind::Kind, error.to_string()))?;
        if let Some(selection) = kind.selection() {
            if let (Some(key), Some(schema)) = (selection.sets(), selection.schema()) {
                let text = canonical_json(schema.json());
                match setters.iter().find(|(earlier, ..)| earlier == key) {
                    Some((_, earlier_id, earlier_text)) if *earlier_text != text => {
                        return Err(refuse(
                            ManifestErrorKind::Kind,
                            format!(
                                "the kinds {earlier_id} and {} set {key} with different selection.schema",
                                kind.id()
                            ),
                        ));
                    }
                    Some(_) => {}
                    None => setters.push((key.to_owned(), kind.id().to_string(), text)),
                }
            }
        }
        kinds.push(kind);
    }

    for (t, panel) in &manifest.panels {
        if panel.kind.is_none() {
            continue;
        }
        let Some(reads) = &panel.reads else { continue };
        let mut keys: Vec<(usize, &str)> = Vec::new();
        for (i, reference) in reads.iter().enumerate() {
            if reference.plugin != manifest.name || reference.major != major {
                continue;
            }
            let Some(kind) = kinds.iter().find(|kind| kind.id().kind() == reference.kind) else {
                continue;
            };
            let Some(key) = kind.selection().and_then(|selection| selection.sets()) else {
                return Err(refuse(
                    ManifestErrorKind::Panel,
                    format!("panels.{t}.reads[{i}] names {reference}, whose kind sets no key"),
                ));
            };
            if let Some((j, _)) = keys.iter().find(|(_, earlier)| *earlier == key) {
                return Err(refuse(
                    ManifestErrorKind::Panel,
                    format!(
                        "panels.{t}.reads[{i}] names {reference}, which sets {key} as reads[{j}] does"
                    ),
                ));
            }
            keys.push((i, key));
        }
    }
    Ok(kinds)
}

/// The kinds a panel can fill or follow: the built-in kinds, and the kinds of each loaded plugin,
/// by plugin hash. A kind file that fails to parse is absent from its plugin.
#[derive(Debug, Clone, Default)]
pub struct KindIndex {
    plugins: BTreeMap<String, BTreeMap<String, Arc<Kind>>>,
}

impl KindIndex {
    /// An index holding the built-in kinds only.
    pub fn new() -> KindIndex {
        KindIndex::default()
    }

    /// Brings the index to `plugins`: it keeps the kinds of a plugin hash that is still loaded,
    /// parses those of a new one and forgets the rest.
    pub fn refresh(&mut self, plugins: &[LoadedPlugin]) {
        let mut next: BTreeMap<String, BTreeMap<String, Arc<Kind>>> = BTreeMap::new();
        for loaded in plugins {
            let Ok(approved) = &loaded.approved else {
                continue;
            };
            let hash = &approved.hash;
            if next.contains_key(hash) {
                continue;
            }
            if let Some(kept) = self.plugins.remove(hash) {
                next.insert(hash.clone(), kept);
                continue;
            }
            let manifest = &approved.manifest;
            let parsed = approved
                .kinds
                .iter()
                .filter_map(|(name, bytes)| {
                    let id = KindId::new(&manifest.name, name)?;
                    let kind = parse_kind(id, manifest.release.major, bytes).ok()?;
                    Some((name.clone(), Arc::new(kind)))
                })
                .collect();
            next.insert(hash.clone(), parsed);
        }
        self.plugins = next;
    }

    /// The built-in kind `combine/<name>` at `major`.
    pub fn built_in(&self, major: u32, name: &str) -> Option<Arc<Kind>> {
        if major != BUILT_IN_KIND_MAJOR {
            return None;
        }
        built_in_kinds()
            .ok()?
            .iter()
            .find(|kind| kind.id().kind() == name)
            .cloned()
    }

    /// The built-in kinds, in the order they are compiled in.
    pub fn built_ins(&self) -> &'static [Arc<Kind>] {
        built_in_kinds().unwrap_or(&[])
    }

    /// The kinds of the loaded plugin whose hash is `plugin_hash`, in kind-name order; none for
    /// a hash that isn't loaded.
    pub fn plugin_kinds(&self, plugin_hash: &str) -> impl Iterator<Item = &Arc<Kind>> {
        self.plugins
            .get(plugin_hash)
            .into_iter()
            .flat_map(BTreeMap::values)
    }

    /// The kind `name` of the loaded plugin whose hash is `plugin_hash`.
    pub fn plugin_kind(&self, plugin_hash: &str, name: &str) -> Option<Arc<Kind>> {
        self.plugins.get(plugin_hash)?.get(name).cloned()
    }
}
