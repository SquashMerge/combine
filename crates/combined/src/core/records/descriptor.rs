//! What a panel type declares about its loader's output, checked the way a manifest would be.

use combine_protocol::YAxis;
use sha2::{Digest, Sha256};

use super::registry::RecordType;
use crate::model::{json_len, ContentHash};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagingMode {
    Append,
    Snapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paging {
    pub mode: PagingMode,
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Text,
    Number,
    Time,
    Url,
    State,
    User,
    Tags,
}

impl ColumnType {
    pub fn as_str(self) -> &'static str {
        match self {
            ColumnType::Text => "text",
            ColumnType::Number => "number",
            ColumnType::Time => "time",
            ColumnType::Url => "url",
            ColumnType::State => "state",
            ColumnType::User => "user",
            ColumnType::Tags => "tags",
        }
    }

    fn parse(text: &str) -> Option<ColumnType> {
        [
            ColumnType::Text,
            ColumnType::Number,
            ColumnType::Time,
            ColumnType::Url,
            ColumnType::State,
            ColumnType::User,
            ColumnType::Tags,
        ]
        .into_iter()
        .find(|column_type| column_type.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub id: String,
    pub label: String,
    pub column_type: ColumnType,
    pub highlight: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XAxis {
    Time,
    Category,
}

/// A checked declaration: the record type, and the paging, columns, axes and producing
/// plugin that go with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub record_type: RecordType,
    pub paging: Option<Paging>,
    pub columns: Vec<Column>,
    pub x_axis: Option<XAxis>,
    pub y_axis: Option<YAxis>,
    pub plugin: Option<String>,
}

/// A scheduled loader's checked descriptor. Static files, MCP and `onLines` use only
/// the registry descriptor; a kind's own type can be admitted only through resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunDescriptor {
    Registry(Descriptor),
    Own(OwnDescriptor),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnDescriptor {
    name: String,
    paging: Option<Paging>,
}

impl RunDescriptor {
    pub(crate) fn own(name: String, paging: Option<Paging>) -> Self {
        Self::Own(OwnDescriptor { name, paging })
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Registry(descriptor) => descriptor.record_type.name(),
            Self::Own(descriptor) => descriptor.name(),
        }
    }

    pub fn is_table(&self) -> bool {
        match self {
            Self::Registry(descriptor) => descriptor.record_type.is_table(),
            Self::Own(_) => true,
        }
    }

    pub fn hash(&self) -> String {
        match self {
            Self::Registry(descriptor) => descriptor_hash(descriptor),
            Self::Own(descriptor) => ContentHash(
                Sha256::digest(descriptor_json("null", descriptor.name(), "null", None)).into(),
            )
            .to_hex(),
        }
    }
}

impl OwnDescriptor {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn paging(&self) -> Option<&Paging> {
        self.paging.as_ref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnSpec<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub column_type: &'a str,
    pub highlight: bool,
}

/// A declaration as written, before it is checked.
#[derive(Debug, Clone, PartialEq)]
pub struct DescriptorSpec<'a> {
    pub record_type: &'a str,
    pub paging: Option<(&'a str, &'a str)>,
    pub columns: Option<Vec<ColumnSpec<'a>>>,
    pub x_axis: Option<&'a str>,
    /// The `min` and `max` of `y_axis`.
    pub y_axis: Option<(f64, f64)>,
    pub plugin: Option<&'a str>,
}

/// The first rule a declaration breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorRefusal {
    UnknownType,
    ColumnsMissing,
    ColumnsNotRow,
    ColumnCount(usize),
    ColumnId,
    ColumnIdTaken,
    ColumnLabel,
    ColumnType,
    XAxisMissing,
    XAxisNotSeries,
    XAxisValue,
    YAxisNotSeries,
    YAxisValue,
    PagingNotAllowed,
    PagingNotAllowedFor(RecordType),
    PagingMode,
    PagingKey,
    Plugin,
}

/// The record types that records can be handed over as.
const RECORD_TYPES: &str = "combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1";

impl DescriptorRefusal {
    /// The message where no loader runs, so that nothing can be a page's value.
    pub fn records_message(&self) -> String {
        match self {
            DescriptorRefusal::UnknownType => {
                format!("type must be one of {RECORD_TYPES} and combine/object@1")
            }
            other => other.message(),
        }
    }

    pub fn message(&self) -> String {
        match self {
            DescriptorRefusal::UnknownType => {
                format!("type must be one of {RECORD_TYPES}, combine/object@1 and combine/page@1")
            }
            DescriptorRefusal::ColumnsMissing => {
                "combine/row@1 needs columns: 1 to 32 of {id, label, type}".to_owned()
            }
            DescriptorRefusal::ColumnsNotRow => "columns are only for combine/row@1".to_owned(),
            DescriptorRefusal::ColumnCount(count) => {
                format!("columns holds {count} entries; combine/row@1 takes 1 to 32")
            }
            DescriptorRefusal::ColumnId => {
                "a column id is 1 to 64 bytes of a-z, 0-9 and _, starting with a letter".to_owned()
            }
            DescriptorRefusal::ColumnIdTaken => "two columns share an id".to_owned(),
            DescriptorRefusal::ColumnLabel => "a column label is 1 to 512 bytes".to_owned(),
            DescriptorRefusal::ColumnType => {
                "a column type is text, number, time, url, state, user or tags".to_owned()
            }
            DescriptorRefusal::XAxisMissing => {
                "combine/series@1 needs x_axis: time or category".to_owned()
            }
            DescriptorRefusal::XAxisNotSeries => "x_axis is only for combine/series@1".to_owned(),
            DescriptorRefusal::XAxisValue => "x_axis is time or category".to_owned(),
            DescriptorRefusal::YAxisNotSeries => "y_axis is only for combine/series@1".to_owned(),
            DescriptorRefusal::YAxisValue => Y_AXIS_RULE.to_owned(),
            DescriptorRefusal::PagingNotAllowed => {
                "combine/log@1 and combine/series@1 take no paging".to_owned()
            }
            DescriptorRefusal::PagingNotAllowedFor(record_type) => {
                format!("{} takes no paging", record_type.name())
            }
            DescriptorRefusal::PagingMode => "paging mode is append or snapshot".to_owned(),
            DescriptorRefusal::PagingKey => "paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1".to_owned(),
            DescriptorRefusal::Plugin => {
                "plugin is 1 to 64 bytes of a-z, 0-9, _, . and -".to_owned()
            }
        }
    }
}

/// Also in the `combine` CLI's manifest check, which gives the same message.
const Y_AXIS_RULE: &str =
    "y_axis is {min, max}: two numbers from -1e15 to 1e15, min below max and not almost the same";
const COLUMNS_MAX: usize = 32;
const COLUMN_LABEL_MAX_BYTES: usize = 512;
const PLUGIN_MAX_BYTES: usize = 64;

impl Descriptor {
    /// The descriptor of a panel that fills a kind: the kind's record type and paging as they
    /// are. A kind declares no columns or axes.
    pub fn of_kind(
        record_type: RecordType,
        paging: Option<Paging>,
        plugin: Option<&str>,
    ) -> Descriptor {
        Descriptor {
            record_type,
            paging,
            columns: Vec::new(),
            x_axis: None,
            y_axis: None,
            plugin: plugin.map(str::to_owned),
        }
    }

    /// Checks a declaration, in the order the refusals are listed.
    pub fn check(spec: &DescriptorSpec<'_>) -> Result<Descriptor, DescriptorRefusal> {
        let record_type =
            RecordType::from_name(spec.record_type).ok_or(DescriptorRefusal::UnknownType)?;
        let columns = check_columns(record_type, spec.columns.as_deref())?;
        let x_axis = check_x_axis(record_type, spec.x_axis)?;
        let y_axis = check_y_axis(record_type, spec.y_axis)?;
        let paging = check_paging(record_type, spec.paging)?;
        let plugin = match spec.plugin {
            None => None,
            Some(name) if valid_plugin(name) => Some(name.to_owned()),
            Some(_) => return Err(DescriptorRefusal::Plugin),
        };
        Ok(Descriptor {
            record_type,
            paging,
            columns,
            x_axis,
            y_axis,
            plugin,
        })
    }
}

fn json_text(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The descriptor's view inputs as compact JSON, keys in byte order:
/// `{"columns":[{"id":…,"label":…,"type":…}]|null,"record_type":…,"x_axis":…|null}`. The columns
/// are `null` unless the record type is `combine/row@1`, the x axis unless it is
/// `combine/series@1`; the paging and the plugin are not part of it. A declared range of the
/// value axis follows as `"y_axis":{"max":…,"min":…}`; without one there is no such key, so a
/// descriptor that declares none keeps the hash it had before there were any. A column whose
/// changes are marked starts with `"highlight":true`; any other has no such key.
pub fn descriptor_canonical(descriptor: &Descriptor) -> String {
    let columns = if descriptor.record_type == RecordType::Row {
        let entries: Vec<String> = descriptor
            .columns
            .iter()
            .map(|column| {
                let highlight = if column.highlight {
                    "\"highlight\":true,"
                } else {
                    ""
                };
                format!(
                    "{{{highlight}\"id\":{},\"label\":{},\"type\":{}}}",
                    json_text(&column.id),
                    json_text(&column.label),
                    json_text(column.column_type.as_str())
                )
            })
            .collect();
        format!("[{}]", entries.join(","))
    } else {
        "null".to_owned()
    };
    let x_axis = match descriptor.x_axis {
        Some(XAxis::Time) => "\"time\"",
        Some(XAxis::Category) => "\"category\"",
        None => "null",
    };
    descriptor_json(
        &columns,
        descriptor.record_type.name(),
        x_axis,
        descriptor.y_axis.as_ref(),
    )
}

fn descriptor_json(columns: &str, name: &str, x_axis: &str, y_axis: Option<&YAxis>) -> String {
    let y_axis = y_axis.map_or_else(String::new, |range| {
        format!(
            ",\"y_axis\":{{\"max\":{},\"min\":{}}}",
            range.max(),
            range.min()
        )
    });
    format!(
        "{{\"columns\":{columns},\"record_type\":{},\"x_axis\":{x_axis}{y_axis}}}",
        json_text(name)
    )
}

/// The lowercase hex SHA-256 of [`descriptor_canonical`].
pub fn descriptor_hash(descriptor: &Descriptor) -> String {
    ContentHash(Sha256::digest(descriptor_canonical(descriptor).as_bytes()).into()).to_hex()
}

fn check_columns(
    record_type: RecordType,
    specs: Option<&[ColumnSpec<'_>]>,
) -> Result<Vec<Column>, DescriptorRefusal> {
    let is_row = record_type == RecordType::Row;
    let specs = match (is_row, specs) {
        (true, None) => return Err(DescriptorRefusal::ColumnsMissing),
        (false, Some(_)) => return Err(DescriptorRefusal::ColumnsNotRow),
        (false, None) => return Ok(Vec::new()),
        (true, Some(specs)) => specs,
    };
    if specs.is_empty() || specs.len() > COLUMNS_MAX {
        return Err(DescriptorRefusal::ColumnCount(specs.len()));
    }
    let mut columns: Vec<Column> = Vec::with_capacity(specs.len());
    for spec in specs {
        if !valid_column_id(spec.id) {
            return Err(DescriptorRefusal::ColumnId);
        }
        if columns.iter().any(|column| column.id == spec.id) {
            return Err(DescriptorRefusal::ColumnIdTaken);
        }
        let label_len = json_len(spec.label);
        if label_len == 0 || label_len > COLUMN_LABEL_MAX_BYTES {
            return Err(DescriptorRefusal::ColumnLabel);
        }
        let column_type =
            ColumnType::parse(spec.column_type).ok_or(DescriptorRefusal::ColumnType)?;
        columns.push(Column {
            id: spec.id.to_owned(),
            label: spec.label.to_owned(),
            column_type,
            highlight: spec.highlight,
        });
    }
    Ok(columns)
}

fn check_x_axis(
    record_type: RecordType,
    x_axis: Option<&str>,
) -> Result<Option<XAxis>, DescriptorRefusal> {
    match (record_type == RecordType::Series, x_axis) {
        (true, None) => Err(DescriptorRefusal::XAxisMissing),
        (false, Some(_)) => Err(DescriptorRefusal::XAxisNotSeries),
        (false, None) => Ok(None),
        (true, Some("time")) => Ok(Some(XAxis::Time)),
        (true, Some("category")) => Ok(Some(XAxis::Category)),
        (true, Some(_)) => Err(DescriptorRefusal::XAxisValue),
    }
}

fn check_y_axis(
    record_type: RecordType,
    y_axis: Option<(f64, f64)>,
) -> Result<Option<YAxis>, DescriptorRefusal> {
    let Some((min, max)) = y_axis else {
        return Ok(None);
    };
    if record_type != RecordType::Series {
        return Err(DescriptorRefusal::YAxisNotSeries);
    }
    YAxis::new(min, max)
        .map(Some)
        .ok_or(DescriptorRefusal::YAxisValue)
}

fn check_paging(
    record_type: RecordType,
    paging: Option<(&str, &str)>,
) -> Result<Option<Paging>, DescriptorRefusal> {
    let Some((mode, key)) = paging else {
        return Ok(None);
    };
    if !record_type.is_table() {
        return Err(match record_type {
            RecordType::Log | RecordType::Series => DescriptorRefusal::PagingNotAllowed,
            _ => DescriptorRefusal::PagingNotAllowedFor(record_type),
        });
    }
    let mode = match mode {
        "append" => PagingMode::Append,
        "snapshot" => PagingMode::Snapshot,
        _ => return Err(DescriptorRefusal::PagingMode),
    };
    let wanted = if record_type == RecordType::Row {
        "/key"
    } else {
        "/ref"
    };
    if key != wanted {
        return Err(DescriptorRefusal::PagingKey);
    }
    Ok(Some(Paging {
        mode,
        key: key.to_owned(),
    }))
}

fn valid_column_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

fn valid_plugin(name: &str) -> bool {
    (1..=PLUGIN_MAX_BYTES).contains(&name.len())
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}
