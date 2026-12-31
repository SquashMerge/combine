//! The checks the daemon runs on every loader result, and what a finished run reports.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, OnceLock};

use serde::de::{Deserialize, Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::descriptor::{ColumnType, Descriptor, OwnDescriptor, RunDescriptor, XAxis};
use super::paging::{check_paging_keys, ResultPage};
use super::registry::{
    RecordType, RecordTypeRegistry, CHECK_STATES, ISSUE_STATES, PULL_REQUEST_STATES,
};
use super::schema::{child, valid_url, Schema, SchemaError, Violation};
use super::time::{format_rfc3339_ms, parse_rfc3339, parse_rfc3339_ms};
use crate::core::canonical::canonical_json;
use crate::core::kinds::{Kind, KindRecord};
use crate::core::panel_file::{clip_text, PANEL_ERROR_TEXT_MAX};
use crate::core::scheduler::{
    RefDigest, RowTitles, RunOutcome, ScheduledResult, ScheduledValidation, ValidatedRefresh,
    ValidatedScheduledCompletion,
};
use crate::model::{event_title, json_len, RefreshedEvent, RefreshedTopic};
use crate::ports::{
    LoaderOutput, LoaderRun, RunErrorCode, Trace, LINES_RECORDS_MAX, NOT_APPROVED,
    UPDATE_RECORDS_MAX, UPDATE_RECORDS_MAX_BYTES,
};

pub const RESULT_MAX_BYTES: usize = 983_040;
pub const RESULT_MAX_DEPTH: usize = 32;
pub const RECORD_MAX_BYTES: usize = 8_192;
pub const TABLE_RECORDS_MAX: usize = 1_000;
const SERIES_POINTS_MAX: usize = 1_000;
const DIFF_RECORDS_MAX: usize = 1_000;
const OBJECT_RECORDS_MAX: usize = 100;
/// The most levels of lists and objects one value of an object record nests.
const OBJECT_VALUE_MAX_DEPTH: usize = 8;
const OBJECT_TEXT_MAX_BYTES: usize = 4_096;
pub const EXT_MAX_BYTES: usize = 4_096;
pub const CELLS_MAX: usize = 32;
pub const TAGS_MAX: usize = 16;
pub const TAG_MAX_BYTES: usize = 64;
pub const CELL_TEXT_MAX_BYTES: usize = 4_096;
pub const POINTER_MAX_BYTES: usize = 1_024;

/// Why a result was refused. Nothing in `summary` comes from the loader: keys appear only in
/// `pointer`, and values nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidOutput {
    /// The record at fault, or `None` for the result as a whole.
    pub index: Option<usize>,
    /// An RFC 6901 pointer, relative to the record when `index` is set, else to the envelope.
    pub pointer: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultOutcome {
    Complete,
    Partial,
    EmptyWithErrors,
}

/// A result that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidResult {
    pub records: Vec<Value>,
    pub page: Option<Value>,
    pub as_of: String,
    pub errors: Vec<Value>,
    /// In how many seconds the loader asks to run again.
    pub retry_secs: Option<u32>,
}

impl ValidResult {
    pub fn outcome(&self) -> ResultOutcome {
        if self.errors.is_empty() {
            ResultOutcome::Complete
        } else if self.records.is_empty() {
            ResultOutcome::EmptyWithErrors
        } else {
            ResultOutcome::Partial
        }
    }
}

/// A run that failed, in the daemon's words plus the loader's capped message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailure {
    pub code: RunErrorCode,
    pub summary: String,
    pub loader_message: Option<String>,
    pub index: Option<usize>,
    pub pointer: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunReport {
    Valid(ValidResult),
    Failed(RunFailure),
}

impl RunReport {
    fn from_checked(checked: Result<CheckedResult<'_>, RunFailure>) -> Self {
        match checked {
            Ok(checked) => Self::Valid(checked.valid),
            Err(failure) => Self::Failed(failure),
        }
    }
}

/// Reports what a finished run came to.
pub fn finish_run(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    run: &LoaderRun,
) -> RunReport {
    RunReport::from_checked(check_registry_run(registry, descriptor, run))
}

fn check_registry_run<'a>(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    run: &'a LoaderRun,
) -> Result<CheckedResult<'a>, RunFailure> {
    finish_with(run, |text, finished, default| {
        check_result_as_of(
            registry,
            Declaration::Registry(descriptor),
            text,
            finished,
            default,
        )
    })
}

/// Reports the outcome of a scheduled loader against its admitted declaration.
pub fn finish_scheduled_run(
    registry: &RecordTypeRegistry,
    descriptor: &RunDescriptor,
    kind: Option<&Kind>,
    run: &LoaderRun,
) -> RunReport {
    RunReport::from_checked(check_scheduled_run(registry, descriptor, kind, run))
}

fn check_scheduled_run<'a>(
    registry: &RecordTypeRegistry,
    descriptor: &RunDescriptor,
    kind: Option<&Kind>,
    run: &'a LoaderRun,
) -> Result<CheckedResult<'a>, RunFailure> {
    match descriptor {
        RunDescriptor::Registry(descriptor) => check_registry_run(registry, descriptor, run),
        RunDescriptor::Own(descriptor) => {
            let Some(KindRecord::Own(schema)) = kind.map(Kind::record) else {
                return finish_with(run, |_, _, _| {
                    Err(root("the run has no admitted record schema".to_owned()))
                });
            };
            finish_with(run, |text, finished, default| {
                check_result_as_of(
                    registry,
                    Declaration::Own(descriptor, schema),
                    text,
                    finished,
                    default,
                )
            })
        }
    }
}

fn finish_with<'a>(
    run: &'a LoaderRun,
    check: impl FnOnce(&'a str, u64, u64) -> Result<CheckedResult<'a>, InvalidOutput>,
) -> Result<CheckedResult<'a>, RunFailure> {
    let invalid = |summary: &str| {
        Err(RunFailure {
            code: RunErrorCode::InvalidOutput,
            summary: summary.to_owned(),
            loader_message: None,
            index: None,
            pointer: None,
        })
    };
    match &run.output {
        LoaderOutput::Failed(failure) => Err(RunFailure {
            code: failure.code,
            summary: failure.summary.clone(),
            loader_message: failure.loader_message.clone(),
            index: None,
            pointer: None,
        }),
        LoaderOutput::Refused(refused) => Err(RunFailure {
            code: RunErrorCode::InvalidOutput,
            summary: refused.summary.clone(),
            loader_message: None,
            index: refused.index,
            pointer: (!refused.pointer.is_empty()).then(|| refused.pointer.clone()),
        }),
        LoaderOutput::NoValue => invalid(
            "the loader returned no value: return ok(type, records) or an array of records",
        ),
        LoaderOutput::NotJson => invalid(
            "the loader's result can't be written as JSON: a cycle, a BigInt, or a toJSON that threw",
        ),
        LoaderOutput::TooDeep => invalid(&format!(
            "the loader's result can't be written as JSON: writing it ran out of stack, so it nests \
             far deeper than the {RESULT_MAX_DEPTH} levels a result may have, or a toJSON recursed \
             without end"
        )),
        LoaderOutput::Returned(text) => {
            let default_ms = run
                .trace
                .sources_as_of_ms()
                .map_or(run.finished_ms, |oldest| oldest.min(run.finished_ms));
            let checked = check(text, run.finished_ms, default_ms);
            checked.map_err(|refused| RunFailure {
                code: RunErrorCode::InvalidOutput,
                summary: refused.summary,
                loader_message: None,
                index: refused.index,
                pointer: (!refused.pointer.is_empty()).then_some(refused.pointer),
            })
        }
    }
}

/// Where the checked records are in the original returned JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultShape {
    BareArray,
    EnvelopeRecords,
}

struct CheckedResult<'a> {
    text: &'a str,
    shape: ResultShape,
    valid: ValidResult,
}

/// The Rust admission verdict, before any further checks on an accepted result.
pub enum ScheduledPreparation {
    Refused(ValidatedScheduledCompletion),
    Admitted(PreparedScheduledResult),
}

/// A result that passed Rust admission, tied to the dispatch that checked it.
pub struct PreparedScheduledResult {
    validation: ScheduledValidation,
    shape: ResultShape,
    result: ScheduledResult,
    refreshed: Option<ValidatedRefresh>,
    page: Option<ResultPage>,
    row_refs: Option<Arc<[RefDigest]>>,
    row_titles: Option<Arc<RowTitles>>,
}

impl PreparedScheduledResult {
    pub fn shape(&self) -> ResultShape {
        self.shape
    }

    /// Completes the original dispatch without looking at the loader output again.
    pub fn seal(self) -> ValidatedScheduledCompletion {
        self.validation
            .seal(self.result, self.refreshed)
            .with_page(self.page)
            .with_row_refs(self.row_refs, self.row_titles)
    }
}

impl ScheduledValidation {
    /// Engine failure still carries this dispatch's seal, but no refreshed descriptor.
    pub fn unavailable(&self, finished_ms: u64) -> ValidatedScheduledCompletion {
        self.seal(
            ScheduledResult {
                finished_unix_ms: finished_ms,
                outcome: RunOutcome::Failed,
                code: Some("loader_unavailable".to_owned()),
                message: Some("the loader engine isn't running".to_owned()),
                records: None,
                errors: None,
                as_of_unix_ms: None,
                text: None,
                retry_secs: None,
            },
            None,
        )
    }

    /// Checks a terminal loader reply once, against the descriptor sealed at dispatch.
    pub fn validate(
        &self,
        registry: &RecordTypeRegistry,
        run: &LoaderRun,
    ) -> ValidatedScheduledCompletion {
        match self.prepare(registry, run) {
            ScheduledPreparation::Refused(completion) => completion,
            ScheduledPreparation::Admitted(prepared) => prepared.seal(),
        }
    }

    /// Checks the exact returned text with the run's trace and finish time. A refusal is already
    /// a completion; an admitted result can be held for further checks before it is sealed.
    pub fn prepare(&self, registry: &RecordTypeRegistry, run: &LoaderRun) -> ScheduledPreparation {
        let failed = |code: &str, message: String| {
            ScheduledPreparation::Refused(self.seal(
                ScheduledResult {
                    finished_unix_ms: run.finished_ms,
                    outcome: RunOutcome::Failed,
                    code: Some(code.to_owned()),
                    message: Some(message),
                    records: None,
                    errors: None,
                    as_of_unix_ms: None,
                    text: None,
                    retry_secs: None,
                },
                None,
            ))
        };
        let descriptor = self.descriptor();
        let CheckedResult { text, shape, valid } =
            match check_scheduled_run(registry, descriptor, self.kind(), run) {
                Ok(checked) => checked,
                Err(error) => return failed(error.code.as_str(), error.summary),
            };
        let outcome = match valid.outcome() {
            ResultOutcome::Complete => RunOutcome::Ok,
            ResultOutcome::Partial => RunOutcome::Partial,
            ResultOutcome::EmptyWithErrors => {
                return failed(
                    "empty_with_errors",
                    empty_with_errors_summary(&valid, &run.trace),
                );
            }
        };
        let as_of_unix_ms = parse_rfc3339_ms(&valid.as_of)
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or(run.finished_ms);
        let topic = match descriptor {
            RunDescriptor::Registry(descriptor) => match descriptor.record_type {
                RecordType::Issue => Some(RefreshedTopic::Issue),
                RecordType::PullRequest => Some(RefreshedTopic::PullRequest),
                _ => None,
            },
            _ => None,
        };
        let count = valid.records.len();
        let page = valid.page.as_ref().and_then(ResultPage::of);
        let row_refs = self
            .kind()
            .and_then(Kind::selection)
            .filter(|setter| {
                setter.sets().is_some()
                    && setter.value() == Some("/ref")
                    && setter.schema().is_some_and(|schema| {
                        registry
                            .schema(RecordType::Issue)
                            .json()
                            .pointer("/properties/ref")
                            .is_some_and(|reference| {
                                canonical_json(schema.json()) == canonical_json(reference)
                            })
                    })
            })
            .map(|_| {
                valid
                    .records
                    .iter()
                    .map(|record| {
                        Sha256::digest(
                            canonical_json(record.get("ref").unwrap_or(&Value::Null)).as_bytes(),
                        )
                        .into()
                    })
                    .collect()
            });
        let title_of = |record: &Value| {
            let title = record.get("title").and_then(Value::as_str);
            event_title(title.unwrap_or_default())
        };
        let row_titles = row_refs.as_ref().map(|refs: &Arc<[RefDigest]>| {
            let titles = valid.records.iter().map(title_of);
            Arc::new(RowTitles::new(refs.iter().copied().zip(titles)))
        });
        let refreshed = topic.map(|topic| ValidatedRefresh {
            titles: valid
                .records
                .iter()
                .take(RefreshedEvent::TITLES_MAX)
                .map(title_of)
                .collect(),
            topic,
            as_of: valid.as_of,
            refs: valid
                .records
                .into_iter()
                .take(RefreshedEvent::REFS_MAX)
                .filter_map(|record| match record {
                    Value::Object(mut record) => record.remove("ref"),
                    _ => None,
                })
                .collect(),
        });
        ScheduledPreparation::Admitted(PreparedScheduledResult {
            validation: self.clone(),
            shape,
            result: ScheduledResult {
                finished_unix_ms: run.finished_ms,
                outcome,
                code: None,
                message: None,
                records: Some(count),
                errors: Some(valid.errors.len()),
                as_of_unix_ms: Some(as_of_unix_ms),
                text: Some(Arc::from(text)),
                retry_secs: valid.retry_secs,
            },
            refreshed,
            page,
            row_refs,
            row_titles,
        })
    }
}

/// The host validator's check (validation pipeline step 1): each record of a bare array, or of an
/// envelope whose `type` is `record_type`, against `schema`, reporting the first record it
/// refuses as the checks after the run report one. What those checks find themselves is left to
/// them, so this returns `Ok` for text over the result caps, nested too deep or not JSON, for
/// an envelope of another type (or none), and for any other JSON value.
pub fn check_result_records(
    schema: &Schema,
    record_type: &str,
    text: &str,
) -> Result<(), InvalidOutput> {
    if text.len() > RESULT_MAX_BYTES || nests_deeper_than(text, RESULT_MAX_DEPTH) {
        return Ok(());
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Ok(());
    };
    validate_records(schema, record_type, &value)
}

/// What the checks of a result's text and records find wrong first, in one line: for a loader
/// that asks before it returns (`ctx.check`). An envelope's other members aren't looked at.
pub fn result_problem(schema: &Schema, record_type: &str, text: &str) -> Option<String> {
    let refused = result_value(text)
        .and_then(|value| {
            validate_records(schema, record_type, &value)?;
            check_page_value(record_type, &value)?;
            check_objects(record_type, &value)
        })
        .err()?;
    Some(match refused.index {
        Some(index) => format!("/records/{index}{}: {}", refused.pointer, refused.summary),
        None => refused.summary,
    })
}

/// That a page's result holds one value, for `ctx.check`: a run finds it after the schema's checks.
fn check_page_value(record_type: &str, value: &Value) -> Result<(), InvalidOutput> {
    if record_type != RecordType::Page.name() {
        return Ok(());
    }
    match value {
        Value::Array(_) => Err(page_array()),
        Value::Object(envelope) => match envelope.get("records") {
            Some(Value::Array(records)) => {
                let errors = envelope.get("errors").and_then(Value::as_array);
                check_page_count(
                    records.len(),
                    errors.is_some_and(|errors| !errors.is_empty()),
                )
            }
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

fn page_array() -> InvalidOutput {
    root(
        "an array alone isn't a page's result, since it could be the value itself: return ok(\"combine/page@1\", value)"
            .to_owned(),
    )
}

/// A page has one value. None at all is left to `empty_with_errors`, when the loader says why.
fn check_page_count(count: usize, errors: bool) -> Result<(), InvalidOutput> {
    if count == 1 || count == 0 && errors {
        return Ok(());
    }
    Err(envelope_violation(at(
        "/records",
        &format!("holds {count} records; a page's result holds exactly one, of any JSON"),
    )))
}

/// The limits of an object result that its schema can't say, for `ctx.check`: a run finds them
/// after the schema's.
fn check_objects(record_type: &str, value: &Value) -> Result<(), InvalidOutput> {
    let records = match value {
        Value::Array(records) => records,
        Value::Object(envelope) => match envelope.get("records") {
            Some(Value::Array(records)) => records,
            _ => return Ok(()),
        },
        _ => return Ok(()),
    };
    if record_type != RecordType::Object.name() {
        return Ok(());
    }
    check_object_count(records.len())?;
    for (index, record) in records.iter().enumerate() {
        check_record_size(index, record)?;
        if let Value::Object(fields) = record {
            check_object(fields).map_err(|violation| record_violation(index, violation))?;
        }
    }
    Ok(())
}

fn check_object_count(count: usize) -> Result<(), InvalidOutput> {
    if count <= OBJECT_RECORDS_MAX {
        return Ok(());
    }
    Err(envelope_violation(at(
        "/records",
        &format!("holds {count} records; an object result holds at most {OBJECT_RECORDS_MAX}"),
    )))
}

fn validate_records(
    schema: &Schema,
    record_type: &str,
    value: &Value,
) -> Result<(), InvalidOutput> {
    let records = match value {
        Value::Array(records) => records,
        Value::Object(envelope)
            if envelope.get("type").and_then(Value::as_str) == Some(record_type) =>
        {
            let Some(Value::Array(records)) = envelope.get("records") else {
                return Ok(());
            };
            records
        }
        _ => return Ok(()),
    };
    for (index, record) in records.iter().enumerate() {
        schema
            .validate(record)
            .map_err(|violation| record_violation(index, violation))?;
    }
    Ok(())
}

/// Reports what an `onLines` run came to, by the stream's rules: `undefined` is no records, an
/// array of at most [`LINES_RECORDS_MAX`] records is checked as a bare-array result is, and
/// anything else is `invalid_output`. A stream appends the records of a valid report and drops
/// the batch's lines otherwise; `run_loader` shows the report.
pub fn finish_lines_run(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    run: &LoaderRun,
) -> RunReport {
    let invalid = |summary: String| {
        RunReport::Failed(RunFailure {
            code: RunErrorCode::InvalidOutput,
            summary,
            loader_message: None,
            index: None,
            pointer: None,
        })
    };
    let count = match &run.output {
        LoaderOutput::NoValue => {
            let none = LoaderRun {
                output: LoaderOutput::Returned("[]".to_owned()),
                ..run.clone()
            };
            return finish_run(registry, descriptor, &none);
        }
        // Over a cap, the result's own refusal says so; under them, the elements are counted
        // without being kept.
        LoaderOutput::Returned(text)
            if text.len() > RESULT_MAX_BYTES || nests_deeper_than(text, RESULT_MAX_DEPTH) =>
        {
            return finish_run(registry, descriptor, run)
        }
        LoaderOutput::Returned(text) => match serde_json::from_str::<ArrayLen>(text) {
            Ok(ArrayLen(count)) => count,
            Err(_) => {
                return invalid(format!(
                    "onLines must return an array of at most {LINES_RECORDS_MAX} records, or \
                     undefined for none"
                ))
            }
        },
        _ => return finish_run(registry, descriptor, run),
    };
    if count > LINES_RECORDS_MAX {
        return invalid(format!(
            "onLines returned {count} records; a batch maps to at most {LINES_RECORDS_MAX}"
        ));
    }
    finish_run(registry, descriptor, run)
}

/// Reports what an `onLines` run of a chart or a table came to. `undefined` is no records, and an
/// array is at most [`UPDATE_RECORDS_MAX`] records and [`UPDATE_RECORDS_MAX_BYTES`] of JSON text,
/// each checked as a result's records are, with two differences: a time chart's points may repeat
/// and change their unit, since the stream leaves those out itself, and a row's key can't be empty.
pub fn finish_update_run(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    run: &LoaderRun,
) -> RunReport {
    let text = match &run.output {
        LoaderOutput::NoValue => return finish_lines_run(registry, descriptor, run),
        LoaderOutput::Returned(text)
            if text.len() <= RESULT_MAX_BYTES && !nests_deeper_than(text, RESULT_MAX_DEPTH) =>
        {
            text
        }
        _ => return finish_run(registry, descriptor, run),
    };
    match check_update(registry, descriptor, text) {
        Ok(records) => RunReport::Valid(ValidResult {
            records,
            page: None,
            as_of: format_rfc3339_ms(run.finished_ms),
            errors: Vec::new(),
            retry_secs: None,
        }),
        Err(refused) => RunReport::Failed(RunFailure {
            code: RunErrorCode::InvalidOutput,
            summary: refused.summary,
            loader_message: None,
            index: refused.index,
            pointer: (!refused.pointer.is_empty()).then_some(refused.pointer),
        }),
    }
}

fn check_update(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    text: &str,
) -> Result<Vec<Value>, InvalidOutput> {
    if let Some(refused) = lone_surrogate(text) {
        return Err(refused);
    }
    let Ok(Value::Array(records)) = serde_json::from_str(text) else {
        return Err(root(format!(
            "onLines must return an array of at most {UPDATE_RECORDS_MAX} records, or undefined \
             for no change"
        )));
    };
    if records.len() > UPDATE_RECORDS_MAX {
        return Err(root(format!(
            "onLines returned {} records; an update holds at most {UPDATE_RECORDS_MAX}",
            records.len()
        )));
    }
    if text.len() > UPDATE_RECORDS_MAX_BYTES {
        return Err(root(format!(
            "onLines returned {} bytes of JSON; an update holds at most {UPDATE_RECORDS_MAX_BYTES}",
            text.len()
        )));
    }
    let mut seen = Seen {
        free_points: descriptor.x_axis == Some(XAxis::Time),
        ..Seen::default()
    };
    for (index, record) in records.iter().enumerate() {
        check_record(registry, descriptor, index, record, &mut seen)?;
        let keyless = descriptor.record_type == RecordType::Row
            && record.get("key").and_then(Value::as_str) == Some("");
        if keyless {
            let empty = at(
                "/key",
                "is empty; a streamed row needs a key to be found again",
            );
            return Err(record_violation(index, empty));
        }
    }
    Ok(records)
}

/// The length of a JSON array, counted without keeping its elements.
struct ArrayLen(usize);

impl<'de> Deserialize<'de> for ArrayLen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ArrayLen, D::Error> {
        struct Count;
        impl<'de> Visitor<'de> for Count {
            type Value = ArrayLen;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ArrayLen, A::Error> {
                let mut count = 0;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(ArrayLen(count))
            }
        }
        deserializer.deserialize_seq(Count)
    }
}

/// The most characters of the first loader error's message an `empty_with_errors` summary keeps.
pub const FIRST_ERROR_CHARS_MAX: usize = 256;
/// The most bytes of it, so the whole summary stays within [`PANEL_ERROR_TEXT_MAX`].
const FIRST_ERROR_BYTES_MAX: usize = 768;

/// The daemon's summary of a run that returned no records and `valid.errors`: the count, then the
/// first error's code and a copy of its message with control and bidirectional formatting
/// characters made spaces, whitespace collapsed, and cut to [`FIRST_ERROR_CHARS_MAX`] characters
/// (and 768 bytes) with `…`. The message is the loader's text, untrusted, shown as plain text. The
/// error's `source` never appears. When the host refused one of the run's CLI calls as not
/// approved ([`Trace::refused_not_approved`], kept even past the trace's caps), a
/// `source_failed` first error (the code a loader reports a refused call with) is given the
/// daemon's [`NOT_APPROVED`] text instead of its own, so no loader-chosen label appears, as the
/// trace shows such a call only as `not approved`. The whole is at most [`PANEL_ERROR_TEXT_MAX`]
/// bytes.
pub fn empty_with_errors_summary(valid: &ValidResult, trace: &Trace) -> String {
    let count = valid.errors.len();
    let mut summary = format!(
        "the loader returned no records and {count} {}",
        if count == 1 { "error" } else { "errors" }
    );
    if let Some(first) = valid.errors.first() {
        let code = plain_text(first.get("code").and_then(Value::as_str).unwrap_or(""), 64);
        let refused = trace.refused_not_approved();
        let message = if refused && code == "source_failed" {
            NOT_APPROVED.to_owned()
        } else {
            plain_text(
                first.get("message").and_then(Value::as_str).unwrap_or(""),
                FIRST_ERROR_CHARS_MAX,
            )
        };
        if !code.is_empty() {
            summary.push_str("; the first is ");
            summary.push_str(&code);
            if !message.is_empty() {
                summary.push_str(": ");
                summary.push_str(&message);
            }
        }
    }
    clip_text(&summary, PANEL_ERROR_TEXT_MAX).to_owned()
}

/// `text` as one plain line: control and bidirectional formatting characters made spaces, each
/// run of whitespace one space, both ends trimmed, and cut to `max_chars` characters and
/// [`FIRST_ERROR_BYTES_MAX`] bytes, a cut marked with `…`.
fn plain_text(text: &str, max_chars: usize) -> String {
    const ELLIPSIS: char = '…';
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() || is_bidi(c) { ' ' } else { c })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let fits = |chars: usize, bytes: usize| chars <= max_chars && bytes <= FIRST_ERROR_BYTES_MAX;
    if fits(line.chars().count(), line.len()) {
        return line;
    }
    let mut kept = String::new();
    for (chars, c) in line.chars().enumerate() {
        if !fits(chars + 2, kept.len() + c.len_utf8() + ELLIPSIS.len_utf8()) {
            break;
        }
        kept.push(c);
    }
    let mut kept = kept.trim_end().to_owned();
    kept.push(ELLIPSIS);
    kept
}

/// The bidirectional formatting characters a client turns into spaces before it shows daemon text.
fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn root(summary: String) -> InvalidOutput {
    InvalidOutput {
        index: None,
        pointer: String::new(),
        summary,
    }
}

fn envelope_violation(violation: Violation) -> InvalidOutput {
    let summary = if violation.pointer.is_empty() {
        format!("the result {}", violation.message)
    } else {
        format!("the value at the pointer {}", violation.message)
    };
    InvalidOutput {
        index: None,
        pointer: cut_pointer(&violation.pointer),
        summary,
    }
}

pub(super) fn record_violation(index: usize, violation: Violation) -> InvalidOutput {
    InvalidOutput {
        index: Some(index),
        pointer: cut_pointer(&violation.pointer),
        summary: format!(
            "record {index}: the value at the pointer {}",
            violation.message
        ),
    }
}

fn at(pointer: &str, message: &str) -> Violation {
    Violation::new(pointer, message)
}

/// The longest prefix of `pointer` that ends between segments and is within
/// `POINTER_MAX_BYTES` as a JSON string, counted as `json_len` counts it.
fn cut_pointer(pointer: &str) -> String {
    if json_len(pointer) <= POINTER_MAX_BYTES {
        return pointer.to_owned();
    }
    let mut used = 0;
    let mut end = 0;
    for segment in pointer.split('/').skip(1) {
        used += 1 + json_len(segment);
        if used > POINTER_MAX_BYTES {
            break;
        }
        end += 1 + segment.len();
    }
    pointer[..end].to_owned()
}

/// Whether the text nests objects and arrays deeper than `max`. One pass over the bytes.
fn nests_deeper_than(text: &str, max: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for &byte in text.as_bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > max {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// One segment of the path to a place in JSON text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Index(usize),
    /// The object's key before the place, once one has been read.
    Key(Option<String>),
}

/// The UTF-16 unit of the `\uXXXX` escape at `at`, if one starts there.
fn escaped_unit(bytes: &[u8], at: usize) -> Option<u16> {
    let escape = bytes.get(at..at + 6)?;
    if escape[..2] != *b"\\u" {
        return None;
    }
    let hex = std::str::from_utf8(&escape[2..]).ok()?;
    u16::from_str_radix(hex, 16).ok()
}

/// The path to the first string in `text` that holds a lone UTF-16 surrogate escape, if one
/// does. `JSON.stringify` writes a lone surrogate, such as half an emoji left by `slice`, as
/// `\udXXX`, which no parser into UTF-8 accepts. A lone surrogate in a key gives the path to
/// its object. One pass over the bytes, run only on text that didn't parse; `None` when there is
/// no lone surrogate before the text stops looking like JSON.
fn lone_surrogate_path(text: &str) -> Option<Vec<Segment>> {
    let bytes = text.as_bytes();
    let mut path: Vec<Segment> = Vec::new();
    let mut key_next = false;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let start = at;
                at += 1;
                loop {
                    match *bytes.get(at)? {
                        b'"' => break,
                        b'\\' => match escaped_unit(bytes, at) {
                            Some(0xD800..=0xDBFF)
                                if matches!(escaped_unit(bytes, at + 6), Some(0xDC00..=0xDFFF)) =>
                            {
                                at += 12
                            }
                            Some(0xD800..=0xDFFF) => {
                                if key_next {
                                    path.pop();
                                }
                                return Some(path);
                            }
                            Some(_) => at += 6,
                            None => at += 2,
                        },
                        _ => at += 1,
                    }
                }
                at += 1;
                if key_next {
                    if let Some(Segment::Key(key)) = path.last_mut() {
                        *key = Some(serde_json::from_str(&text[start..at]).ok()?);
                    }
                }
                continue;
            }
            b'[' => path.push(Segment::Index(0)),
            b'{' => {
                path.push(Segment::Key(None));
                key_next = true;
            }
            b']' | b'}' => {
                path.pop()?;
                key_next = false;
            }
            b',' => match path.last_mut()? {
                Segment::Index(index) => *index += 1,
                Segment::Key(_) => key_next = true,
            },
            b':' => key_next = false,
            _ => {}
        }
        at += 1;
    }
    None
}

fn pointer_of(segments: &[Segment]) -> String {
    segments
        .iter()
        .fold(String::new(), |pointer, segment| match segment {
            Segment::Index(index) => child(&pointer, &index.to_string()),
            Segment::Key(Some(key)) => child(&pointer, key),
            Segment::Key(None) => pointer,
        })
}

/// Why text that didn't parse was refused, when the cause is a lone surrogate: the record and
/// pointer it sits at, in the daemon's words.
fn lone_surrogate(text: &str) -> Option<InvalidOutput> {
    const HOLDS: &str = "holds a string with a lone UTF-16 surrogate, as when a string is cut \
                         inside an emoji; JSON text can't carry one";
    let path = lone_surrogate_path(text)?;
    Some(match path.as_slice() {
        [Segment::Index(index), rest @ ..] => {
            record_violation(*index, at(&pointer_of(rest), HOLDS))
        }
        [Segment::Key(Some(key)), Segment::Index(index), rest @ ..] if key == "records" => {
            record_violation(*index, at(&pointer_of(rest), HOLDS))
        }
        whole => envelope_violation(at(&pointer_of(whole), HOLDS)),
    })
}

/// Checks a static result against its declaration and the static error policy. A page's value is
/// never static: only the page's own loader gives it.
pub fn check_result(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    text: &str,
    finished_ms: u64,
) -> Result<ValidResult, InvalidOutput> {
    if descriptor.record_type == RecordType::Page {
        return Err(root(
            "combine/page@1 is only for a plugin panel type that draws its own page".to_owned(),
        ));
    }
    let valid = check_result_as_of(
        registry,
        Declaration::Registry(descriptor),
        text,
        finished_ms,
        finished_ms,
    )?
    .valid;
    if matches!(
        descriptor.record_type,
        RecordType::IssueDetail | RecordType::PullRequestDetail
    ) && valid.outcome() == ResultOutcome::EmptyWithErrors
    {
        return Err(envelope_violation(at(
            "/records",
            "cannot be empty: a static detail result cannot contain errors without a record",
        )));
    }
    Ok(valid)
}

enum Declaration<'a> {
    Registry(&'a Descriptor),
    Own(&'a OwnDescriptor, &'a Schema),
}

fn own_envelope(registry: &RecordTypeRegistry) -> Result<&'static Schema, InvalidOutput> {
    const OWN_TYPE_MAX_BYTES: usize = 75;
    static ENVELOPE: OnceLock<Result<Schema, SchemaError>> = OnceLock::new();
    ENVELOPE
        .get_or_init(|| {
            let mut schema = registry.envelope().json().clone();
            schema["properties"]["type"]["maxLength"] = OWN_TYPE_MAX_BYTES.into();
            Schema::from_value(schema)
        })
        .as_ref()
        .map_err(|_| root("the own record envelope could not be loaded".to_owned()))
}

/// The text of a result as JSON, within the size and depth every result has.
fn result_value(text: &str) -> Result<Value, InvalidOutput> {
    if text.len() > RESULT_MAX_BYTES {
        return Err(root(format!(
            "the result is {} bytes of JSON; the limit is {RESULT_MAX_BYTES}",
            text.len()
        )));
    }
    if nests_deeper_than(text, RESULT_MAX_DEPTH) {
        return Err(root(format!(
            "the result nests deeper than {RESULT_MAX_DEPTH} levels"
        )));
    }
    serde_json::from_str(text).map_err(|_| {
        lone_surrogate(text).unwrap_or_else(|| root("the result isn't valid JSON".to_owned()))
    })
}

/// [`check_result`] with the `as_of` a result gets when the loader names none: `default_ms`,
/// the oldest source fetch or the finish. A loader's own `as_of` is still bounded by
/// `finished_ms`.
fn check_result_as_of<'a>(
    registry: &RecordTypeRegistry,
    declaration: Declaration<'_>,
    text: &'a str,
    finished_ms: u64,
    default_ms: u64,
) -> Result<CheckedResult<'a>, InvalidOutput> {
    let value = result_value(text)?;
    let (declared, paged, paging_key, registry_descriptor) = match declaration {
        Declaration::Registry(descriptor) => (
            descriptor.record_type.name(),
            descriptor.paging.is_some(),
            descriptor.paging.as_ref().map(|paging| paging.key.as_str()),
            Some(descriptor),
        ),
        Declaration::Own(descriptor, schema) => {
            // Keep the isolate's ordering even when the engine hands back unchecked text.
            validate_records(schema, descriptor.name(), &value)?;
            (
                descriptor.name(),
                descriptor.paging().is_some(),
                descriptor.paging().map(|paging| paging.key.as_str()),
                None,
            )
        }
    };

    let is_page = registry_descriptor.is_some_and(|d| d.record_type == RecordType::Page);
    let default_as_of = format_rfc3339_ms(default_ms);
    let (shape, records, page, as_of, errors, retry_secs) = match value {
        Value::Array(_) if is_page => return Err(page_array()),
        Value::Array(records) => {
            if paged {
                return Err(root(
                    "a bare array of records is allowed only without paging: return {type, records, page}"
                        .to_owned(),
                ));
            }
            (
                ResultShape::BareArray,
                records,
                None,
                default_as_of,
                Vec::new(),
                None,
            )
        }
        Value::Object(_) => {
            let schema = if registry_descriptor.is_none() {
                own_envelope(registry)?
            } else {
                registry.envelope()
            };
            schema.validate(&value).map_err(envelope_violation)?;
            let Value::Object(mut envelope) = value else {
                unreachable!("the arm matched an object")
            };
            if envelope.get("type").and_then(Value::as_str) != Some(declared) {
                return Err(envelope_violation(at(
                    "/type",
                    &format!("must be the declared record type, {declared}"),
                )));
            }
            match (paged, envelope.contains_key("page")) {
                (true, false) => {
                    return Err(envelope_violation(at(
                        "/page",
                        "is required: the panel type declares paging",
                    )))
                }
                (false, true) => {
                    return Err(envelope_violation(at(
                        "/page",
                        "isn't allowed: the panel type declares no paging",
                    )))
                }
                _ => {}
            }
            let as_of = match envelope.remove("as_of") {
                Some(Value::String(loaders)) => {
                    let later =
                        parse_rfc3339(&loaders).is_some_and(|at| at.is_later_than(finished_ms));
                    if later {
                        return Err(envelope_violation(at(
                            "/as_of",
                            "is later than the run finished",
                        )));
                    }
                    loaders
                }
                _ => default_as_of,
            };
            let records = match envelope.remove("records") {
                Some(Value::Array(records)) => records,
                _ => Vec::new(),
            };
            let errors = match envelope.remove("errors") {
                Some(Value::Array(errors)) => errors,
                _ => Vec::new(),
            };
            // The schema has checked that it is a whole number in range, also when it is
            // written as 60.0.
            let retry_secs = envelope
                .get("retry_secs")
                .and_then(Value::as_f64)
                .map(|secs| secs as u32);
            (
                ResultShape::EnvelopeRecords,
                records,
                envelope.remove("page"),
                as_of,
                errors,
                retry_secs,
            )
        }
        _ => {
            return Err(root(
                "the result must be an envelope object or an array of records".to_owned(),
            ))
        }
    };

    let record_type = registry_descriptor.map(|descriptor| descriptor.record_type);
    if record_type.is_none_or(RecordType::is_table) && records.len() > TABLE_RECORDS_MAX {
        return Err(envelope_violation(at(
            "/records",
            &format!(
                "holds {} records; a table result holds at most {TABLE_RECORDS_MAX}",
                records.len()
            ),
        )));
    }

    if record_type == Some(RecordType::Series) && records.len() > SERIES_POINTS_MAX {
        return Err(envelope_violation(at(
            "/records",
            &format!(
                "holds {} points; a series result holds at most {SERIES_POINTS_MAX}",
                records.len()
            ),
        )));
    }

    match record_type {
        Some(RecordType::IssueDetail | RecordType::PullRequestDetail) if records.len() > 1 => {
            return Err(envelope_violation(at(
                "/records",
                &format!(
                    "holds {} records; a detail result holds at most one record",
                    records.len()
                ),
            )));
        }
        Some(RecordType::Diff) if records.len() > DIFF_RECORDS_MAX => {
            return Err(envelope_violation(at(
                "/records",
                &format!(
                    "holds {} records; a diff result holds at most {DIFF_RECORDS_MAX}",
                    records.len()
                ),
            )));
        }
        Some(RecordType::Object) => check_object_count(records.len())?,
        Some(RecordType::Page) => check_page_count(records.len(), !errors.is_empty())?,
        _ => {}
    }

    match registry_descriptor {
        // The value is any JSON, within the result's own limits.
        Some(_) if is_page => {}
        Some(descriptor) => {
            let mut seen = Seen::default();
            for (index, record) in records.iter().enumerate() {
                check_record(registry, descriptor, index, record, &mut seen)?;
            }
        }
        None => {
            for (index, record) in records.iter().enumerate() {
                check_record_size(index, record)?;
            }
        }
    }
    if let Some(key) = paging_key {
        check_paging_keys(key, &records)?;
    }
    Ok(CheckedResult {
        text,
        shape,
        valid: ValidResult {
            records,
            page,
            as_of,
            errors,
            retry_secs,
        },
    })
}

/// What earlier records of the same result already used.
#[derive(Default)]
struct Seen {
    keys: HashSet<String>,
    refs: HashSet<[String; 4]>,
    units: HashMap<String, Option<String>>,
    points: HashSet<(String, String)>,
    /// Points may repeat one another and change a series' unit.
    free_points: bool,
}

fn check_record_size(index: usize, record: &Value) -> Result<(), InvalidOutput> {
    check_record_size_at(index, record, RECORD_MAX_BYTES, "")
}

fn check_record_size_at(
    index: usize,
    record: &Value,
    max_bytes: usize,
    pointer: &str,
) -> Result<(), InvalidOutput> {
    let size = serde_json::to_string(record).map_or(0, |text| text.len());
    if size > max_bytes {
        return Err(InvalidOutput {
            index: Some(index),
            pointer: pointer.to_owned(),
            summary: format!(
                "record {index} is {size} bytes of JSON; a record holds at most {max_bytes}"
            ),
        });
    }
    Ok(())
}

fn check_record(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    index: usize,
    record: &Value,
    seen: &mut Seen,
) -> Result<(), InvalidOutput> {
    let record_type = descriptor.record_type;
    let max_bytes = record_type
        .record_max_bytes_override()
        .unwrap_or(RECORD_MAX_BYTES);
    check_record_size_at(index, record, max_bytes, "")?;
    registry
        .schema(record_type)
        .validate(record)
        .map_err(|violation| record_violation(index, violation))?;
    let Some(fields) = record.as_object() else {
        return Ok(());
    };
    let fail = |violation: Violation| record_violation(index, violation);

    if record_type.has_links() {
        check_links(fields).map_err(fail)?;
    }
    if let Some(ext) = fields.get("ext") {
        check_ext(descriptor, ext).map_err(fail)?;
    }
    match record_type {
        RecordType::IssueDetail => check_detail(descriptor, index, fields, "issue")?,
        RecordType::PullRequestDetail => check_detail(descriptor, index, fields, "pull_request")?,
        RecordType::Object => check_object(fields).map_err(fail)?,
        _ => {}
    }
    if record_type == RecordType::Row {
        check_cells(descriptor, fields).map_err(fail)?;
    }
    if record_type == RecordType::Series {
        check_series(descriptor, fields, seen).map_err(fail)?;
    }
    if record_type == RecordType::Row {
        let key = fields.get("key").and_then(Value::as_str).unwrap_or("");
        if !seen.keys.insert(key.to_owned()) {
            return Err(fail(at("/key", "repeats the key of an earlier record")));
        }
    }
    if record_type.has_ref() {
        let part = |name: &str| {
            fields
                .get("ref")
                .and_then(|reference| reference.get(name))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let reference = [part("backend"), part("site"), part("scope"), part("id")];
        if !seen.refs.insert(reference) {
            return Err(fail(at("/ref", "repeats the ref of an earlier record")));
        }
    }
    Ok(())
}

fn check_detail(
    descriptor: &Descriptor,
    index: usize,
    fields: &Map<String, Value>,
    list_field: &str,
) -> Result<(), InvalidOutput> {
    let Some(record @ Value::Object(list)) = fields.get(list_field) else {
        return Ok(()); // The schema requires the embedded list record.
    };
    let base = child("", list_field);
    check_record_size_at(index, record, RECORD_MAX_BYTES, &base)?;
    let nested = |mut violation: Violation| {
        violation.pointer.insert_str(0, &base);
        record_violation(index, violation)
    };
    check_links(list).map_err(nested)?;
    if let Some(ext) = list.get("ext") {
        check_ext(descriptor, ext).map_err(nested)?;
    }
    if fields.contains_key("comments_total") && fields.contains_key("comments_coverage") {
        return Err(record_violation(
            index,
            at("/comments_coverage", "must be absent beside comments_total"),
        ));
    }
    if let (Some(total), Some(comments)) = (
        fields.get("comments_total").and_then(Value::as_f64),
        fields.get("comments").and_then(Value::as_array),
    ) {
        if total <= comments.len() as f64 {
            return Err(record_violation(
                index,
                at(
                    "/comments_total",
                    "must exceed the number of returned comments",
                ),
            ));
        }
    }
    Ok(())
}

fn check_links(fields: &Map<String, Value>) -> Result<(), Violation> {
    let Some(Value::Array(links)) = fields.get("links") else {
        return Ok(());
    };
    for (j, link) in links.iter().enumerate() {
        let base = child("/links", &j.to_string());
        let has_ref = link.get("ref").is_some();
        let kind = link.get("type").and_then(Value::as_str);
        if !has_ref && link.get("url").is_none() {
            return Err(at(&base, "needs ref or url"));
        }
        if has_ref && kind.is_none() {
            return Err(at(&child(&base, "type"), "is required on a link with ref"));
        }
        if let Some(state) = link.get("state").and_then(Value::as_str) {
            let Some(kind) = kind.filter(|_| has_ref) else {
                return Err(at(
                    &child(&base, "state"),
                    "is allowed only on a link with type and ref",
                ));
            };
            let states: &[&str] = match kind {
                "issue" => &ISSUE_STATES,
                "pull_request" => &PULL_REQUEST_STATES,
                _ => &CHECK_STATES,
            };
            if !states.contains(&state) {
                return Err(at(
                    &child(&base, "state"),
                    &format!("must be a state of the link's type: {}", states.join(", ")),
                ));
            }
        }
    }
    Ok(())
}

fn check_ext(descriptor: &Descriptor, ext: &Value) -> Result<(), Violation> {
    let Some(plugin) = descriptor.plugin.as_deref() else {
        return Err(at("/ext", "isn't allowed: no producing plugin is named"));
    };
    if let Some(map) = ext.as_object() {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        if let Some(key) = keys.into_iter().find(|key| key.as_str() != plugin) {
            return Err(at(&child("/ext", key), "isn't the producing plugin's key"));
        }
    }
    let size = serde_json::to_string(ext).map_or(0, |text| text.len());
    if size > EXT_MAX_BYTES {
        return Err(at(
            "/ext",
            &format!("is {size} bytes of JSON; the limit is {EXT_MAX_BYTES}"),
        ));
    }
    Ok(())
}

fn check_cells(descriptor: &Descriptor, fields: &Map<String, Value>) -> Result<(), Violation> {
    let Some(Value::Object(cells)) = fields.get("cells") else {
        return Ok(());
    };
    if cells.len() > CELLS_MAX {
        return Err(at(
            "/cells",
            &format!("holds {} entries; the limit is {CELLS_MAX}", cells.len()),
        ));
    }
    let mut keys: Vec<&String> = cells.keys().collect();
    keys.sort();
    for key in keys {
        let pointer = child("/cells", key);
        let Some(column) = descriptor.columns.iter().find(|column| column.id == *key) else {
            return Err(at(&pointer, "isn't a declared column"));
        };
        let misfit = || {
            at(
                &pointer,
                &format!(
                    "doesn't fit its column's type, {}",
                    column.column_type.as_str()
                ),
            )
        };
        let value = &cells[key];
        match value {
            Value::Object(_) => return Err(misfit()),
            Value::Array(tags) => {
                if column.column_type != ColumnType::Tags {
                    return Err(misfit());
                }
                if tags.len() > TAGS_MAX {
                    return Err(at(
                        &pointer,
                        &format!("holds {} tags; the limit is {TAGS_MAX}", tags.len()),
                    ));
                }
                for (t, tag) in tags.iter().enumerate() {
                    let tag_pointer = child(&pointer, &t.to_string());
                    let Some(text) = tag.as_str() else {
                        return Err(at(&tag_pointer, "must be a string"));
                    };
                    let length = json_len(text);
                    if length > TAG_MAX_BYTES {
                        return Err(at(
                            &tag_pointer,
                            &format!(
                                "is {length} bytes of JSON text; the limit is {TAG_MAX_BYTES}"
                            ),
                        ));
                    }
                }
            }
            Value::Null => {}
            scalar => {
                let fits = match column.column_type {
                    ColumnType::Text => true,
                    ColumnType::Number => scalar.is_number(),
                    ColumnType::Time => scalar
                        .as_str()
                        .is_some_and(|s| parse_rfc3339_ms(s).is_some()),
                    ColumnType::Url => scalar.as_str().is_some_and(valid_url),
                    ColumnType::State | ColumnType::User => scalar.is_string(),
                    ColumnType::Tags => false,
                };
                if !fits {
                    return Err(misfit());
                }
                if let Some(text) = scalar.as_str() {
                    let length = json_len(text);
                    if length > CELL_TEXT_MAX_BYTES {
                        return Err(at(
                            &pointer,
                            &format!(
                                "is {length} bytes of JSON text; the limit is {CELL_TEXT_MAX_BYTES}"
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// What the schema subset, which has no recursion, can't say about an object's values: how deep
/// each nests and how long its strings are.
fn check_object(record: &Map<String, Value>) -> Result<(), Violation> {
    let Some(Value::Array(fields)) = record.get("fields") else {
        return Ok(());
    };
    for (index, field) in fields.iter().enumerate() {
        let Some(value) = field.get("value") else {
            continue;
        };
        let pointer = format!("/fields/{index}/value");
        if levels(value) > OBJECT_VALUE_MAX_DEPTH {
            return Err(at(
                &pointer,
                &format!("nests deeper than {OBJECT_VALUE_MAX_DEPTH} levels"),
            ));
        }
        check_object_text(value, &pointer)?;
    }
    Ok(())
}

/// How many lists and objects `value` nests: none for a text or a number, one for a flat list.
fn levels(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(levels).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(levels).max().unwrap_or(0),
        _ => 0,
    }
}

fn check_object_text(value: &Value, pointer: &str) -> Result<(), Violation> {
    match value {
        Value::String(text) => match json_len(text) {
            length if length > OBJECT_TEXT_MAX_BYTES => Err(at(
                pointer,
                &format!("is {length} bytes of JSON text; the limit is {OBJECT_TEXT_MAX_BYTES}"),
            )),
            _ => Ok(()),
        },
        Value::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(index, item)| check_object_text(item, &format!("{pointer}/{index}"))),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            keys.into_iter().try_for_each(|key| {
                let length = json_len(key);
                if length > OBJECT_TEXT_MAX_BYTES {
                    // At what holds it: a pointer has no room for a name this long.
                    return Err(at(
                        pointer,
                        &format!(
                            "holds a name of {length} bytes of JSON text; the limit is \
                             {OBJECT_TEXT_MAX_BYTES}"
                        ),
                    ));
                }
                check_object_text(&map[key], &child(pointer, key))
            })
        }
        _ => Ok(()),
    }
}

fn check_series(
    descriptor: &Descriptor,
    fields: &Map<String, Value>,
    seen: &mut Seen,
) -> Result<(), Violation> {
    let x = fields.get("x").and_then(Value::as_str).unwrap_or("");
    if descriptor.x_axis == Some(XAxis::Time) && parse_rfc3339_ms(x).is_none() {
        return Err(at("/x", "must be an RFC 3339 time: x_axis is time"));
    }
    if seen.free_points {
        return Ok(());
    }
    let series = fields.get("series").and_then(Value::as_str).unwrap_or("");
    let unit = fields
        .get("unit")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match seen.units.get(series) {
        Some(first) if *first != unit => {
            return Err(at(
                "/unit",
                "differs from an earlier point of the same series",
            ));
        }
        Some(_) => {}
        None => {
            seen.units.insert(series.to_owned(), unit);
        }
    }
    if !seen.points.insert((series.to_owned(), x.to_owned())) {
        return Err(at("/x", "repeats the series and x of an earlier point"));
    }
    Ok(())
}
