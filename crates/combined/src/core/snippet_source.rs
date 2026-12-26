//! The one source the daemon calls by itself: GitHub's file source, for a permalink whose lines
//! the project's commits don't have (SPEC.md, Security model). Pure.

use std::path::Path;
use std::sync::LazyLock;

use combine_protocol::{PluginHome, PluginTarget};
use serde_json::{json, Value};

use crate::core::plugins::installs_named;
use crate::model::{parse_host_settings, CliEntry, EntryState, HostSettings, Permalink, Scope};
use crate::ports::{CliValue, LoadedPlugin};

pub const SNIPPET_SOURCE: &str = "github-file";
const PLUGIN: &str = "github";

/// The entry the daemon was built to call, written as settings are. The GitHub plugin ships it
/// (`plugins/github/sources.json`); setup writes where the host's `gh` is as its program, so of
/// that only the file's name is compared, and everything else must be the same.
const EXPECTED: &str = r#"{"version":1,"cli":[{
    "label": "github-file",
    "program": "/gh",
    "args": ["api", "graphql", "--hostname", "github.com",
        "-f", "query=query($owner: String!, $name: String!, $oid: GitObjectID!, $path: String!) { repository(owner: $owner, name: $name, followRenames: false) { object(oid: $oid) { ... on Commit { file(path: $path) { object { ... on Blob { text byteSize isBinary isTruncated } } } } } } }",
        "-f", "{owner}", "-f", "{name}", "-f", "{oid}", "-f", "{path}"],
    "slots": {
        "owner": {"type": "string", "pattern": "owner=[A-Za-z0-9][A-Za-z0-9-]{0,38}"},
        "name": {"type": "string", "pattern": "name=([A-Za-z0-9_][A-Za-z0-9._-]{0,99}|\\.[A-Za-z0-9_-][A-Za-z0-9._-]{0,98}|\\.\\.[A-Za-z0-9._-]{1,98})"},
        "oid": {"type": "string", "pattern": "oid=[0-9a-f]{40}"},
        "path": {"type": "string", "pattern": "path=[^/\\x00-\\x1f\\x7f][^\\x00-\\x1f\\x7f]*"}
    },
    "output": "json",
    "timeout_ms": 8000,
    "ttl_ms": 3600000
}]}"#;

static EXPECTED_ENTRY: LazyLock<Option<CliEntry>> = LazyLock::new(|| {
    let settings = parse_host_settings(EXPECTED).ok()?;
    settings.entry(SNIPPET_SOURCE).cloned()
});

/// The install of the GitHub plugin that declares the source and serves `space`: the project's,
/// else the host's. Without one a link stays a link.
pub fn snippet_plugin(space: &str, plugins: &[LoadedPlugin]) -> Option<PluginTarget> {
    let (project, host) = installs_named(PLUGIN, space, plugins);
    let declares = |loaded: &&LoadedPlugin| {
        loaded.approved.as_ref().is_ok_and(|plugin| {
            let declared = &plugin.manifest.capabilities;
            declared.iter().any(|label| label == SNIPPET_SOURCE)
        })
    };
    let install = [project, host].into_iter().flatten().find(declares)?;
    Some(PluginTarget {
        name: PLUGIN.to_owned(),
        scope: match &install.install.scope {
            Scope::Host => PluginHome::Host {},
            Scope::Project(path) => PluginHome::Project { path: path.clone() },
        },
    })
}

/// The definition of the host's entry, if the user approved it and it is the one built in but
/// for where its program is. The call is held to that definition.
pub fn snippet_entry(settings: &HostSettings) -> Option<String> {
    let entry = settings.entry(SNIPPET_SOURCE)?;
    let expected = EXPECTED_ENTRY.as_ref()?;
    let name = |program: &str| Path::new(program).file_name().map(ToOwned::to_owned);
    let mut elsewhere = entry.clone();
    elsewhere.program.clone_from(&expected.program);
    let as_built = name(&entry.program) == name(&expected.program)
        && elsewhere.canonical_json() == expected.canonical_json();
    (as_built && settings.state(entry) == EntryState::Approved)
        .then(|| entry.definition_hash.clone())
}

/// The call's args for `link`.
pub fn snippet_args(link: &Permalink) -> String {
    let args: Value = json!({
        "owner": format!("owner={}", link.owner()),
        "name": format!("name={}", link.name()),
        "oid": format!("oid={}", link.commit),
        "path": format!("path={}", link.path),
    });
    args.to_string()
}

/// The most bytes of a file GitHub gives; it says the rest is truncated.
const TEXT_MAX_BYTES: usize = 512_000;

/// What the source's reply says of the asked file.
pub(super) enum SnippetAnswer {
    /// No such commit, or no file at the path in it.
    Missing,
    NotText,
    /// The file's text, or only its start when `truncated`.
    Text {
        text: String,
        truncated: bool,
    },
}

/// Reads the reply, `None` if it isn't the answer to the built-in query.
pub(super) fn snippet_answer(value: &CliValue) -> Option<SnippetAnswer> {
    let (CliValue::Json(reply) | CliValue::Text(reply)) = value;
    let mut reply: Value = serde_json::from_str(reply).ok()?;
    let commit = reply.pointer_mut("/data/repository")?.get_mut("object")?;
    // An object that isn't a commit has none of the query's fields.
    let file = match commit {
        Value::Null => return Some(SnippetAnswer::Missing),
        Value::Object(fields) if fields.is_empty() => return Some(SnippetAnswer::Missing),
        _ => commit.get_mut("file")?,
    };
    if file.is_null() {
        return Some(SnippetAnswer::Missing);
    }
    let blob = file.get_mut("object")?;
    // A folder or a submodule.
    if blob.is_null() || blob.as_object().is_some_and(serde_json::Map::is_empty) {
        return Some(SnippetAnswer::NotText);
    }
    let size = blob.get("byteSize")?.as_u64()?;
    let truncated = blob.get("isTruncated")?.as_bool()?;
    let binary = match blob.get("isBinary")? {
        Value::Null => true,
        found => found.as_bool()?,
    };
    match blob.get_mut("text")?.take() {
        _ if binary => Some(SnippetAnswer::NotText),
        Value::String(text) if fits(text.len(), size, truncated) => {
            Some(SnippetAnswer::Text { text, truncated })
        }
        _ => None,
    }
}

/// Whether a text of `len` bytes can be all, or the start, of a file of `size` bytes.
fn fits(len: usize, size: u64, truncated: bool) -> bool {
    let given = len as u64;
    len <= TEXT_MAX_BYTES && (given == size || (truncated && given < size))
}

/// Whether a reply may be cached.
pub fn snippet_reply_whole(value: &CliValue) -> bool {
    snippet_answer(value).is_some()
}
