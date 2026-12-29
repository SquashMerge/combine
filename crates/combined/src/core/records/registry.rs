//! Combine's record types and the registry that holds their schemas.

use std::sync::OnceLock;

use super::schema::{Schema, SchemaError};
use crate::ports::RecordSchema;

pub const ISSUE_STATES: [&str; 3] = ["Open", "InProgress", "Closed"];
pub const PULL_REQUEST_STATES: [&str; 4] = ["Open", "Draft", "Merged", "Closed"];
pub const CHECK_STATES: [&str; 6] = [
    "Queued",
    "Running",
    "Passed",
    "Failed",
    "Cancelled",
    "Skipped",
];

/// A record type the daemon ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordType {
    Row,
    Issue,
    PullRequest,
    Check,
    Log,
    Series,
    IssueDetail,
    PullRequestDetail,
    Diff,
    Object,
    /// The one value of a panel type that draws its own page.
    Page,
}

impl RecordType {
    pub const ALL: [RecordType; 11] = [
        RecordType::Row,
        RecordType::Issue,
        RecordType::PullRequest,
        RecordType::Check,
        RecordType::Log,
        RecordType::Series,
        RecordType::IssueDetail,
        RecordType::PullRequestDetail,
        RecordType::Diff,
        RecordType::Object,
        RecordType::Page,
    ];

    /// The registry name, such as `combine/row@1`.
    pub fn name(self) -> &'static str {
        match self {
            RecordType::Row => "combine/row@1",
            RecordType::Issue => "combine/issue@1",
            RecordType::PullRequest => "combine/pull_request@1",
            RecordType::Check => "combine/check@1",
            RecordType::Log => "combine/log@1",
            RecordType::Series => "combine/series@1",
            RecordType::IssueDetail => "combine/issue_detail@1",
            RecordType::PullRequestDetail => "combine/pull_request_detail@1",
            RecordType::Diff => "combine/diff@1",
            RecordType::Object => "combine/object@1",
            RecordType::Page => "combine/page@1",
        }
    }

    /// The schema the host validator checks a run of this type with.
    pub fn record_schema(self) -> RecordSchema {
        RecordSchema::Registry(self.name().to_owned())
    }

    /// The name without its namespace and version.
    pub fn short(self) -> &'static str {
        match self {
            RecordType::Row => "row",
            RecordType::Issue => "issue",
            RecordType::PullRequest => "pull_request",
            RecordType::Check => "check",
            RecordType::Log => "log",
            RecordType::Series => "series",
            RecordType::IssueDetail => "issue_detail",
            RecordType::PullRequestDetail => "pull_request_detail",
            RecordType::Diff => "diff",
            RecordType::Object => "object",
            RecordType::Page => "page",
        }
    }

    /// The type with exactly this registry name.
    pub fn from_name(name: &str) -> Option<RecordType> {
        RecordType::ALL
            .into_iter()
            .find(|record_type| record_type.name() == name)
    }

    /// The type's schema file, as compiled into the daemon. The registry loads these bytes, and
    /// the built-in loaders skill serves them.
    pub const fn schema_text(self) -> &'static str {
        match self {
            RecordType::Row => include_str!("schemas/row.json"),
            RecordType::Issue => include_str!("schemas/issue.json"),
            RecordType::PullRequest => include_str!("schemas/pull_request.json"),
            RecordType::Check => include_str!("schemas/check.json"),
            RecordType::Log => include_str!("schemas/log.json"),
            RecordType::Series => include_str!("schemas/series.json"),
            RecordType::IssueDetail => include_str!("schemas/issue_detail.json"),
            RecordType::PullRequestDetail => include_str!("schemas/pull_request_detail.json"),
            RecordType::Diff => include_str!("schemas/diff.json"),
            RecordType::Object => include_str!("schemas/object.json"),
            RecordType::Page => include_str!("schemas/page.json"),
        }
    }

    /// A larger compact JSON cap than the default, if this type needs one.
    pub fn record_max_bytes_override(self) -> Option<usize> {
        match self {
            RecordType::IssueDetail | RecordType::PullRequestDetail | RecordType::Diff => {
                Some(262_144)
            }
            _ => None,
        }
    }

    /// Whether a result of this type is a table, so it holds at most 1,000 records.
    pub fn is_table(self) -> bool {
        matches!(
            self,
            RecordType::Row | RecordType::Issue | RecordType::PullRequest | RecordType::Check
        )
    }

    /// Whether each record carries a `ref` that is unique within a result.
    pub fn has_ref(self) -> bool {
        matches!(
            self,
            RecordType::Issue | RecordType::PullRequest | RecordType::Check
        )
    }

    /// Whether each record may carry `links`.
    pub fn has_links(self) -> bool {
        matches!(
            self,
            RecordType::Issue
                | RecordType::PullRequest
                | RecordType::IssueDetail
                | RecordType::PullRequestDetail
        )
    }
}

/// The schemas of the shipped types and of the result envelope, loaded once.
#[derive(Debug)]
pub struct RecordTypeRegistry {
    schemas: [Schema; RecordType::ALL.len()],
    envelope: Schema,
}

static SHIPPED: OnceLock<Result<RecordTypeRegistry, SchemaError>> = OnceLock::new();

impl RecordTypeRegistry {
    /// The result envelope's schema file, as compiled into the daemon.
    pub const ENVELOPE_SCHEMA_TEXT: &'static str = include_str!("schemas/envelope.json");

    /// The registry built from the files compiled into the daemon. An error here means a
    /// shipped schema left the subset, which a test pins.
    pub fn shipped() -> Result<&'static RecordTypeRegistry, &'static SchemaError> {
        SHIPPED.get_or_init(build).as_ref()
    }

    /// The type named `name`, such as `combine/row@1`.
    pub fn lookup(&self, name: &str) -> Option<RecordType> {
        RecordType::from_name(name)
    }

    pub fn schema(&self, record_type: RecordType) -> &Schema {
        let at = RecordType::ALL
            .iter()
            .position(|candidate| *candidate == record_type)
            .unwrap_or(0);
        &self.schemas[at]
    }

    /// The schema of the result envelope. It is not a record type.
    pub fn envelope(&self) -> &Schema {
        &self.envelope
    }
}

fn build() -> Result<RecordTypeRegistry, SchemaError> {
    Ok(RecordTypeRegistry {
        schemas: [
            Schema::load(RecordType::Row.schema_text())?,
            Schema::load(RecordType::Issue.schema_text())?,
            Schema::load(RecordType::PullRequest.schema_text())?,
            Schema::load(RecordType::Check.schema_text())?,
            Schema::load(RecordType::Log.schema_text())?,
            Schema::load(RecordType::Series.schema_text())?,
            Schema::load(RecordType::IssueDetail.schema_text())?,
            Schema::load(RecordType::PullRequestDetail.schema_text())?,
            Schema::load(RecordType::Diff.schema_text())?,
            Schema::load(RecordType::Object.schema_text())?,
            Schema::load(RecordType::Page.schema_text())?,
        ],
        envelope: Schema::load(RecordTypeRegistry::ENVELOPE_SCHEMA_TEXT)?,
    })
}
