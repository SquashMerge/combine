//! Loader output: the envelope, Combine's record types and their registry, the descriptor,
//! and the checks the daemon runs on every result (SPEC.md, Loader output). Pure: no I/O; the
//! schemas are Combine's own files, compiled in.

mod descriptor;
mod paging;
mod registry;
mod result;
mod schema;
mod time;

pub use descriptor::{
    descriptor_canonical, descriptor_hash, Column, ColumnSpec, ColumnType, Descriptor,
    DescriptorRefusal, DescriptorSpec, Paging, PagingMode, RunDescriptor, XAxis,
};
pub use paging::{paging_of, ResultPage};
pub use registry::{
    RecordType, RecordTypeRegistry, CHECK_STATES, ISSUE_STATES, PULL_REQUEST_STATES,
};
pub use result::{
    check_result, check_result_records, empty_with_errors_summary, finish_lines_run, finish_run,
    finish_scheduled_run, finish_update_run, result_problem, InvalidOutput,
    PreparedScheduledResult, ResultOutcome, ResultShape, RunFailure, RunReport,
    ScheduledPreparation, ValidResult, CELLS_MAX, CELL_TEXT_MAX_BYTES, EXT_MAX_BYTES,
    FIRST_ERROR_CHARS_MAX, POINTER_MAX_BYTES, RECORD_MAX_BYTES, RESULT_MAX_BYTES, RESULT_MAX_DEPTH,
    TABLE_RECORDS_MAX, TAGS_MAX, TAG_MAX_BYTES,
};
pub use schema::{
    valid_url, Schema, SchemaError, SchemaRefusal, SchemaRoot, Violation, LIMITED_SCHEMA_DEPTH_MAX,
    LIMITED_SCHEMA_ENUM_MAX, LIMITED_SCHEMA_PATTERN_MAX_BYTES, LIMITED_SCHEMA_PROPERTIES_MAX,
    LIMITED_SCHEMA_TEXT_MAX_BYTES, SCHEMA_KEYWORDS,
};
pub use time::{format_rfc3339_ms, parse_rfc3339_ms};
