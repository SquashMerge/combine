//! `combine plugin helper`: the private command the daemon runs to list, review and commit a
//! host's plugin changes for the app. It reads one JSON request from stdin and writes one JSON
//! reply to stdout; it asks nothing, prints nothing else and keeps nothing between runs. A
//! request it can't decode gets no reply.
//!
//! A review is built from one read of trust.json and settings.json, and its digest covers
//! those bytes. A commit builds the review again, goes on only when the digest is the one
//! confirmed, takes the trust and settings locks without waiting, and writes only while both
//! files still hold the reviewed bytes. It writes in this order, and stopped at any point
//! leaves what the line says:
//!
//! - A folder install: the store folder, then trust.json. Before trust.json, nothing has
//!   changed but an unnamed store folder, which the next install or uninstall removes.
//! - A starter: both new files are staged, then the store folder, trust.json and
//!   settings.json. Between the last two the plugin is installed and its sources are as they
//!   were, not yet approved.
//! - A repair writes the store folder only, sources settings.json only, and an uninstall
//!   trust.json and then deletes the store folder no install names.
//!
//! Each file is replaced by a rename, so it holds either its old bytes or its new ones.
//!
//! A run that is killed can leave temp files, which nothing reads and no later run removes:
//! `.trust.json.<pid>.tmp` and `.settings.json.<pid>.tmp` beside those files, and
//! `plugins/.tmp-<pid>-<n>/` or a starter's `plugins/.setup-<pid>.tmp/` in the store, where the
//! former can also be a damaged store folder that was moved aside.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use combine_protocol::{
    CopyFix, CopyState, InstalledPlugin, MissingProgram, PluginHelperAction, PluginHelperReply,
    PluginHelperRequest, PluginHome, PluginOutcome, PluginPreview, PluginRefusalCode, PluginReview,
    PluginTarget, ProjectState, SourceKind, SourceReview, SourceState, StarterRow,
    NEEDS_APPROVAL_NAMES_MAX, PLUGIN_HELPER_REPLY_MAX_BYTES, PLUGIN_HELPER_REQUEST_MAX_BYTES,
    PROTOCOL_VERSION,
};
use serde::Deserialize;

use super::setup::{
    admit, find_programs, host_dirs, is_executable, Absent, Host, Progress, Proposal, Resource,
    SourcePlan, Starter, Visibility, RESOURCE_DIR,
};
use super::starter_sources::{Program, Sources};
use super::{
    check_store_root, commit_locked, find_install, prepare_from, read_installed, repair_locked,
    review, shown_of, uninstall, Prepared, Shown, Stop, Tree, TRUST_FILE, TRUST_LOCK,
};
use crate::approvals::{quote_word, settings_lock_path, SETTINGS_LOCK};
use crate::host_files;
use crate::plugin_manifest::{sha256_hex, PluginManifest, Release};
use crate::plugin_store::PLUGINS_DIR;
use crate::settings::{self, McpLaunch, Settings, SETTINGS_MAX_BYTES};
use crate::trust_file::{
    parse_trust_file, PluginInstall, Scope, TrustFile, INSTALLS_MAX, TRUST_MAX_BYTES,
};

mod sources;

const SETTINGS_FILE: &str = "settings.json";
const MESSAGE_MAX_BYTES: usize = 16_384;
/// The wire's limits that a host's own files can pass; see [`over_limit`].
const ENV_NAMES_MAX: usize = 256;
const SKIPPED_MAX: usize = 1_024;

const TRUST_UNREADABLE: &str =
    "Combine can't read trust.json on this host. Fix it there, then try again.";
const TRUST_INVALID: &str =
    "trust.json on this host isn't valid. The daemon's log there says why. Fix it, then try again.";
const SETTINGS_UNREADABLE: &str =
    "Combine can't read settings.json on this host. Fix it there, then review again.";
const SETTINGS_INVALID: &str = "settings.json on this host isn't valid. Run combine approvals list there to see why, then review again.";
const CONFIG_FILES: &str = "Combine can't use trust.json, settings.json or their lock files on this host. Check that each is a regular file, then review again.";
const NO_STARTERS: &str = "The plugins that ship with Combine aren't on this host. Install the full release there, then review again.";
const ONE_PROJECT: &str =
    "To install a plugin for one project, use combine plugin install on this host.";
const NOT_ABSOLUTE: &str = "Enter the full path of a folder on this host, starting with /.";
const SOURCES_FULL: &str = "settings.json on this host can't take these sources: it holds at most 64 CLI entries and 16 MCP servers, each with at most 64 tools, in 1048576 bytes. Nothing was changed.";

fn installs_full() -> String {
    format!("This host already has {INSTALLS_MAX} plugin installs, the limit of trust.json, so nothing was changed. Uninstall one, then review again.")
}

fn gone(name: &str) -> String {
    format!("{name} isn't installed there any more. Check the list.")
}

fn store_unusable(detail: impl std::fmt::Display) -> String {
    format!("Combine's plugin folder on this host can't be used: {detail}. Fix it there, then review again.")
}

/// [`store_unusable`] for a folder that `other` uses too, naming it as the screen lists it.
fn damaged_elsewhere(detail: String, other: &PluginInstall) -> String {
    let scope = match &other.scope {
        Scope::Host => "Whole host".to_owned(),
        Scope::Project(path) => format!("Only {path}"),
    };
    format!(
        "Combine's plugin folder on this host can't be used: {detail}, and {} {} ({scope}) uses the same folder. Repair or uninstall that install first, then review again.",
        other.name, other.release
    )
}

fn write_failed(detail: impl std::fmt::Display) -> PluginOutcome {
    refused(format!(
        "Combine couldn't write its files on this host: {detail}. Nothing was changed."
    ))
}

fn missing_programs(absent: &[Absent]) -> String {
    absent
        .iter()
        .map(|absent| {
            format!(
                "{} isn't installed where Combine looks for it ({}). Install it, sign in with {}, then review again.",
                absent.program.name(),
                absent.checked.join(", "),
                absent.program.sign_in()
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn code(code: PluginRefusalCode) -> PluginOutcome {
    PluginOutcome::Refused {
        code,
        message: None,
    }
}

fn bounded(mut message: String) -> String {
    if message.len() > MESSAGE_MAX_BYTES {
        let mut end = MESSAGE_MAX_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    message
}

fn refused(message: impl Into<String>) -> PluginOutcome {
    PluginOutcome::Refused {
        code: PluginRefusalCode::Refused,
        message: Some(bounded(message.into())),
    }
}

/// Where the helper looks, besides its request.
pub struct Paths<'a> {
    /// The folder of daemon.json, which holds trust.json, settings.json and the plugin store.
    pub trust_dir: &'a Path,
    /// The folder of the shipped starters.
    pub starters: &'a Path,
    /// The folders a starter's programs are looked for in.
    pub program_dirs: &'a [&'a str],
}

/// The two files of the config folder, as one read of them found them.
struct Documents {
    trust_bytes: Option<Vec<u8>>,
    trust: TrustFile,
    settings_bytes: Result<Option<Vec<u8>>, io::ErrorKind>,
    /// The settings, or why they can't be used.
    settings: Result<Settings, &'static str>,
}

fn read_settings_bytes(dir: &Path) -> Result<Option<Vec<u8>>, io::ErrorKind> {
    host_files::read_bytes(&dir.join(SETTINGS_FILE), SETTINGS_MAX_BYTES).map_err(|e| e.kind())
}

fn read_trust_bytes(dir: &Path) -> io::Result<Option<Vec<u8>>> {
    host_files::read_bytes(&dir.join(TRUST_FILE), TRUST_MAX_BYTES)
}

impl Documents {
    fn read(dir: &Path) -> Result<Self, String> {
        let trust = read_trust_bytes(dir).map_err(|_| TRUST_UNREADABLE)?;
        Self::new(trust, read_settings_bytes(dir))
    }

    fn new(
        trust_bytes: Option<Vec<u8>>,
        settings_bytes: Result<Option<Vec<u8>>, io::ErrorKind>,
    ) -> Result<Self, String> {
        let trust = match &trust_bytes {
            None => TrustFile::empty(),
            Some(bytes) => parse_trust_file(bytes).map_err(|_| TRUST_INVALID)?,
        };
        let settings = match &settings_bytes {
            Err(_) => Err(SETTINGS_UNREADABLE),
            Ok(None) => Ok(Settings::empty()),
            Ok(Some(bytes)) => std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| settings::parse(text).ok())
                .ok_or(SETTINGS_INVALID),
        };
        Ok(Self {
            trust_bytes,
            trust,
            settings_bytes,
            settings,
        })
    }

    fn settings(&self) -> Result<&Settings, String> {
        self.settings.as_ref().map_err(|why| (*why).to_owned())
    }

    fn original_settings(&self) -> Option<&[u8]> {
        self.settings_bytes.as_ref().ok()?.as_deref()
    }

    /// Whether both files still hold what was read.
    fn unchanged(&self, dir: &Path) -> bool {
        read_trust_bytes(dir).is_ok_and(|bytes| bytes == self.trust_bytes)
            && read_settings_bytes(dir) == self.settings_bytes
    }
}

/// What a commit writes.
enum Commit {
    Starter(Box<Proposal>),
    Folder {
        record: PluginInstall,
        tree: Tree,
        shown: Option<Shown>,
    },
    Repair {
        install: PluginInstall,
        tree: Tree,
    },
    /// The new settings.json.
    Sources(Vec<u8>),
    Uninstall {
        scope: Scope,
        name: String,
        shown: Shown,
    },
}

/// A review, what it was built from and what confirming it does.
struct Built {
    review: PluginReview,
    files: Documents,
    /// What the review rests on besides the two files: the plugin hash and the programs.
    evidence: Vec<String>,
    /// `None` when there is nothing to confirm.
    commit: Option<Commit>,
    /// The answer once the commit is done.
    done: PluginOutcome,
}

fn done(release: Release, guidance: Option<&str>, needs_approval: bool) -> PluginOutcome {
    PluginOutcome::Done {
        release: Some(release.to_string()),
        guidance: guidance.map(str::to_owned),
        needs_approval,
    }
}

fn scope_of(home: &PluginHome) -> Scope {
    match home {
        PluginHome::Host {} => Scope::Host,
        PluginHome::Project { path } => Scope::Project(path.clone()),
    }
}

fn left_unapproved(sources: &[SourceReview]) -> bool {
    sources
        .iter()
        .any(|source| source.state == SourceState::Missing)
}

/// Names the other installs that use a source the review replaces, and those whose copy can't
/// say whether they do.
fn name_other_users(
    review: &mut PluginReview,
    dir: &Path,
    trust: &TrustFile,
    this: &PluginInstall,
) {
    let PluginReview::Install {
        sources, unchecked, ..
    } = review
    else {
        return;
    };
    if !sources
        .iter()
        .any(|source| source.state == SourceState::Replace)
    {
        return;
    }
    let mut unread = BTreeSet::new();
    let mut others: Vec<(&PluginInstall, PluginManifest)> = Vec::new();
    for install in trust.plugins() {
        if install.scope == this.scope && install.name == this.name {
            continue;
        }
        match read_installed(dir, install) {
            Some(copy) => others.push((install, copy.manifest)),
            None => {
                unread.insert(install.name.clone());
            }
        }
    }
    *unchecked = unread.into_iter().collect();
    for source in sources
        .iter_mut()
        .filter(|source| source.state == SourceState::Replace)
    {
        let users: BTreeSet<String> = others
            .iter()
            .filter(|(_, manifest)| match source.kind {
                SourceKind::Cli => manifest.capabilities.contains(&source.label),
                SourceKind::Mcp => review::declared_tools(manifest).contains_key(&*source.label),
            })
            .map(|(install, _)| format!("{} {}", install.name, install.release))
            .collect();
        source.used_by = users.into_iter().collect();
    }
}

/// The review of a shipped starter: an install, an update, a repair, or its sources alone.
fn starter(paths: &Paths, target: &PluginTarget) -> Result<Built, String> {
    let name = &target.name;
    let Some(starter) = Starter::named(name) else {
        return Err(format!(
            "{} isn't a plugin that ships with Combine on this host.",
            quote_word(name)
        ));
    };
    let resource = Resource::read_at(starter, paths.starters).map_err(|_| NO_STARTERS)?;
    let dir = paths.trust_dir;
    let host = match Host::read(dir) {
        Ok(host) => host,
        Err(_) => {
            Documents::read(dir)?.settings()?;
            return Err(CONFIG_FILES.to_owned());
        }
    };
    let bytes = |doc: &Option<host_files::setup::Snapshot>| doc.as_ref().map(|d| d.bytes.clone());
    let files = Documents::new(bytes(&host.trust), Ok(bytes(&host.settings)))?;
    let settings = files.settings()?;

    let scope = scope_of(&target.scope);
    let previous = find_install(&files.trust, &scope, name).cloned();
    let Resource {
        tree,
        checked,
        declarations,
    } = resource;
    let release = checked.manifest.release;
    match &previous {
        None if scope != Scope::Host => return Err(ONE_PROJECT.to_owned()),
        None if files.trust.plugins().len() >= INSTALLS_MAX => return Err(installs_full()),
        Some(old) if old.release > release => {
            return Err(format!(
                "{name} {} is installed, which is newer than the {release} that ships with Combine on this host.",
                old.release
            ));
        }
        Some(old) if old.release == release && old.hash != checked.hash => {
            return Err(format!(
                "The installed {name} {release} isn't the copy that ships with Combine. To use the shipped one, uninstall {name}, then install it again."
            ));
        }
        _ => {}
    }
    check_store_root(dir).map_err(|stop| match stop {
        Stop::Refused(detail) | Stop::Failed(detail) => store_unusable(detail),
    })?;
    let before = previous
        .as_ref()
        .and_then(|previous| read_installed(dir, previous));
    let record = PluginInstall {
        scope,
        name: name.clone(),
        release,
        hash: checked.hash.clone(),
        // Not part of a review; a commit that installs takes the time from `admit`.
        at_ms: 0,
    };

    if let Some(install) = previous
        .as_ref()
        .filter(|old| old.release == release && before.is_none())
    {
        let review =
            review::install_review(&record, &checked, &tree, Some((install, None)), Vec::new());
        let needs = review::declared_sources(&checked.manifest, Some(settings))
            .iter()
            .any(|source| source.state != SourceState::Approved);
        return Ok(Built {
            review,
            evidence: vec![record.hash],
            done: done(release, None, needs),
            commit: Some(Commit::Repair {
                install: install.clone(),
                tree,
            }),
            files,
        });
    }

    let executables = find_programs(declarations.programs(), paths.program_dirs)
        .map_err(|absent| missing_programs(&absent))?;
    let shipped = declarations
        .resolve(&executables)
        .map_err(|_| NO_STARTERS)?;
    let unusable = previous.is_some() && before.is_none();
    // A refusal is a store folder that doesn't hold what it should. A failure is an I/O error
    // or a trust.json that can't take the record.
    let admission = admit(&host, record.scope.clone(), &tree, &checked, unusable).map_err(
        |stop| match stop {
            Stop::Refused(_) => {
                let detail = format!(
                    "{} doesn't hold the files of {name} that it should",
                    quote_word(&dir.join(PLUGINS_DIR).to_string_lossy())
                );
                // Another install of the same files has a damaged copy, which the screen can
                // repair or uninstall.
                let sharer = files.trust.plugins().iter().find(|other| {
                    other.name == *name
                        && other.scope != record.scope
                        && other.hash == checked.hash
                        && read_installed(dir, other).is_none()
                });
                match sharer {
                    Some(other) => damaged_elsewhere(detail, other),
                    None => store_unusable(detail),
                }
            }
            Stop::Failed(detail) => format!(
                "Combine couldn't prepare this install on this host: {detail}. Nothing was changed."
            ),
        },
    )?;
    let planned = sources::plan(
        files.original_settings(),
        settings,
        &checked.manifest,
        Some(&shipped),
        true,
    )
    .ok_or(SOURCES_FULL)?;
    let needs = left_unapproved(&planned.reviews);
    let mut review = review::install_review(
        &admission.record,
        &checked,
        &tree,
        previous.as_ref().map(|old| (old, before.as_ref())),
        planned.reviews,
    );
    name_other_users(&mut review, dir, &files.trust, &admission.record);

    let mut evidence = vec![admission.record.hash.clone()];
    evidence.extend(executables.values().cloned());
    let writes = admission.trust.is_some() || planned.replacement.is_some();
    let commit = writes.then(|| {
        Commit::Starter(Box::new(Proposal {
            starter,
            host,
            record: admission.record,
            previous: admission.previous,
            verify_previous: !unusable,
            tree,
            executables,
            trust: admission.trust,
            sources: SourcePlan {
                replacement: planned.replacement,
                review: String::new(),
                manual: String::new(),
            },
            review: String::new(),
        }))
    });
    Ok(Built {
        review,
        files,
        evidence,
        commit,
        done: done(release, Some(starter.guidance()), needs),
    })
}

/// The review of installing a folder for the whole host. It approves no source.
fn folder(paths: &Paths, folder: &str) -> Result<Built, String> {
    if !folder.starts_with('/') {
        return Err(NOT_ABSOLUTE.to_owned());
    }
    let dir = paths.trust_dir;
    let files = Documents::read(dir)?;
    let settings = files.settings()?;
    check_store_root(dir).map_err(|stop| match stop {
        Stop::Refused(detail) | Stop::Failed(detail) => store_unusable(detail),
    })?;
    let prepared = prepare_from(Path::new(folder), Scope::Host, dir, &files.trust).map_err(
        |stop| match stop {
            Stop::Refused(reason) if reason.starts_with("trust.json holds ") => installs_full(),
            Stop::Refused(reason) if reason.contains(" can't be installed: ") => reason,
            Stop::Refused(reason) | Stop::Failed(reason) => {
                format!("This folder can't be installed: {reason}")
            }
        },
    )?;
    let sources = review::declared_sources(&prepared.checked.manifest, Some(settings));
    let needs = sources
        .iter()
        .any(|source| source.state != SourceState::Approved);
    let same = prepared.same().cloned();
    let review = prepared.review(sources);
    let shown = shown_of(prepared.previous.as_ref());
    let Prepared {
        tree,
        record,
        before,
        ..
    } = prepared;
    let evidence = vec![record.hash.clone()];
    let release = record.release;
    let commit = match same {
        Some(_) if before.is_some() => None,
        Some(install) => Some(Commit::Repair { install, tree }),
        None => Some(Commit::Folder {
            record,
            tree,
            shown,
        }),
    };
    Ok(Built {
        review,
        files,
        evidence,
        commit,
        done: done(release, None, needs),
    })
}

/// The shipped starter `install` is a copy of, with its definitions for the sources `settings`
/// doesn't store. Programs are looked for only for those.
fn shipped_sources(
    paths: &Paths,
    install: &PluginInstall,
    settings: &Settings,
) -> Result<Option<(Sources, Vec<String>)>, String> {
    let Some(resource) = Starter::named(&install.name)
        .and_then(|starter| Resource::read_at(starter, paths.starters).ok())
        .filter(|resource| {
            resource.checked.hash == install.hash
                && resource.checked.manifest.release == install.release
        })
    else {
        return Ok(None);
    };
    let declarations = resource.declarations;
    let added = declarations.programs_of(|label| settings.entry(label).is_none());
    let found =
        find_programs(added, paths.program_dirs).map_err(|absent| missing_programs(&absent))?;
    let programs = found.values().cloned().collect();
    let mut paths_of = found;
    // The other definitions are never used: the stored ones win.
    for program in [Program::Gh, Program::Acli] {
        paths_of
            .entry(program)
            .or_insert_with(|| format!("/{}", program.name()));
    }
    let sources = declarations.resolve(&paths_of).map_err(|_| NO_STARTERS)?;
    Ok(Some((sources, programs)))
}

/// The review of approving an installed plugin's sources.
fn source_grants(paths: &Paths, target: &PluginTarget) -> Result<Built, String> {
    let dir = paths.trust_dir;
    let files = Documents::read(dir)?;
    let settings = files.settings()?;
    let install = find_install(&files.trust, &scope_of(&target.scope), &target.name)
        .ok_or_else(|| gone(&target.name))?;
    let Some(copy) = read_installed(dir, install) else {
        return Err(format!(
            "The installed copy of {} can't be read, so its sources aren't known. Check the list.",
            install.name
        ));
    };
    let shipped = shipped_sources(paths, install, settings)?;
    let planned = sources::plan(
        files.original_settings(),
        settings,
        &copy.manifest,
        shipped.as_ref().map(|(sources, _)| sources),
        false,
    )
    .ok_or(SOURCES_FULL)?;
    let release = install.release;
    let mut evidence = vec![install.hash.clone()];
    evidence.extend(shipped.into_iter().flat_map(|(_, programs)| programs));
    let needs = left_unapproved(&planned.reviews);
    Ok(Built {
        review: PluginReview::Sources {
            target: target.clone(),
            release: release.to_string(),
            sources: planned.reviews,
        },
        evidence,
        commit: planned.replacement.map(Commit::Sources),
        done: done(release, None, needs),
        files,
    })
}

/// The review of an uninstall. It works with settings that can't be used.
fn removal(paths: &Paths, target: &PluginTarget) -> Result<Built, String> {
    let dir = paths.trust_dir;
    let files = Documents::read(dir)?;
    let scope = scope_of(&target.scope);
    let planned = uninstall::plan_from(
        dir,
        &files.trust,
        files.settings.as_ref().ok(),
        &scope,
        &target.name,
    )
    .map_err(|_| gone(&target.name))?;
    let done = PluginOutcome::Done {
        release: Some(planned.shown.release.clone()),
        guidance: None,
        needs_approval: false,
    };
    Ok(Built {
        review: planned.review,
        evidence: vec![planned.shown.hash.clone()],
        commit: Some(Commit::Uninstall {
            scope,
            name: target.name.clone(),
            shown: planned.shown,
        }),
        done,
        files,
    })
}

fn build(paths: &Paths, of: &PluginPreview) -> Result<Built, String> {
    match of {
        PluginPreview::Starter { target } => starter(paths, target),
        PluginPreview::Folder { folder: path } => folder(paths, path),
        PluginPreview::Sources { target } => source_grants(paths, target),
        PluginPreview::Uninstall { target } => removal(paths, target),
    }
}

/// What a confirm of this review must name. It covers the request, everything shown and the
/// bytes of both files, so it stays on the host's side of the wire: it covers environment
/// values too.
fn digest(of: &PluginPreview, built: &Built) -> Option<String> {
    let mut covered = Vec::new();
    let mut part = |bytes: &[u8]| {
        covered.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        covered.extend_from_slice(bytes);
    };
    part(&serde_json::to_vec(of).ok()?);
    part(&serde_json::to_vec(&built.review).ok()?);
    let files = &built.files;
    for document in [Ok(files.trust_bytes.as_deref()), {
        files.settings_bytes.as_ref().map(|bytes| bytes.as_deref())
    }] {
        match document {
            Ok(Some(bytes)) => {
                part(b"holds");
                part(bytes);
            }
            Ok(None) => part(b"absent"),
            Err(kind) => part(format!("{kind:?}").as_bytes()),
        }
    }
    for item in &built.evidence {
        part(item.as_bytes());
    }
    Some(sha256_hex(&covered))
}

/// Both writers' locks, or `None` when another writer holds one.
fn lock(dir: &Path) -> io::Result<Option<(File, File)>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let Some(trust) = host_files::try_lock_beside(&dir.join(TRUST_FILE), TRUST_LOCK)? else {
        return Ok(None);
    };
    let settings = settings_lock_path(&dir.join(SETTINGS_FILE));
    Ok(host_files::try_lock_beside(&settings, SETTINGS_LOCK)?.map(|settings| (trust, settings)))
}

fn write_settings(dir: &Path, files: &Documents, bytes: &[u8]) -> Result<(), Stop> {
    let path = dir.join(SETTINGS_FILE);
    let failed = |e: io::Error| Stop::Failed(format!("cannot write {}: {e}", path.display()));
    let staged = host_files::stage_0600(&path, bytes).map_err(failed)?;
    if read_settings_bytes(dir) != files.settings_bytes {
        return Err(Stop::Refused("settings.json changed".to_owned()));
    }
    staged.commit().map_err(failed)
}

/// Why the starter's two-file commit stopped, by what it had made visible.
fn starter_failure(stop: Stop, progress: &Progress, proposal: &Proposal) -> PluginOutcome {
    if progress.busy {
        return code(PluginRefusalCode::Busy);
    }
    let plugin_changed = progress.trust != Visibility::Original;
    let sources_changed = progress.settings != Visibility::Original;
    let record = &proposal.record;
    let installed = format!("{} {} was installed", record.name, record.release);
    let message = if sources_changed {
        let saved = "The sources were saved and may already be approved, but Combine couldn't confirm they are on disk.";
        if plugin_changed {
            format!("{installed}. {saved}")
        } else {
            saved.to_owned()
        }
    } else if progress.trust == Visibility::Visible {
        format!("{installed}, but Combine couldn't confirm it is saved to disk. Its sources weren't changed.")
    } else if plugin_changed {
        format!("{installed}, but its sources weren't approved.")
    } else {
        return match stop {
            Stop::Refused(_) => code(PluginRefusalCode::Changed),
            Stop::Failed(detail) => write_failed(detail),
        };
    };
    PluginOutcome::Partial {
        message,
        plugin_changed,
        sources_changed,
    }
}

fn apply(dir: &Path, built: Built, commit: Commit) -> PluginOutcome {
    let Built { files, done, .. } = built;
    if let Commit::Starter(proposal) = &commit {
        let mut progress = Progress::default();
        return match proposal.commit(&mut progress) {
            Ok(()) => done,
            Err(stop) => starter_failure(stop, &progress, proposal),
        };
    }
    let _locks = match lock(dir) {
        Ok(Some(locks)) => locks,
        Ok(None) => return code(PluginRefusalCode::Busy),
        Err(e) => return write_failed(e),
    };
    if !files.unchanged(dir) {
        return code(PluginRefusalCode::Changed);
    }
    let written = match commit {
        Commit::Starter(_) => unreachable!("committed above"),
        Commit::Folder {
            record,
            tree,
            shown,
        } => commit_locked(dir, record, &tree, shown).map(|_| done),
        Commit::Repair { install, tree } => repair_locked(dir, &install, &tree).map(|()| done),
        Commit::Sources(bytes) => write_settings(dir, &files, &bytes).map(|()| done),
        Commit::Uninstall { scope, name, shown } => {
            uninstall::remove_locked(dir, &scope, &name, &shown).map(|removed| match removed {
                uninstall::Removed::Complete => done,
                uninstall::Removed::FilesLeft(folder) => PluginOutcome::Partial {
                    message: bounded(format!(
                        "The record was removed, but its files couldn't be deleted: {}",
                        folder.display()
                    )),
                    plugin_changed: true,
                    sources_changed: false,
                },
            })
        }
    };
    // Each of these writes nothing that counts when it fails, with one exception: a folder
    // install first replaces a damaged store folder of the same files, which another scope's
    // install names, and that repair stays when the record is then refused. The outcome stays
    // `Refused`, since no install or approval changed. A file edited since the check above is
    // a change, and its parser's words are never passed on.
    written.unwrap_or_else(|stop| match stop {
        Stop::Failed(detail) if files.unchanged(dir) => write_failed(detail),
        Stop::Failed(_) | Stop::Refused(_) => code(PluginRefusalCode::Changed),
    })
}

fn project_state(scope: &Scope) -> ProjectState {
    let Scope::Project(path) = scope else {
        return ProjectState::NotProject;
    };
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => ProjectState::Present,
        Ok(_) => ProjectState::Missing,
        Err(e) if e.kind() == io::ErrorKind::NotFound => ProjectState::Missing,
        Err(_) => ProjectState::Unknown,
    }
}

/// What keeps the sources of an installed copy from running, each source under one of them.
#[derive(Default)]
struct Needs {
    approval: Vec<String>,
    not_set_up: usize,
    programs: Vec<MissingProgram>,
}

impl Needs {
    fn program(&mut self, name: &str, sign_in: Option<&str>, found: Option<&str>) {
        if !self.programs.iter().any(|program| program.name == name) {
            self.programs.push(MissingProgram {
                name: name.to_owned(),
                sign_in: sign_in.map(str::to_owned),
                found: found.map(str::to_owned),
            });
        }
    }
}

/// What the sources `manifest` declares still need. `shipped` is the starter this copy is, or
/// can be updated to, and `same` says it is this copy: then approving its sources also adds them.
/// Neither adds anything while a program it needs is missing, and [`source_grants`] then refuses
/// the stored sources of the shipped copy too. So `needs` names those only once it would not.
/// While settings.json has no room for them (`full`), the review only says so: the row leads to
/// it by the sources that aren't set up, or, without any, by the stored ones that wait.
fn needs(
    manifest: &PluginManifest,
    settings: &Settings,
    shipped: Option<&Resource>,
    same: bool,
    full: bool,
    program_dirs: &[&str],
) -> Needs {
    let mut needs = Needs::default();
    let mut without_room = Vec::new();
    let mut named = BTreeSet::new();
    let mut waits = |needs: &mut Needs, label: String| {
        // A CLI and an MCP source of one label are one name here.
        if named.insert(label.clone()) {
            needs.approval.push(label);
        }
    };
    let declared = review::declared_sources(manifest, Some(settings));
    // What the update, or Review sources of the shipped copy, would add.
    let added = |source: &SourceReview| {
        let Some(manifest) = shipped.map(|shipped| &shipped.checked.manifest) else {
            return false;
        };
        source.state == SourceState::Missing
            && match source.kind {
                SourceKind::Cli => manifest.capabilities.contains(&source.label),
                SourceKind::Mcp => {
                    review::declared_tools(manifest).contains_key(source.label.as_str())
                }
            }
    };
    let wanted = shipped
        .filter(|_| declared.iter().any(added))
        .map(|shipped| match same {
            true => shipped
                .declarations
                .programs_of(|label| settings.entry(label).is_none()),
            false => shipped.declarations.programs(),
        });
    let absent = find_programs(wanted.unwrap_or_default(), program_dirs);
    let absent = absent.err().unwrap_or_default();
    let refused = same && !absent.is_empty();
    for Absent { program, .. } in &absent {
        needs.program(program.name(), Some(program.sign_in()), None);
    }
    // The starter's review, which puts the present path in a stored source, needs them all.
    let starters = shipped.map(|shipped| {
        let programs = shipped.declarations.programs();
        (shipped, find_programs(programs, program_dirs))
    });
    for source in declared {
        let program = match source.kind {
            SourceKind::Cli => settings
                .entry(&source.label)
                .map(|entry| entry.program.as_str()),
            SourceKind::Mcp => {
                settings
                    .mcp()
                    .server(&source.label)
                    .and_then(|server| match &server.launch {
                        McpLaunch::Stdio { program, .. } => Some(program.as_str()),
                        McpLaunch::Http { .. } => None,
                    })
            }
        };
        let mut moved = false;
        if let Some(path) = program.filter(|path| !is_executable(Path::new(path))) {
            let starter = starters.as_ref().and_then(|(shipped, found)| {
                let cli = |label: &str| source.kind == SourceKind::Cli && label == source.label;
                let program = shipped.declarations.programs_of(cli).pop_first()?;
                let same = Path::new(path).file_name() == Some(program.name().as_ref());
                same.then_some((program, found))
            });
            match starter {
                Some((program, Ok(found))) => {
                    moved = true;
                    needs.program(path, None, found.get(&program).map(String::as_str));
                }
                Some((_, Err(absent))) => {
                    for Absent { program, .. } in absent {
                        needs.program(program.name(), Some(program.sign_in()), None);
                    }
                }
                None => needs.program(path, None, None),
            }
        }
        match source.state {
            SourceState::Approved => {}
            SourceState::Missing if !absent.is_empty() && added(&source) => {}
            SourceState::Missing if !same || full => needs.not_set_up += 1,
            _ if refused || moved => {}
            _ if full => without_room.push(source.label),
            _ => waits(&mut needs, source.label),
        }
    }
    if needs.not_set_up == 0 {
        for label in without_room {
            waits(&mut needs, label);
        }
    }
    needs
}

fn row(
    paths: &Paths,
    install: &PluginInstall,
    shipped: Option<&Resource>,
    files: &Documents,
) -> InstalledPlugin {
    let project = project_state(&install.scope);
    let release_of = |shipped: &Resource| shipped.checked.manifest.release;
    let newer = shipped.filter(|shipped| release_of(shipped) > install.release);
    let same_release = shipped.filter(|shipped| release_of(shipped) == install.release);
    let same = same_release.filter(|shipped| shipped.checked.hash == install.hash);
    let update = newer
        .filter(|_| project != ProjectState::Missing)
        .map(|shipped| release_of(shipped).to_string());
    let copy = read_installed(paths.trust_dir, install);
    let state = match &copy {
        Some(_) if same_release.is_some() && same.is_none() => CopyState::Differs {},
        Some(_) => CopyState::Good {},
        None if same.is_some() => CopyState::Unusable {
            fix: CopyFix::Repair,
        },
        None if update.is_some() => CopyState::Unusable {
            fix: CopyFix::Update,
        },
        None => CopyState::Unusable {
            fix: CopyFix::Reinstall,
        },
    };
    let needs = match (&copy, &files.settings) {
        (Some(copy), Ok(settings)) => {
            let full = shipped_sources(paths, install, settings).is_ok_and(|shipped| {
                let shipped = shipped.as_ref().map(|(sources, _)| sources);
                let original = files.original_settings();
                sources::plan(original, settings, &copy.manifest, shipped, false).is_none()
            });
            needs(
                &copy.manifest,
                settings,
                same.or(newer),
                same.is_some(),
                full,
                paths.program_dirs,
            )
        }
        _ => Needs::default(),
    };
    let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    InstalledPlugin {
        target: review::target(&install.name, &install.scope),
        release: install.release.to_string(),
        plugin_hash: install.hash.clone(),
        project,
        copy: state,
        update,
        needs_approval_count: count(needs.approval.len()),
        needs_approval: needs
            .approval
            .into_iter()
            .take(NEEDS_APPROVAL_NAMES_MAX)
            .collect(),
        not_set_up: count(needs.not_set_up),
        missing_programs: needs.programs,
        updated_panels: None,
    }
}

fn list(paths: &Paths) -> Result<PluginOutcome, String> {
    let files = Documents::read(paths.trust_dir)?;
    let mut shipped = BTreeMap::new();
    let mut starters_missing = false;
    for starter in Starter::ALL {
        match Resource::read_at(starter, paths.starters) {
            Ok(resource) => {
                shipped.insert(starter.name(), resource);
            }
            Err(_) => starters_missing = true,
        }
    }
    let installed = files
        .trust
        .plugins()
        .iter()
        .map(|install| row(paths, install, shipped.get(install.name.as_str()), &files))
        .collect();
    let starters = shipped
        .into_iter()
        .filter(|(name, _)| find_install(&files.trust, &Scope::Host, name).is_none())
        .map(|(name, resource)| StarterRow {
            name: name.to_owned(),
            release: resource.checked.manifest.release.to_string(),
        })
        .collect();
    Ok(PluginOutcome::Listed {
        installed,
        starters,
        starters_missing,
        settings_unusable: files.settings.is_err(),
    })
}

/// What in `outcome` is over a wire limit that a host's own files can pass, as a sentence.
fn over_limit(outcome: &PluginOutcome) -> Option<String> {
    let PluginOutcome::Review { review, .. } = outcome else {
        return None;
    };
    let (sources, skipped) = match &**review {
        PluginReview::Install {
            sources, skipped, ..
        } => (sources, skipped.len()),
        PluginReview::Sources { sources, .. } => (sources, 0),
        PluginReview::Uninstall { .. } => return None,
    };
    if let Some(source) = sources
        .iter()
        .find(|source| source.env_names.len() > ENV_NAMES_MAX)
    {
        return Some(format!(
            "{} sets more than {ENV_NAMES_MAX} environment variables, the most the app can show. Nothing was changed. Use combine approvals on this host instead.",
            source.label
        ));
    }
    (skipped > SKIPPED_MAX).then(|| {
        format!("This folder has more than {SKIPPED_MAX} skipped files, the most the app can show. Nothing was changed. Use combine plugin install on this host instead.")
    })
}

/// The folder an install is read from, for the daemon to read it too.
fn copy_of(paths: &Paths, of: &PluginPreview) -> Option<String> {
    match of {
        PluginPreview::Starter { target } => {
            let folder = paths.starters.join(&target.name);
            folder.to_str().map(str::to_owned)
        }
        PluginPreview::Folder { folder } => Some(folder.clone()),
        PluginPreview::Sources { .. } | PluginPreview::Uninstall { .. } => None,
    }
}

/// The reply's bytes. A reply the daemon couldn't decode is replaced by one saying why, with
/// no digest, so there is nothing to confirm.
fn encode(outcome: PluginOutcome, digest: Option<String>, copy: Option<String>) -> Option<Vec<u8>> {
    let mut reply = PluginHelperReply {
        version: PROTOCOL_VERSION,
        outcome,
        digest,
        copy,
    };
    let bytes = serde_json::to_vec(&reply).ok()?;
    let replacement = if bytes.len() > PLUGIN_HELPER_REPLY_MAX_BYTES {
        code(PluginRefusalCode::TooLarge)
    } else {
        let Err(error) = serde_json::from_slice::<PluginHelperReply>(&bytes) else {
            return Some(bytes);
        };
        let error = error.to_string();
        let why = error.split(" at line ").next().unwrap_or_default();
        refused(over_limit(&reply.outcome).unwrap_or_else(|| {
            format!("Part of this is larger than the app can show: {why}. Nothing was changed.")
        }))
    };
    // After a write, a refusal would say that nothing changed.
    reply.outcome = match reply.outcome {
        PluginOutcome::Done { .. } | PluginOutcome::Partial { .. } => PluginOutcome::Unknown {},
        _ => replacement,
    };
    reply.digest = None;
    reply.copy = None;
    serde_json::to_vec(&reply).ok()
}

/// The reply to `request`, or `None` when it isn't a request.
pub fn answer(request: &[u8], paths: &Paths) -> Option<Vec<u8>> {
    /// The one field read before the rest, so that another version's request is answered as
    /// such whatever else changed.
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }

    if request.len() > PLUGIN_HELPER_REQUEST_MAX_BYTES {
        return None;
    }
    let Version { version } = serde_json::from_slice(request).ok()?;
    if version != PROTOCOL_VERSION {
        return encode(code(PluginRefusalCode::UpdateCombine), None, None);
    }
    let request: PluginHelperRequest = serde_json::from_slice(request).ok()?;
    let (outcome, confirm, copy) = match request.action {
        PluginHelperAction::List {} => (list(paths).unwrap_or_else(refused), None, None),
        PluginHelperAction::Preview { of } => match build(paths, &of) {
            Err(message) => (refused(message), None, None),
            Ok(built) => {
                let confirm = built.commit.as_ref().and_then(|_| digest(&of, &built));
                let review = PluginOutcome::Review {
                    offer: None,
                    review: Box::new(built.review),
                    updated_panels: None,
                };
                (review, confirm, copy_of(paths, &of))
            }
        },
        // A review that can't be built again, or has nothing left to do, has changed.
        PluginHelperAction::Commit {
            of,
            digest: confirmed,
        } => {
            let outcome = match build(paths, &of) {
                Ok(mut built) if digest(&of, &built) == Some(confirmed) => {
                    match built.commit.take() {
                        Some(commit) => apply(paths.trust_dir, built, commit),
                        None => code(PluginRefusalCode::Changed),
                    }
                }
                _ => code(PluginRefusalCode::Changed),
            };
            (outcome, None, None)
        }
    };
    encode(outcome, confirm, copy)
}

/// Runs `combine plugin helper` with the config files in `trust_dir`. Returns the exit code: 0
/// when it replied, 2 when the input wasn't a request, 1 when the reply couldn't be written.
pub fn run(trust_dir: &Path, input: &mut dyn Read, output: &mut dyn Write) -> u8 {
    let mut request = Vec::new();
    let cap = PLUGIN_HELPER_REQUEST_MAX_BYTES as u64 + 1;
    if input.take(cap).read_to_end(&mut request).is_err() {
        return 2;
    }
    let starters = std::env::current_exe()
        .and_then(|executable| executable.canonicalize())
        .map(|executable| host_files::parent_dir(&executable).join(RESOURCE_DIR))
        .unwrap_or_default();
    let paths = Paths {
        trust_dir,
        starters: &starters,
        program_dirs: host_dirs().unwrap_or_default(),
    };
    let Some(reply) = answer(&request, &paths) else {
        return 2;
    };
    // Not 2: the daemon reads that with no output as a `combine` without this command, and
    // here a commit may have written.
    match output.write_all(&reply).and_then(|()| output.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use combined::testing::ShortTempDir;

    /// Builds the review of `of`, lets `edit` change a file as another writer would between
    /// the digest check and the locks, then commits.
    fn commit_after(paths: &Paths, of: &PluginPreview, edit: impl FnOnce()) -> PluginOutcome {
        let mut built = build(paths, of).unwrap();
        let commit = built.commit.take().unwrap();
        edit();
        apply(paths.trust_dir, built, commit)
    }

    fn append_newline(path: &Path) {
        let mut bytes = fs::read(path).unwrap_or_else(|_| b"{\"version\":1}".to_vec());
        bytes.push(b'\n');
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_write_the_app_cannot_be_told_of_is_unknown() {
        let long = |bytes: usize| "x".repeat(bytes);
        let done = |guidance: String| PluginOutcome::Done {
            release: None,
            guidance: Some(guidance),
            needs_approval: false,
        };
        let partial = PluginOutcome::Partial {
            message: long(MESSAGE_MAX_BYTES + 1),
            plugin_changed: true,
            sources_changed: false,
        };
        // Over one string's limit, and over the whole reply's.
        for outcome in [
            done(long(MESSAGE_MAX_BYTES + 1)),
            done(long(PLUGIN_HELPER_REPLY_MAX_BYTES)),
            partial,
        ] {
            let bytes = encode(outcome, Some("digest".to_owned()), None).unwrap();
            let reply: PluginHelperReply = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(reply.outcome, PluginOutcome::Unknown {});
            assert_eq!(reply.digest, None);
        }
    }

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reply_that_cannot_be_written_exits_1() {
        let dir = ShortTempDir::new();
        let request = format!(r#"{{"version":{PROTOCOL_VERSION},"action":{{"type":"list"}}}}"#);
        let code = run(dir.path(), &mut request.as_bytes(), &mut Closed);
        assert_eq!(code, 1);
    }

    #[test]
    fn an_edit_after_the_digest_was_checked_is_not_overwritten() {
        let dir = ShortTempDir::new();
        let cfg = dir.path().join("cfg");
        let plugin = dir.path().join("plugin");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&plugin).unwrap();
        fs::write(
            plugin.join("plugin.json"),
            r#"{"version":1,"name":"acme","release":"1.0.0","capabilities":{"cli":["prs"]},
                "panels":{"all":{"title":"All","produces":"combine/issue@1","loader":"l.js"}}}"#,
        )
        .unwrap();
        fs::write(plugin.join("l.js"), "export default async () => [];\n").unwrap();
        let paths = Paths {
            trust_dir: &cfg,
            starters: dir.path(),
            program_dirs: &[],
        };
        let (trust, settings) = (cfg.join(TRUST_FILE), cfg.join(SETTINGS_FILE));
        let folder = PluginPreview::Folder {
            folder: plugin.to_str().unwrap().to_owned(),
        };
        let changed = code(PluginRefusalCode::Changed);

        let outcome = commit_after(&paths, &folder, || append_newline(&settings));
        assert_eq!(outcome, changed, "folder");
        assert!(!trust.exists());

        let installed = commit_after(&paths, &folder, || {});
        assert!(matches!(installed, PluginOutcome::Done { .. }));
        fs::write(
            &settings,
            r#"{"version":1,"cli":[{"label":"prs","program":"/usr/bin/true"}]}"#,
        )
        .unwrap();
        let target = PluginTarget {
            name: "acme".to_owned(),
            scope: PluginHome::Host {},
        };
        for (of, edited) in [
            (
                PluginPreview::Sources {
                    target: target.clone(),
                },
                &settings,
            ),
            (PluginPreview::Uninstall { target }, &trust),
        ] {
            let mut left = None;
            let outcome = commit_after(&paths, &of, || {
                append_newline(edited);
                left = Some((fs::read(&trust).unwrap(), fs::read(&settings).unwrap()));
            });
            assert_eq!(outcome, changed, "{of:?}");
            let now = (fs::read(&trust).unwrap(), fs::read(&settings).unwrap());
            assert_eq!(Some(now), left, "{of:?}");
        }
    }
}
