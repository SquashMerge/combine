//! Installing, updating, approving and removing a host's plugins: the request a client sends,
//! its result, and the private request and reply between the daemon and its plugin helper.
//!
//! Every string and list has a limit, enforced while it is decoded, so the helper's JSON is
//! held to the same limits as a frame. Environment values have no field here: a source review
//! names its variables only.

use std::{fmt, marker::PhantomData};

use serde::de::{Error as _, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::codec::{bad_json, parse};
use crate::object::{object_record, tagged_object};
use crate::{DecodeError, HostId, RequestId};

/// The most bytes of the request the daemon gives its plugin helper.
pub const PLUGIN_HELPER_REQUEST_MAX_BYTES: usize = 65_536;
/// The most bytes of the plugin helper's reply.
pub const PLUGIN_HELPER_REPLY_MAX_BYTES: usize = 524_288;
/// The most labels [`InstalledPlugin::needs_approval`] names.
pub const NEEDS_APPROVAL_NAMES_MAX: usize = 8;

/// Names, labels, releases, hashes, titles and other identifiers.
const NAME_BYTES: usize = 256;
const PATH_BYTES: usize = 4_096;
const MESSAGE_BYTES: usize = 16_384;
/// Commands, URLs and detail lines as a terminal shows them. A reply holds nothing longer.
const SHOWN_BYTES: usize = PLUGIN_HELPER_REPLY_MAX_BYTES;

/// Installed plugins and starters, and the lists that name some of them.
const PLUGINS: usize = 64;
/// The sources one plugin declares, and the tools of one source.
const SOURCES: usize = 64;
const PANELS: usize = 16;
/// A new copy's files and the files it removes.
const FILES: usize = 128;
const SKIPPED: usize = 1_024;
const DETAILS: usize = 16;
const ENV_NAMES: usize = 256;
const NOTES: usize = 8;
const KINDS: usize = 32;
/// The sources a new copy no longer declares, and the plugins that refresh on an event.
const REMOVED_SOURCES: usize = 64;
const REFRESHES: usize = 64;
/// The panels one offer names, and one request approves.
pub const UPDATED_PANELS_MAX: usize = 64;
/// The commands an offer names, which is what one plugin can declare; and its tools.
const UPDATED_COMMANDS: usize = 64;
const UPDATED_TOOLS: usize = 64;

object_record! {
    pub struct PluginTarget {
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub name: String,
        pub scope: PluginHome,
    }
}

tagged_object! {
    /// Where a plugin is installed: for the whole host, or for one project.
    pub enum PluginHome {
        "host" => Host {},
        "project" => Project {
            #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
            path: String,
        },
    }
}

/// A request bound to a configured host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginManagement {
    pub request: RequestId,
    pub host_id: HostId,
    pub op: PluginOp,
}

impl PluginManagement {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(rename = "type")]
            _tag: serde::de::IgnoredAny,
            request: RequestId,
            host_id: HostId,
            op: PluginOp,
        }
        let fields: Fields = parse(text)?;
        if fields.host_id.0.len() > NAME_BYTES {
            return Err(bad_json(&TooLong(NAME_BYTES)));
        }
        Ok(Self {
            request: fields.request,
            host_id: fields.host_id,
            op: fields.op,
        })
    }
}

tagged_object! {
    /// `confirm` carries only the offer a review gave. `approve_panels` approves what an
    /// [`UpdatedPanels`] named, each panel only while its manifest still has the hash sent.
    pub enum PluginOp {
        "list" => List {},
        "preview" => Preview { of: PluginPreview },
        "confirm" => Confirm { offer: u64 },
        "approve_panels" => ApprovePanels {
            #[serde(deserialize_with = "list::<_, _, UPDATED_PANELS_MAX>")]
            panels: Vec<PanelManifest>,
        },
    }
}

object_record! {
    /// A panel, the execution manifest the user was shown for it, and the approved one that what
    /// is new in it was told against.
    pub struct PanelManifest {
        #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
        pub space: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub panel: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub manifest_hash: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub approved_hash: String,
    }
}

object_record! {
    /// The panels approved before whose manifest an update of their plugin alone changes, with
    /// what the update lets them do that their approvals didn't cover.
    pub struct UpdatedPanels {
        #[serde(deserialize_with = "list::<_, _, UPDATED_PANELS_MAX>")]
        pub panels: Vec<UpdatedPanel>,
        /// How many more there are than `panels` holds.
        pub more: u32,
        /// The CLI labels some of the approvals didn't cover.
        #[serde(deserialize_with = "names::<_, UPDATED_COMMANDS>")]
        pub commands: Vec<String>,
        /// The `server/tool` names some of the approvals didn't cover.
        #[serde(deserialize_with = "names::<_, UPDATED_TOOLS>")]
        pub tools: Vec<String>,
        /// The kinds whose contract isn't the approved one.
        #[serde(deserialize_with = "names::<_, KINDS>")]
        pub kinds: Vec<String>,
        /// Whether the plugin's own code draws one of `panels`.
        pub pages: bool,
    }
}

object_record! {
    pub struct UpdatedPanel {
        #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
        pub space: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub panel: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub title: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub manifest_hash: String,
        /// The manifest it was last approved to run, which this offer compares with.
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub approved_hash: String,
    }
}

object_record! {
    /// A panel an `approve_panels` left as it was.
    pub struct PanelNotApproved {
        #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
        pub space: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub panel: String,
        pub reason: NotApprovedReason,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotApprovedReason {
    /// It runs something else than the user was shown, or more than the update changed.
    Changed,
    /// It was approved to run something else since, so what the user was shown as new may leave
    /// something out.
    ApprovalChanged,
    /// The space has no such panel any more.
    Gone,
    /// What it runs isn't known now: its files are being read, or its plugin can't be used.
    NotReady,
}

tagged_object! {
    pub enum PluginPreview {
        "starter" => Starter { target: PluginTarget },
        "folder" => Folder {
            #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
            folder: String,
        },
        "sources" => Sources { target: PluginTarget },
        "uninstall" => Uninstall { target: PluginTarget },
    }
}

/// The answer to a `plugin_management` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginManagementResult {
    pub request: RequestId,
    pub result: PluginOutcome,
}

impl PluginManagementResult {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(rename = "type")]
            _tag: serde::de::IgnoredAny,
            request: RequestId,
            #[serde(deserialize_with = "outcome")]
            result: PluginOutcome,
        }
        let Fields {
            request, result, ..
        } = parse(text)?;
        Ok(Self { request, result })
    }
}

tagged_object! {
    /// A `review` with no offer has nothing to confirm. After `panels_approved`, every panel of
    /// the request that isn't in `not_approved` is approved.
    pub enum PluginOutcome {
        "listed" => Listed {
            #[serde(deserialize_with = "list::<_, _, PLUGINS>")]
            installed: Vec<InstalledPlugin>,
            #[serde(deserialize_with = "list::<_, _, PLUGINS>")]
            starters: Vec<StarterRow>,
            starters_missing: bool,
            settings_unusable: bool,
        },
        "review" => Review {
            #[serde(deserialize_with = "Deserialize::deserialize")]
            offer: Option<u64>,
            // Boxed so that a review doesn't set the size of every `DaemonMessage`.
            review: Box<PluginReview>,
            /// The panels an update would leave waiting for an approval. Only the daemon knows
            /// them, so the helper's is null.
            #[serde(deserialize_with = "Deserialize::deserialize")]
            updated_panels: Option<UpdatedPanels>,
        },
        "done" => Done {
            #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
            release: Option<String>,
            #[serde(deserialize_with = "optional_text::<_, MESSAGE_BYTES>")]
            guidance: Option<String>,
            needs_approval: bool,
        },
        "partial" => Partial {
            #[serde(deserialize_with = "text::<_, MESSAGE_BYTES>")]
            message: String,
            plugin_changed: bool,
            sources_changed: bool,
        },
        "panels_approved" => PanelsApproved {
            #[serde(deserialize_with = "list::<_, _, UPDATED_PANELS_MAX>")]
            not_approved: Vec<PanelNotApproved>,
        },
        "unknown" => Unknown {},
        "refused" => Refused {
            code: PluginRefusalCode,
            #[serde(deserialize_with = "optional_text::<_, MESSAGE_BYTES>")]
            message: Option<String>,
        },
    }
}

/// A refusal carries a sentence only with the code `refused`; the other codes have their own
/// text in the client.
fn outcome<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PluginOutcome, D::Error> {
    let outcome = PluginOutcome::deserialize(deserializer)?;
    if let PluginOutcome::Refused {
        code,
        message: Some(_),
    } = &outcome
    {
        if *code != PluginRefusalCode::Refused {
            return Err(D::Error::custom(
                "a refusal has a message only with the code refused",
            ));
        }
    }
    Ok(outcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRefusalCode {
    Changed,
    Expired,
    Busy,
    TooLarge,
    Unavailable,
    UpdateCombine,
    Refused,
}

object_record! {
    /// `needs_approval` names the first [`NEEDS_APPROVAL_NAMES_MAX`] of the
    /// `needs_approval_count` sources that wait only for an approval. `not_set_up` counts those
    /// the host has no definition of, whose program isn't in `missing_programs`.
    pub struct InstalledPlugin {
        pub target: PluginTarget,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub release: String,
        /// The installed copy this entry is about: `updated_panels` are of the same one.
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub plugin_hash: String,
        pub project: ProjectState,
        pub copy: CopyState,
        #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
        pub update: Option<String>,
        #[serde(deserialize_with = "names::<_, NEEDS_APPROVAL_NAMES_MAX>")]
        pub needs_approval: Vec<String>,
        #[serde(deserialize_with = "source_count")]
        pub needs_approval_count: u32,
        #[serde(deserialize_with = "source_count")]
        pub not_set_up: u32,
        #[serde(deserialize_with = "list::<_, _, SOURCES>")]
        pub missing_programs: Vec<MissingProgram>,
        /// The panels its last update left waiting for an approval. Only the daemon knows them,
        /// so the helper's is null.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        pub updated_panels: Option<UpdatedPanels>,
    }
}

object_record! {
    /// A program a plugin's sources run that the host doesn't have.
    pub struct MissingProgram {
        /// Its name, or its full path when a stored source gives one.
        #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
        pub name: String,
        /// The command that signs in, for a program the shipped plugins use.
        #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
        pub sign_in: Option<String>,
        /// Where the program is now, when only a stored source's path is out of date: the
        /// starter's review puts it in.
        #[serde(deserialize_with = "optional_text::<_, PATH_BYTES>")]
        pub found: Option<String>,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectState {
    NotProject,
    Present,
    Missing,
    Unknown,
}

tagged_object! {
    pub enum CopyState {
        "good" => Good {},
        "differs" => Differs {},
        "unusable" => Unusable { fix: CopyFix },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyFix {
    Repair,
    Update,
    Reinstall,
}

object_record! {
    /// A starter with no install for the whole host.
    pub struct StarterRow {
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub name: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub release: String,
    }
}

tagged_object! {
    /// What the user is shown before confirming.
    pub enum PluginReview {
        "install" => Install {
            target: PluginTarget,
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            release: String,
            action: InstallAction,
            old_copy_unusable: bool,
            #[serde(deserialize_with = "list::<_, _, PANELS>")]
            panels: Vec<ReviewPanel>,
            #[serde(deserialize_with = "names::<_, PANELS>")]
            removed_panels: Vec<String>,
            #[serde(deserialize_with = "list::<_, _, REMOVED_SOURCES>")]
            removed_sources: Vec<RemovedSource>,
            #[serde(deserialize_with = "list::<_, _, SOURCES>")]
            sources: Vec<SourceReview>,
            #[serde(deserialize_with = "names::<_, PLUGINS>")]
            unchecked: Vec<String>,
            #[serde(deserialize_with = "list::<_, _, FILES>")]
            files: Vec<ReviewFile>,
            #[serde(deserialize_with = "texts::<_, SKIPPED, PATH_BYTES>")]
            skipped: Vec<String>,
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            plugin_hash: String,
            #[serde(deserialize_with = "list::<_, _, NOTES>")]
            notes: Vec<ReviewNote>,
        },
        "sources" => Sources {
            target: PluginTarget,
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            release: String,
            #[serde(deserialize_with = "list::<_, _, SOURCES>")]
            sources: Vec<SourceReview>,
        },
        "uninstall" => Uninstall {
            target: PluginTarget,
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            release: String,
            kept_sources: KeptSources,
            #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
            falls_back: Option<String>,
            #[serde(deserialize_with = "names::<_, PLUGINS>")]
            dependents: Vec<String>,
            /// The plugins with a panel type that refreshes on an event of the removed one.
            #[serde(deserialize_with = "names::<_, REFRESHES>")]
            refreshes: Vec<String>,
            #[serde(deserialize_with = "names::<_, PLUGINS>")]
            unchecked: Vec<String>,
        },
    }
}

tagged_object! {
    pub enum InstallAction {
        "install" => Install {},
        "update" => Update {
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            from: String,
        },
        "replace" => Replace {
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            from: String,
        },
        "repair" => Repair {},
        "up_to_date" => UpToDate {},
    }
}

tagged_object! {
    /// The source labels an uninstall leaves set up, when they can be listed.
    pub enum KeptSources {
        "known" => Known {
            #[serde(deserialize_with = "names::<_, SOURCES>")]
            labels: Vec<String>,
        },
        "copy_unusable" => CopyUnusable {},
        "settings_unusable" => SettingsUnusable {},
    }
}

object_record! {
    pub struct ReviewPanel {
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub title: String,
        pub added: bool,
    }
}

object_record! {
    pub struct ReviewFile {
        #[serde(deserialize_with = "text::<_, PATH_BYTES>")]
        pub path: String,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub hash: String,
        pub change: FileChange,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Same,
    Added,
    Changed,
    Removed,
}

tagged_object! {
    pub enum ReviewNote {
        // The plugin has a panel type that its own web page draws. First in a review's notes.
        "draws_panels" => DrawsPanels {},
        "new_major" => NewMajor { from: u32, to: u32 },
        "pins_may_break" => PinsMayBreak {
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            from: String,
        },
        "kinds_changed" => KindsChanged {
            #[serde(deserialize_with = "names::<_, KINDS>")]
            kinds: Vec<String>,
        },
    }
}

object_record! {
    /// One source a plugin declares. `command` is a CLI entry or an MCP stdio server as the
    /// terminal shows it, without its environment, of which `env_names` lists the names. `url`
    /// is an MCP HTTP server's. `cwd` is set for MCP stdio only; otherwise the source runs in
    /// the space's folder.
    pub struct SourceReview {
        pub kind: SourceKind,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub label: String,
        pub state: SourceState,
        #[serde(deserialize_with = "optional_text::<_, SHOWN_BYTES>")]
        pub command: Option<String>,
        #[serde(deserialize_with = "optional_text::<_, SHOWN_BYTES>")]
        pub url: Option<String>,
        #[serde(deserialize_with = "optional_text::<_, SHOWN_BYTES>")]
        pub cwd: Option<String>,
        #[serde(deserialize_with = "texts::<_, DETAILS, SHOWN_BYTES>")]
        pub details: Vec<String>,
        #[serde(deserialize_with = "names::<_, ENV_NAMES>")]
        pub env_names: Vec<String>,
        #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
        pub bearer_env: Option<String>,
        #[serde(deserialize_with = "list::<_, _, SOURCES>")]
        pub tools: Vec<ToolReview>,
        #[serde(deserialize_with = "names::<_, SOURCES>")]
        pub dropped_tools: Vec<String>,
        #[serde(deserialize_with = "names::<_, PLUGINS>")]
        pub used_by: Vec<String>,
        /// The installed copy didn't declare this source. That isn't [`SourceState::Add`],
        /// which says settings.json doesn't store it. False for a first install, in a source
        /// review and when the installed copy can't be read.
        pub added: bool,
    }
}

object_record! {
    /// A source the installed copy declares and the new one doesn't, or some of its tools when
    /// its kind and label are still declared. `tools` is empty for a CLI source. When its kind
    /// and label are both gone, its approval stays.
    pub struct RemovedSource {
        pub kind: SourceKind,
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub label: String,
        #[serde(deserialize_with = "names::<_, SOURCES>")]
        pub tools: Vec<String>,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Cli,
    Mcp,
}

object_record! {
    pub struct ToolReview {
        #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
        pub name: String,
        pub approved: bool,
        /// As [`SourceReview::added`], for this tool.
        pub added: bool,
    }
}

/// What confirming does to a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// The definition and every declared tool are approved already.
    Approved,
    /// Stored and never approved.
    Approve,
    /// The stored definition changed since it was approved.
    ApproveChanged,
    /// The server is approved and some declared tool isn't.
    AddTools,
    /// Not stored; the shipped starter defines it.
    Add,
    /// The stored definition differs from the shipped starter's.
    Replace,
    /// Not stored, with nothing to add: it can't be approved from a review.
    Missing,
}

object_record! {
    /// What the daemon writes to its plugin helper. `version` is the daemon's
    /// [`PROTOCOL_VERSION`](crate::PROTOCOL_VERSION).
    pub struct PluginHelperRequest {
        pub version: u32,
        pub action: PluginHelperAction,
    }
}

tagged_object! {
    /// `commit` names the digest of the review it was confirmed from.
    pub enum PluginHelperAction {
        "list" => List {},
        "preview" => Preview { of: PluginPreview },
        "commit" => Commit {
            of: PluginPreview,
            #[serde(deserialize_with = "text::<_, NAME_BYTES>")]
            digest: String,
        },
    }
}

object_record! {
    /// What the plugin helper answers. `digest` binds a later commit to this review. `copy` is
    /// the folder a reviewed install was read from, which the daemon reads for the panels the
    /// install would change; it goes no further.
    pub struct PluginHelperReply {
        pub version: u32,
        #[serde(deserialize_with = "outcome")]
        pub outcome: PluginOutcome,
        #[serde(deserialize_with = "optional_text::<_, NAME_BYTES>")]
        pub digest: Option<String>,
        #[serde(deserialize_with = "optional_text::<_, PATH_BYTES>")]
        pub copy: Option<String>,
    }
}

struct TooLong(usize);

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a string is longer than {} bytes", self.0)
    }
}

/// A string of at most `MAX` bytes.
struct Text<const MAX: usize>(String);

impl<'de, const MAX: usize> Deserialize<'de> for Text<MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.len() > MAX {
            return Err(D::Error::custom(TooLong(MAX)));
        }
        Ok(Self(text))
    }
}

fn text<'de, D: Deserializer<'de>, const MAX: usize>(deserializer: D) -> Result<String, D::Error> {
    Text::<MAX>::deserialize(deserializer).map(|text| text.0)
}

/// A string or `null`; the key itself is required.
fn optional_text<'de, D: Deserializer<'de>, const MAX: usize>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<Text<MAX>>::deserialize(deserializer).map(|text| text.map(|text| text.0))
}

/// An array of at most `MAX` items, refused at the first one over.
fn list<'de, D, T, const MAX: usize>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct List<T, const MAX: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for List<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "an array of at most {MAX} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Vec<T>, A::Error> {
            let mut list = Vec::new();
            while let Some(item) = items.next_element()? {
                if list.len() == MAX {
                    return Err(A::Error::custom(format_args!(
                        "an array holds more than {MAX} items"
                    )));
                }
                list.push(item);
            }
            Ok(list)
        }
    }

    deserializer.deserialize_seq(List::<T, MAX>(PhantomData))
}

fn texts<'de, D: Deserializer<'de>, const ITEMS: usize, const MAX: usize>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    list::<D, Text<MAX>, ITEMS>(deserializer)
        .map(|list| list.into_iter().map(|text| text.0).collect())
}

fn names<'de, D: Deserializer<'de>, const ITEMS: usize>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    texts::<D, ITEMS, NAME_BYTES>(deserializer)
}

fn source_count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let count = u32::deserialize(deserializer)?;
    if count as usize > SOURCES {
        return Err(D::Error::custom(format_args!("a count is over {SOURCES}")));
    }
    Ok(count)
}
