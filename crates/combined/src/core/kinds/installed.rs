//! The kinds a plugin ships: phase 4 of the install checks, which parses each kind file and
//! checks the plugin's own `reads` against them (SPEC.md, Kinds across plugins).

use std::collections::BTreeMap;

use crate::core::canonical::canonical_json;
use crate::core::kinds::{parse_kind, Kind};
use crate::model::{KindId, ManifestError, ManifestErrorKind, PluginManifest};

fn refuse(kind: ManifestErrorKind, detail: String) -> ManifestError {
    ManifestError::new(kind, detail)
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
    let major = manifest.release.major;
    let mut kinds: BTreeMap<&str, Kind> = BTreeMap::new();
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
        kinds.insert(name.as_str(), kind);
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
            let Some(kind) = kinds.get(reference.kind.as_str()) else {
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
    Ok(())
}
