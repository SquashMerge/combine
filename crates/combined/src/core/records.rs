//! Loader output: the envelope, Combine's six record types and their registry, the descriptor,
//! and the checks the daemon runs on every result (SPEC.md, Loader output). Pure: no I/O; the
//! schemas are Combine's own files, compiled in.

mod descriptor;
mod registry;
mod result;
mod schema;
mod time;

pub use descriptor::{
    descriptor_canonical, descriptor_hash, Column, ColumnSpec, ColumnType, Descriptor,
    DescriptorRefusal, DescriptorSpec, Paging, PagingMode, XAxis,
};
pub use registry::{
    RecordType, RecordTypeRegistry, CHECK_STATES, ISSUE_STATES, PULL_REQUEST_STATES,
};
pub use result::{
    check_result, empty_with_errors_summary, finish_lines_run, finish_run, InvalidOutput,
    ResultOutcome, RunFailure, RunReport, ValidResult, CELLS_MAX, CELL_TEXT_MAX_BYTES,
    EXT_MAX_BYTES, FIRST_ERROR_CHARS_MAX, POINTER_MAX_BYTES, RECORD_MAX_BYTES, RESULT_MAX_BYTES,
    RESULT_MAX_DEPTH, TABLE_RECORDS_MAX, TAGS_MAX, TAG_MAX_BYTES,
};
pub use schema::{valid_url, Schema, SchemaError, SchemaRefusal, Violation, SCHEMA_KEYWORDS};
pub use time::{format_rfc3339_ms, parse_rfc3339_ms};
