//! Host-level space management, separate from folder-space snapshots.

use std::{fmt, marker::PhantomData};

use serde::de::{value::MapAccessDeserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::codec::{bad_json, parse};
use crate::{DecodeError, HostId, RequestId, TermId};

/// Deserializes a tagged payload without buffering a tree of arbitrary JSON in serde's
/// internally tagged enum decoder. The first pass reads just the tag; the second decodes
/// only the declared fields and rejects fields from other variants.
macro_rules! tagged_object {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($tag:literal => $variant:ident {
                $($(#[$field_meta:meta])* $field:ident: $ty:ty),* $(,)?
            }),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
        #[serde(tag = "type")]
        pub enum $name {
            $(#[serde(rename = $tag)] $variant { $($field: $ty),* }),*
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                struct Tag {
                    #[serde(rename = "type")]
                    kind: String,
                }

                let raw = Box::<RawValue>::deserialize(deserializer)?;
                if !raw.get().starts_with('{') {
                    return Err(D::Error::custom("expected a management object"));
                }
                let tag: Tag = serde_json::from_str(raw.get()).map_err(D::Error::custom)?;
                match tag.kind.as_str() {
                    $($tag => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Fields {
                            #[serde(rename = "type")]
                            _tag: serde::de::IgnoredAny,
                            $($(#[$field_meta])* $field: $ty),*
                        }
                        let Fields { _tag: _, $($field),* } =
                            serde_json::from_str(raw.get()).map_err(D::Error::custom)?;
                        Ok(Self::$variant { $($field),* })
                    })*
                    other => Err(D::Error::unknown_variant(other, &[$($tag),*])),
                }
            }
        }
    };
}

/// Drive the ordinary closed-struct decoder with a map only, not Serde's positional form.
fn deserialize_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(PhantomData))
}

macro_rules! object_record {
    (pub struct $name:ident { $($(#[$meta:meta])* pub $field:ident: $ty:ty),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
        pub struct $name {
            $(pub $field: $ty),+
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    $($(#[$meta])* $field: $ty),+
                }

                let Fields { $($field),+ } = deserialize_object(deserializer)?;
                Ok(Self { $($field),+ })
            }
        }
    };
}

/// A request bound to a configured host and its current backend instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpaceManagement {
    pub request: RequestId,
    pub host_id: HostId,
    pub instance: String,
    pub op: SpaceManagementOp,
}

impl SpaceManagement {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(rename = "type")]
            _tag: serde::de::IgnoredAny,
            request: RequestId,
            host_id: HostId,
            instance: String,
            op: SpaceManagementOp,
        }
        let fields: Fields = parse(text)?;
        Ok(Self {
            request: fields.request,
            host_id: fields.host_id,
            instance: fields.instance,
            op: fields.op,
        })
    }
}

tagged_object! {
    /// `space` arguments are opaque, unqualified space IDs, never folder paths.
    pub enum SpaceManagementOp {
        "inventory" => Inventory {},
        "browse" => Browse { path: String },
        "create" => Create { folder: String, name: String },
        "preview_close" => PreviewClose { space: String },
        "close" => Close { space: String, offer: u64 },
        "inspect_space" => InspectSpace { space: String },
        "start_shell" => StartShell { space: String, offer: u64 },
        "check_end_recovery" => CheckEndRecovery { terminal: TermId, created_ms: u64 },
        "preview_end_recovery" => PreviewEndRecovery { terminal: TermId, created_ms: u64 },
        "confirm_end_recovery" => ConfirmEndRecovery { terminal: TermId, folder: String, offer: u64 },
    }
}

/// The control receipt for a `space_management` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpaceManagementResult {
    pub request: RequestId,
    pub result: SpaceManagementOutcome,
}

impl SpaceManagementResult {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(rename = "type")]
            _tag: serde::de::IgnoredAny,
            request: RequestId,
            result: SpaceManagementOutcome,
        }
        let Fields {
            request, result, ..
        } = parse(text)?;
        if let SpaceManagementOutcome::SpaceInspection { empty, offer, .. } = &result {
            if *empty != offer.is_some() {
                return Err(bad_json(
                    &"a space inspection has an offer exactly when empty",
                ));
            }
        }
        Ok(Self { request, result })
    }
}

tagged_object! {
    pub enum SpaceManagementOutcome {
        "inventory" => Inventory { spaces: Vec<ManagedSpace> },
        "directory" => Directory {
            path: String,
            #[serde(deserialize_with = "Deserialize::deserialize")]
            parent: Option<String>,
            entries: Vec<SpaceDirectoryEntry>,
            truncated: bool,
        },
        "created" => Created { space: ManagedSpace, terminal: TermId },
        "close_preview" => ClosePreview {
            offer: u64,
            space: ManagedSpace,
            terminals: Vec<ClosePreviewTerminal>,
            dependents: Vec<DependentTerminal>,
        },
        "closed" => Closed { space: ManagedSpace, ended_count: u32 },
        "space_inspection" => SpaceInspection {
            space: ManagedSpace,
            empty: bool,
            #[serde(deserialize_with = "Deserialize::deserialize")]
            offer: Option<u64>,
        },
        "shell_started" => ShellStarted { space: ManagedSpace, terminal: TermId },
        "end_recovery" => EndRecovery { terminal: TermId, created_ms: u64, current: bool },
        "end_recovery_preview" => EndRecoveryPreview {
            terminal: TermId,
            offer: u64,
            dependents: Vec<DependentTerminal>,
        },
        "end_recovery_result" => EndRecoveryResult { terminal: TermId, ended: bool },
        "refused" => Refused { code: SpaceManagementRefusalCode, message: String },
        "commit_unknown" => CommitUnknown { space: ManagedSpace, message: String },
        "create_incomplete" => CreateIncomplete {
            space: ManagedSpace,
            shell: ShellOutcome,
            message: String,
        },
        "start_shell_incomplete" => StartShellIncomplete {
            space: ManagedSpace,
            shell: ShellOutcome,
            message: String,
        },
        "close_incomplete" => CloseIncomplete {
            space: ManagedSpace,
            ended_count: u32,
            remaining: Vec<CloseRemainingTerminal>,
            message: String,
        },
    }
}

object_record! {
    pub struct ManagedSpace {
        pub id: String,
        pub name: String,
        pub folder: String,
    }
}

object_record! {
    pub struct SpaceDirectoryEntry {
        pub name: String,
        pub path: String,
    }
}

object_record! {
    pub struct DependentTerminal {
        pub terminal: ClosePreviewTerminal,
        pub space_name: String,
    }
}

object_record! {
    pub struct ClosePreviewTerminal {
        pub id: TermId,
        pub name: String,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        pub attention: Option<TerminalAttention>,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAttention {
    Working,
    Blocked,
}

object_record! {
    pub struct CloseRemainingTerminal {
        pub id: TermId,
        pub created_ms: u64,
        pub name: String,
        pub outcome: CloseTerminalOutcome,
    }
}

/// The outcome for an unresolved member in a close, not a statement about its liveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseTerminalOutcome {
    Failed,
    Unknown,
    NotAttempted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOutcome {
    NotStarted,
    Unknown,
}

/// A refusal asserts that this request had no effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceManagementRefusalCode {
    UnsupportedHost,
    HostChanged,
    LayoutMissing,
    LayoutUnreadable,
    InvalidDirectory,
    InvalidName,
    UnknownSpace,
    AmbiguousOwnership,
    UnverifiedDependencies,
    DependenciesChanged,
    RecoveryNotWatched,
    StalePreview,
    StaleEmptyCheck,
    SpaceNotEmpty,
    LayoutConflict,
    Busy,
    Limit,
    Unavailable,
}
