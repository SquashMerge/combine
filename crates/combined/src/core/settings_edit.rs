//! Saving one space setting: what a `save_setting` checks on arrival, and the edit it makes to
//! the settings.json it read (SPEC.md, Plugins). Pure: the caller reads and writes the file.

use combine_protocol::{AppUrl, ErrorCode};
use serde_json::Value;

use crate::model::{
    encode_space_settings, json_len, parse_space_settings, settings_key_reserved,
    settings_key_shape, SpaceSettings, PARAM_STRING_MAX_BYTES, SPACE_SETTINGS_KEYS_MAX,
    SPACE_SETTINGS_MAX_BYTES,
};
use crate::ports::{StoreError, StoredFile};

/// The reason a `read_only` answer gives when the read came from the daemon's fallback copy.
const FALLBACK_IN_USE: &str = "the daemon's fallback copy of settings.json is in use";

/// What a `save_setting` is checked for before it is queued; the error is the answer's text.
pub fn check_setting(key: &str, value: &Value) -> Result<(), String> {
    if !settings_key_shape(key) {
        return Err(
            "the settings key isn't <namespace>.<name> in lower case, at most 128 bytes".to_owned(),
        );
    }
    if settings_key_reserved(key) {
        return Err("the settings key is in the reserved combine. namespace".to_owned());
    }
    match value {
        Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(text) if json_len(text) <= PARAM_STRING_MAX_BYTES => Ok(()),
        Value::String(_) => Err(format!(
            "the value of {key} is a string over {PARAM_STRING_MAX_BYTES} bytes"
        )),
        _ => Err(format!(
            "the value of {key} must be a string, number or boolean"
        )),
    }
}

/// Whether two setting values are the same. Strings and booleans by equality; numbers by value,
/// exactly, so `1` and `1.0` are the same but `9007199254740992.0` and `9007199254740993` are not;
/// values of different kinds never are.
pub fn same_setting_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => match (integer_of(a), integer_of(b)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => a.as_f64() == b.as_f64(),
            (Some(int), None) => float_is_integer(b.as_f64(), int),
            (None, Some(int)) => float_is_integer(a.as_f64(), int),
        },
        _ => false,
    }
}

/// The number as an integer, when the file's text had no fraction or exponent.
fn integer_of(number: &serde_json::Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

/// Whether the float is exactly the integer. A float outside the range of `i128` or with a
/// fraction is not, and the cast back is exact for an integral float in range.
fn float_is_integer(float: Option<f64>, int: i128) -> bool {
    match float {
        Some(float) if float.fract() == 0.0 && float.abs() < 1.0e30 => float as i128 == int,
        _ => false,
    }
}

/// Why a `save_setting` wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveRefusal {
    /// The file doesn't hold what the client expected.
    Conflict,
    /// The file can't be used, for the reason given; it is never overwritten.
    Unusable(String),
    /// The edited file would be this many bytes.
    TooLarge(usize),
    /// The edited file would hold this many keys.
    TooManyKeys(usize),
    /// Combine can't write the project's files, for the reason given.
    ReadOnly(String),
    /// The read or the write failed, for the reason given.
    Failed(String),
}

impl SaveRefusal {
    /// The error code and text the answer for a save of `key` carries.
    pub fn wire(&self, key: &str) -> (ErrorCode, String) {
        match self {
            SaveRefusal::Conflict => (
                ErrorCode::SettingConflict,
                format!("the setting {key} changed since it was shown, so it wasn't saved"),
            ),
            SaveRefusal::Unusable(reason) => (
                ErrorCode::InvalidRequest,
                format!("the space settings can't be used, so {key} wasn't saved: {reason}"),
            ),
            SaveRefusal::TooLarge(size) => (
                ErrorCode::InvalidRequest,
                format!(
                    "saving {key} would make settings.json {size} bytes; the limit is {SPACE_SETTINGS_MAX_BYTES}"
                ),
            ),
            SaveRefusal::TooManyKeys(keys) => (
                ErrorCode::InvalidRequest,
                format!(
                    "saving {key} would make settings.json hold {keys} keys; the limit is {SPACE_SETTINGS_KEYS_MAX}"
                ),
            ),
            SaveRefusal::ReadOnly(reason) => (
                ErrorCode::ReadOnly,
                format!("Combine can't write the project's files, so {key} wasn't saved: {reason}"),
            ),
            SaveRefusal::Failed(detail) => (
                ErrorCode::Internal,
                format!("couldn't save {key} ({detail}); nothing was saved"),
            ),
        }
    }
}

/// What a save comes to once the file is read.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingEdit {
    /// The file to write, or none when the key already holds the value.
    pub bytes: Option<Vec<u8>>,
    /// The settings as the file will hold them.
    pub settings: SpaceSettings,
}

/// The settings a save starts from. A read from the fallback copy is refused, so nothing is decided
/// on one, and a file that can't be used is never replaced.
fn settings_read(
    read: &Result<Option<StoredFile>, StoreError>,
) -> Result<SpaceSettings, SaveRefusal> {
    Ok(match read {
        Ok(None) => SpaceSettings::default(),
        Ok(Some(file)) if file.read_only => {
            return Err(SaveRefusal::ReadOnly(FALLBACK_IN_USE.to_owned()));
        }
        Ok(Some(file)) => parse_space_settings(&file.bytes).map_err(SaveRefusal::Unusable)?,
        Err(StoreError::TooLarge { .. }) => {
            return Err(SaveRefusal::Unusable(format!(
                "settings.json is over {SPACE_SETTINGS_MAX_BYTES} bytes"
            )));
        }
        Err(error) => return Err(SaveRefusal::Failed(error.to_string())),
    })
}

/// The edit that saves `value` for `key` into the settings.json `read` found, provided the key
/// holds `expected` there (`None`: absent). A read from the fallback copy is refused, so nothing
/// is decided on one, and a file that can't be used is never replaced.
pub fn edit_setting(
    read: &Result<Option<StoredFile>, StoreError>,
    key: &str,
    value: &Value,
    expected: Option<&Value>,
) -> Result<SettingEdit, SaveRefusal> {
    let mut settings = settings_read(read)?;
    let current = settings.values.get(key);
    let expected_held = match (expected, current) {
        (None, None) => true,
        (Some(expected), Some(current)) => same_setting_value(expected, current),
        _ => false,
    };
    if !expected_held {
        return Err(SaveRefusal::Conflict);
    }
    if current.is_some_and(|current| same_setting_value(current, value)) {
        return Ok(SettingEdit {
            bytes: None,
            settings,
        });
    }
    settings.values.insert(key.to_owned(), value.clone());
    encoded(settings)
}

/// The file `settings` make, within its limits.
fn encoded(settings: SpaceSettings) -> Result<SettingEdit, SaveRefusal> {
    let text = encode_space_settings(&settings);
    if text.len() > SPACE_SETTINGS_MAX_BYTES {
        return Err(SaveRefusal::TooLarge(text.len()));
    }
    if settings.values.len() > SPACE_SETTINGS_KEYS_MAX {
        return Err(SaveRefusal::TooManyKeys(settings.values.len()));
    }
    let bytes = text.into_bytes();
    let settings = parse_space_settings(&bytes).map_err(SaveRefusal::Failed)?;
    Ok(SettingEdit {
        bytes: Some(bytes),
        settings,
    })
}

/// The edit that replaces the space's app URLs, provided the file has the ones the user edited.
pub fn edit_app_urls(
    read: &Result<Option<StoredFile>, StoreError>,
    expected: &[AppUrl],
    urls: &[AppUrl],
) -> Result<SettingEdit, SaveRefusal> {
    let mut settings = settings_read(read)?;
    if settings.app_urls != expected {
        return Err(SaveRefusal::Conflict);
    }
    if settings.app_urls == urls {
        return Ok(SettingEdit {
            bytes: None,
            settings,
        });
    }
    settings.app_urls = urls.to_vec();
    encoded(settings)
}
