//! Combine's six record types and the registry that holds their schemas.

use std::sync::OnceLock;

use super::schema::{Schema, SchemaError};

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

/// One of the six record types the daemon ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordType {
    Row,
    Issue,
    PullRequest,
    Check,
    Log,
    Series,
}

impl RecordType {
    pub const ALL: [RecordType; 6] = [
        RecordType::Row,
        RecordType::Issue,
        RecordType::PullRequest,
        RecordType::Check,
        RecordType::Log,
        RecordType::Series,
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
        }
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
        }
    }

    /// The type with exactly this registry name.
    pub fn from_name(name: &str) -> Option<RecordType> {
        RecordType::ALL
            .into_iter()
            .find(|record_type| record_type.name() == name)
    }

    /// Whether a result of this type is a table, so it holds at most 10,000 records.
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
        matches!(self, RecordType::Issue | RecordType::PullRequest)
    }
}

/// The schemas of the six types and of the result envelope, loaded once.
#[derive(Debug)]
pub struct RecordTypeRegistry {
    schemas: [Schema; 6],
    envelope: Schema,
}

static SHIPPED: OnceLock<Result<RecordTypeRegistry, SchemaError>> = OnceLock::new();

impl RecordTypeRegistry {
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
            Schema::load(include_str!("schemas/row.json"))?,
            Schema::load(include_str!("schemas/issue.json"))?,
            Schema::load(include_str!("schemas/pull_request.json"))?,
            Schema::load(include_str!("schemas/check.json"))?,
            Schema::load(include_str!("schemas/log.json"))?,
            Schema::load(include_str!("schemas/series.json"))?,
        ],
        envelope: Schema::load(include_str!("schemas/envelope.json"))?,
    })
}
