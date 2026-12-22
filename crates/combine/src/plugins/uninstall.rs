//! `combine plugin uninstall <name>`: removes one install record from trust.json and then the
//! store folder no install names any more. It needs only the record: a copy or a settings.json
//! that can't be read changes what the review says, never whether the uninstall works, and the
//! project of a project install needn't exist. settings.json and every approval stay.
//!
//! The new trust.json is the commit point, written before any file is deleted. Stopped before
//! it, nothing has changed; stopped after it, at most an unnamed store folder is left, which the
//! daemon never reads and the next install or uninstall removes. The other order could leave a
//! record whose files are gone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use combine_protocol::{KeptSources, PluginReview, SourceKind, SourceState};

use super::{
    clean_store, exit_code, failed, find_install, lock_trust, read_installed, read_trust, refused,
    review, scope_text, shown_of, write_trust, Installed, Shown, Step, Stop, Store, TRUST_FILE,
};
use crate::approvals::{quote_word, Confirm, ConfirmError};
use crate::kinds::Kind;
use crate::plugin_manifest::RefreshPolicy;
use crate::plugin_store::{self, PLUGINS_DIR};
use crate::settings::Settings;
use crate::trust_file::{PluginInstall, Scope, TrustFile};

/// An uninstall as it was reviewed.
pub(super) struct Planned {
    pub(super) review: PluginReview,
    pub(super) shown: Shown,
    /// The plugins with a panel type that refreshes on an event of the removed one.
    refreshes: Vec<String>,
}

/// What [`remove`] left behind once the record was gone.
pub(super) enum Removed {
    Complete,
    /// No install names this store folder, and it couldn't be deleted.
    FilesLeft(PathBuf),
}

fn not_installed(file: &TrustFile, scope: &Scope, name: &str) -> Stop {
    let mut message = format!(
        "{} isn't installed for {}.",
        quote_word(name),
        scope_text(scope)
    );
    let elsewhere: Vec<String> = file
        .plugins()
        .iter()
        .filter(|install| install.name == name)
        .map(|install| scope_text(&install.scope))
        .collect();
    if !elsewhere.is_empty() {
        message.push_str(&format!(" It is installed for: {}.", elsewhere.join(", ")));
    }
    Stop::Refused(message)
}

/// The sources the removed copy declares that stay approved, each named with its kind.
fn kept_sources(settings: Option<&Settings>, copy: Option<&Installed>) -> KeptSources {
    let Some(copy) = copy else {
        return KeptSources::CopyUnusable {};
    };
    let Some(settings) = settings else {
        return KeptSources::SettingsUnusable {};
    };
    let labels: BTreeSet<String> = review::declared_sources(&copy.manifest, Some(settings))
        .into_iter()
        .filter(|source| matches!(source.state, SourceState::Approved | SourceState::AddTools))
        .map(|source| {
            let kind = match source.kind {
                SourceKind::Cli => "cli",
                SourceKind::Mcp => "mcp",
            };
            format!("{kind} {}", source.label)
        })
        .collect();
    KeptSources::Known {
        labels: labels.into_iter().collect(),
    }
}

/// Whether `copy` has a panel type that fills or follows a kind of `removed` which `remaining`,
/// the kinds of the copy used instead, doesn't hold.
fn depends_on(
    copy: &Installed,
    removed: &PluginInstall,
    remaining: Option<&BTreeMap<String, Kind>>,
) -> bool {
    copy.manifest.panels.values().any(|panel| {
        panel
            .kind
            .iter()
            .chain(panel.reads.iter().flatten())
            .any(|kind| {
                kind.plugin == removed.name
                    && kind.major == removed.release.major
                    && !remaining.is_some_and(|kinds| kinds.contains_key(&kind.kind))
            })
    })
}

/// Whether `copy` has a panel type that refreshes on an event of `removed` which the copy used
/// instead doesn't declare.
fn refreshes_on(copy: &Installed, removed: &str, remaining: Option<&Installed>) -> bool {
    let prefix = format!("plugin/{removed}/");
    copy.manifest.panels.values().any(|panel| {
        let RefreshPolicy::OnEvent { triggers } = &panel.refresh else {
            return false;
        };
        triggers.iter().any(|trigger| {
            trigger.topic.starts_with(&prefix)
                && !remaining.is_some_and(|used| used.manifest.events.contains_key(&trigger.topic))
        })
    })
}

/// Reads what uninstalling `name` from `scope` would do. It writes nothing.
pub(super) fn plan(trust_dir: &Path, scope: &Scope, name: &str) -> Step<Planned> {
    let (_, current) = read_trust(&trust_dir.join(TRUST_FILE))?;
    let settings = review::read_settings(trust_dir);
    plan_from(trust_dir, &current, settings.as_ref(), scope, name)
}

/// [`plan`] against the trust.json and settings.json the caller has read, with no `settings`
/// when that file can't be used.
pub(super) fn plan_from(
    trust_dir: &Path,
    current: &TrustFile,
    settings: Option<&Settings>,
    scope: &Scope,
    name: &str,
) -> Step<Planned> {
    let Some(install) = find_install(current, scope, name) else {
        return Err(not_installed(current, scope, name));
    };
    let copy = read_installed(trust_dir, install);
    let same_major = |other: &PluginInstall| other.release.major == install.release.major;
    let host = match scope {
        Scope::Host => None,
        Scope::Project(_) => find_install(current, &Scope::Host, name)
            .filter(|host| same_major(host))
            .and_then(|host| Some((host, read_installed(trust_dir, host)?))),
    };
    let remaining = host.as_ref().map(|(_, copy)| copy);
    let mut dependents = BTreeSet::new();
    let mut refreshes = BTreeSet::new();
    let mut unchecked = BTreeSet::new();
    // A project's install is seen only by that project's panels, so only the plugins of the
    // host and of the same project can use it. The host copy is unseen in a project that has
    // its own copy at the same major.
    let others = current.plugins().iter().filter(|other| {
        other.name != name
            && match scope {
                Scope::Host => !find_install(current, &other.scope, name)
                    .is_some_and(|own| other.scope != Scope::Host && same_major(own)),
                Scope::Project(_) => other.scope == Scope::Host || other.scope == *scope,
            }
    });
    for other in others {
        let Some(used_by) = read_installed(trust_dir, other) else {
            unchecked.insert(other.name.clone());
            continue;
        };
        if depends_on(&used_by, install, remaining.map(|copy| &copy.kinds)) {
            dependents.insert(other.name.clone());
        }
        if refreshes_on(&used_by, name, remaining) {
            refreshes.insert(other.name.clone());
        }
    }
    Ok(Planned {
        refreshes: refreshes.into_iter().collect(),
        review: PluginReview::Uninstall {
            target: review::target(name, scope),
            release: install.release.to_string(),
            kept_sources: kept_sources(settings, copy.as_ref()),
            falls_back: host.map(|(host, _)| host.release.to_string()),
            dependents: dependents.into_iter().collect(),
            unchecked: unchecked.into_iter().collect(),
        },
        shown: Shown {
            hash: install.hash.clone(),
            release: install.release.to_string(),
        },
    })
}

/// Under the trust lock, removes the record that was `shown` and then the store folders no
/// install names. A refusal means the record changed and nothing was written.
pub(super) fn remove(trust_dir: &Path, scope: &Scope, name: &str, shown: &Shown) -> Step<Removed> {
    let lock = lock_trust(trust_dir, &trust_dir.join(TRUST_FILE))?;
    let removed = remove_locked(trust_dir, scope, name, shown)?;
    drop(lock);
    Ok(removed)
}

/// [`remove`] for a caller that holds the trust lock.
pub(super) fn remove_locked(
    trust_dir: &Path,
    scope: &Scope,
    name: &str,
    shown: &Shown,
) -> Step<Removed> {
    let path = trust_dir.join(TRUST_FILE);
    let (first, current) = read_trust(&path)?;
    let install = find_install(&current, scope, name)
        .filter(|install| shown_of(Some(install)).as_ref() == Some(shown));
    let removal = install.and_then(|install| {
        let next = current.without_install(scope, name)?;
        Some((install.hash.as_str(), next))
    });
    let Some((hash, next)) = removal else {
        return refused(format!(
            "the installed {name} changed while you were asked; run uninstall again"
        ));
    };
    write_trust(
        &path,
        &next,
        first.as_deref(),
        "trust.json changed; run uninstall again",
    )?;
    let store = trust_dir.join(PLUGINS_DIR);
    // Opening a store that isn't there would make one.
    if plugin_store::check_root(&store).is_ok() {
        if let Ok(store) = Store::open(trust_dir) {
            clean_store(&store, &next);
        }
    }
    let folder = store.join(hash);
    let named = next.plugins().iter().any(|install| install.hash == hash);
    let gone = matches!(
        fs::symlink_metadata(&folder),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
    );
    Ok(if named || gone {
        Removed::Complete
    } else {
        Removed::FilesLeft(folder)
    })
}

/// `path` with its longest existing ancestor resolved, so that a project folder which is gone
/// still has the spelling its install recorded.
fn resolve_existing(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        let (Ok(canonical), Ok(rest)) = (fs::canonicalize(ancestor), path.strip_prefix(ancestor))
        else {
            continue;
        };
        return if rest.as_os_str().is_empty() {
            canonical
        } else {
            canonical.join(rest)
        };
    }
    path.to_path_buf()
}

/// The scope `--project` names: the install recorded under the resolved path, else under the
/// path as given, for a folder since replaced by a link.
fn recorded_scope(trust_dir: &Path, name: &str, project: &Path) -> Step<Scope> {
    let Ok(absolute) = std::path::absolute(project) else {
        return failed(format!(
            "--project {} isn't a path",
            quote_word(&project.to_string_lossy())
        ));
    };
    let (_, current) = read_trust(&trust_dir.join(TRUST_FILE))?;
    let scope = |path: &Path| Scope::Project(path.to_string_lossy().into_owned());
    let resolved = scope(&resolve_existing(&absolute));
    let given = scope(&absolute);
    Ok(
        if find_install(&current, &resolved, name).is_none()
            && find_install(&current, &given, name).is_some()
        {
            given
        } else {
            resolved
        },
    )
}

fn uninstall(
    name: &str,
    project: Option<&Path>,
    trust_dir: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Step<()> {
    let scope = match project {
        Some(project) => recorded_scope(trust_dir, name, project)?,
        None => Scope::Host,
    };
    let planned = plan(trust_dir, &scope, name)?;
    let refreshes = (!planned.refreshes.is_empty())
        .then(|| format!("refreshes on its events: {}", planned.refreshes.join(", ")));
    match confirm.confirm(&review::summary(
        &planned.review,
        true,
        refreshes.as_deref(),
    )) {
        Ok(true) => {}
        Ok(false) => return refused("not uninstalled; nothing changed"),
        Err(ConfirmError::NoTerminal) => {
            return failed(
                "uninstall asks on a terminal, and none is attached: run it in your own shell",
            );
        }
        Err(ConfirmError::Io(e)) => return failed(format!("cannot ask on the terminal: {e}")),
    }
    let release = &planned.shown.release;
    match remove(trust_dir, &scope, name, &planned.shown)? {
        Removed::Complete => {
            let _ = writeln!(
                out,
                "uninstalled {name} {release} for {}",
                scope_text(&scope)
            );
            Ok(())
        }
        Removed::FilesLeft(folder) => failed(format!(
            "The record was removed, but its files couldn't be deleted: {}",
            folder.display()
        )),
    }
}

/// Runs `combine plugin uninstall <name>` with the trust files in `trust_dir`. Returns the exit
/// code: 0 uninstalled, 1 refused, declined or not installed, 2 usage, IO, no terminal, an
/// unusable trust.json or files that couldn't be deleted.
pub fn run(
    name: &str,
    project: Option<&Path>,
    trust_dir: &Path,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let outcome = uninstall(name, project, trust_dir, confirm, out);
    exit_code(outcome, err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_files;
    use combined::testing::ShortTempDir;

    #[test]
    fn an_edit_while_the_uninstall_is_staged_is_not_overwritten() {
        let dir = ShortTempDir::new();
        let path = dir.path().join(TRUST_FILE);
        let install = PluginInstall {
            scope: Scope::Host,
            name: "jira".to_owned(),
            release: crate::plugin_manifest::Release::parse("1.0.0").unwrap(),
            hash: "a".repeat(64),
            at_ms: 1,
        };
        let file = TrustFile::empty().with_install(install.clone()).unwrap();
        fs::write(&path, file.encode()).unwrap();
        let outside = path.clone();
        host_files::staging::during(move || fs::write(&outside, "edited").unwrap());
        let outcome = remove(
            dir.path(),
            &Scope::Host,
            "jira",
            &shown_of(Some(&install)).unwrap(),
        );
        assert!(matches!(
            outcome,
            Err(Stop::Refused(message)) if message == "trust.json changed; run uninstall again"
        ));
        assert_eq!(fs::read(&path).unwrap(), b"edited");
    }
}
