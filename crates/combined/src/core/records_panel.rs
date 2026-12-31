//! The records file of a records panel: `records.json`, `{"descriptor":…,"result":…}`. A static
//! panel drawn by the `records` renderer holds a loader result and the descriptor to draw it by,
//! checked as a loader's result is. Pure.

use combine_protocol::{PanelError, ResultColumn, ResultDescriptor, ResultJson};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::panel_file::{clip_text, PANEL_ERROR_TEXT_MAX};
use super::records::{
    check_result, ColumnSpec, ColumnType, Descriptor, DescriptorSpec, InvalidOutput, RecordType,
    RecordTypeRegistry, RunDescriptor, XAxis,
};

/// The latest `as_of` a records panel's result may name, 9999-12-31T23:59:59.999Z: a records panel
/// has no run, so nothing bounds its `as_of` but the calendar.
pub const RECORDS_PANEL_AS_OF_BOUND_MS: u64 = 253_402_300_799_999;

/// The `descriptor` of a records file as written: `columns`, `x_axis` and `y_axis` may be left out or
/// `null` where they don't apply, and there are no other keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescriptorIn {
    record_type: String,
    columns: Option<Vec<ColumnIn>>,
    x_axis: Option<String>,
    y_axis: Option<YAxisIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct YAxisIn {
    min: f64,
    max: f64,
}

#[derive(Deserialize)]
struct ColumnIn {
    id: String,
    label: String,
    #[serde(rename = "type")]
    column_type: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordsFileIn<'a> {
    descriptor: DescriptorIn,
    #[serde(borrow)]
    result: &'a RawValue,
}

#[derive(Serialize)]
struct RecordsFileOut<'a> {
    descriptor: &'a ResultDescriptor,
    result: &'a RawValue,
}

#[derive(Deserialize)]
struct RecordsParts {
    descriptor: PartsDescriptor,
    result: ResultJson,
}

/// The descriptor of a file already checked, read as [`DescriptorIn`] reads it.
#[derive(Deserialize)]
struct PartsDescriptor {
    record_type: String,
    columns: Option<Vec<ResultColumn>>,
    x_axis: Option<combine_protocol::XAxis>,
    y_axis: Option<Box<combine_protocol::YAxis>>,
}

/// The wire form of a checked descriptor: the columns of a row result, the x axis of a series
/// result, `null` otherwise, and the declared range of its value axis if there is one.
pub(super) fn run_result_descriptor(descriptor: &RunDescriptor) -> ResultDescriptor {
    match descriptor {
        RunDescriptor::Registry(descriptor) => result_descriptor(descriptor),
        RunDescriptor::Own(descriptor) => ResultDescriptor {
            record_type: descriptor.name().to_owned(),
            columns: None,
            x_axis: None,
            y_axis: None,
        },
    }
}

pub fn result_descriptor(descriptor: &Descriptor) -> ResultDescriptor {
    ResultDescriptor {
        record_type: descriptor.record_type.name().to_owned(),
        columns: (descriptor.record_type == RecordType::Row).then(|| {
            descriptor
                .columns
                .iter()
                .map(|column| ResultColumn {
                    id: column.id.clone(),
                    label: column.label.clone(),
                    kind: column_kind(column.column_type),
                    highlight: column.highlight,
                })
                .collect()
        }),
        x_axis: descriptor.x_axis.map(|axis| match axis {
            XAxis::Time => combine_protocol::XAxis::Time,
            XAxis::Category => combine_protocol::XAxis::Category,
        }),
        y_axis: descriptor.y_axis.clone().map(Box::new),
    }
}

fn column_kind(column_type: ColumnType) -> combine_protocol::ColumnKind {
    use combine_protocol::ColumnKind;
    match column_type {
        ColumnType::Text => ColumnKind::Text,
        ColumnType::Number => ColumnKind::Number,
        ColumnType::Time => ColumnKind::Time,
        ColumnType::Url => ColumnKind::Url,
        ColumnType::State => ColumnKind::State,
        ColumnType::User => ColumnKind::User,
        ColumnType::Tags => ColumnKind::Tags,
    }
}

/// The text of a records file for `descriptor` and the loader-shaped `records_text`, once the
/// text passes the checks a loader's result does.
pub fn records_file(
    registry: &RecordTypeRegistry,
    descriptor: &Descriptor,
    records_text: &str,
) -> Result<String, InvalidOutput> {
    check_result(
        registry,
        descriptor,
        records_text,
        RECORDS_PANEL_AS_OF_BOUND_MS,
    )?;
    let raw = RawValue::from_string(records_text.to_owned()).map_err(|_| InvalidOutput {
        index: None,
        pointer: String::new(),
        summary: "the result isn't valid JSON".to_owned(),
    })?;
    let wire = result_descriptor(descriptor);
    serde_json::to_string(&RecordsFileOut {
        descriptor: &wire,
        result: &raw,
    })
    .map_err(|_| InvalidOutput {
        index: None,
        pointer: String::new(),
        summary: "the records file can't be written as JSON".to_owned(),
    })
}

fn refused(message: String) -> PanelError {
    PanelError {
        code: "invalid_output".to_owned(),
        message: clip_text(&message, PANEL_ERROR_TEXT_MAX).to_owned(),
        line: None,
        column: None,
        snippet: None,
    }
}

/// Why a result was refused, in one line: the record and pointer first, then the summary.
fn describe(refusal: &InvalidOutput) -> String {
    let summary = match refusal.index {
        Some(index) => refusal
            .summary
            .strip_prefix(&format!("record {index}: "))
            .unwrap_or(&refusal.summary),
        None => &refusal.summary,
    };
    match (refusal.index, refusal.pointer.is_empty()) {
        (Some(index), false) => format!("record {index} at {}: {summary}", refusal.pointer),
        (Some(index), true) => format!("record {index}: {summary}"),
        (None, false) => format!("{}: {summary}", refusal.pointer),
        (None, true) => summary.to_owned(),
    }
}

/// Checks the text of a records file: its shape, then its descriptor as a panel type's is checked
/// (with no paging and no plugin), then its result against that descriptor. It returns the
/// descriptor as the wire carries it and the result's JSON text. Text that fails, including an
/// empty one, is an `invalid_output` panel error of at most [`PANEL_ERROR_TEXT_MAX`] bytes.
pub fn check_records_file<'a>(
    registry: &RecordTypeRegistry,
    text: &'a str,
) -> Result<(ResultDescriptor, &'a str), PanelError> {
    let file: RecordsFileIn<'a> = serde_json::from_str(text).map_err(|error| {
        refused(if text.trim().is_empty() {
            "records.json is empty: it holds {descriptor, result}".to_owned()
        } else {
            format!("records.json isn't {{descriptor, result}}: {error}")
        })
    })?;
    let columns: Option<Vec<ColumnSpec<'_>>> = file.descriptor.columns.as_ref().map(|columns| {
        columns
            .iter()
            .map(|column| ColumnSpec {
                id: &column.id,
                label: &column.label,
                column_type: &column.column_type,
                // Records that never change have no change to mark.
                highlight: false,
            })
            .collect()
    });
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: &file.descriptor.record_type,
        paging: None,
        columns,
        x_axis: file.descriptor.x_axis.as_deref(),
        y_axis: file.descriptor.y_axis.map(|range| (range.min, range.max)),
        plugin: None,
    })
    .map_err(|refusal| refused(format!("descriptor: {}", refusal.records_message())))?;
    let result = file.result.get();
    check_result(registry, &descriptor, result, RECORDS_PANEL_AS_OF_BOUND_MS)
        .map_err(|refusal| refused(describe(&refusal)))?;
    Ok((result_descriptor(&descriptor), result))
}

/// The descriptor and result of a records file already checked, for the `panel` reply. It is
/// `None` for text that doesn't hold both.
pub fn records_parts(text: &str) -> Option<(ResultDescriptor, ResultJson)> {
    let mut parts: RecordsParts = serde_json::from_str(text).ok()?;
    for column in parts.descriptor.columns.iter_mut().flatten() {
        column.highlight = false;
    }
    let descriptor = ResultDescriptor {
        record_type: parts.descriptor.record_type,
        columns: parts.descriptor.columns,
        x_axis: parts.descriptor.x_axis,
        y_axis: parts.descriptor.y_axis,
    };
    Some((descriptor, parts.result))
}
