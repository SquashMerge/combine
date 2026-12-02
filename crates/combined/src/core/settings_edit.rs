//! Saving one space setting: what a `save_setting` checks on arrival, and the edit it makes to
//! the settings.json it read (SPEC.md, Plugins). Pure: the caller reads and writes the file.

use combine_protocol::ErrorCode;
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

/// Whether two setting values are the same. Strings and booleans by equality; numbers as integers
/// when both are, else as floating point, so `1` and `1.0` are the same; values of different kinds
/// never are.
pub fn same_setting_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => {
            let integers = (a.is_i64() || a.is_u64()) && (b.is_i64() || b.is_u64());
            if integers {
                a.as_i64() == b.as_i64() && a.as_u64() == b.as_u64()
            } else {
                a.as_f64() == b.as_f64()
            }
        }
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

/// The edit that saves `value` for `key` into the settings.json `read` found, provided the key
/// holds `expected` there (`None`: absent). A read from the fallback copy is refused, so nothing
/// is decided on one, and a file that can't be used is never replaced.
pub fn edit_setting(
    read: &Result<Option<StoredFile>, StoreError>,
    key: &str,
    value: &Value,
    expected: Option<&Value>,
) -> Result<SettingEdit, SaveRefusal> {
    let mut settings = match read {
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
    };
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::ContentHash;
    use crate::ports::StoreRevision;

    fn stored(text: &str, read_only: bool) -> Result<Option<StoredFile>, StoreError> {
        Ok(Some(StoredFile {
            bytes: text.as_bytes().to_vec(),
            revision: StoreRevision(1),
            hash: ContentHash([0; 32]),
            read_only,
        }))
    }

    const FILE: &str = r#"{"version":1,"settings":{"jira.project":"ABC","jira.limit":5}}"#;

    #[test]
    fn check_setting_gives_the_arrival_texts() {
        assert_eq!(check_setting("jira.project", &json!("x")), Ok(()));
        assert_eq!(
            check_setting("Jira", &json!(1)).unwrap_err(),
            "the settings key isn't <namespace>.<name> in lower case, at most 128 bytes"
        );
        assert_eq!(
            check_setting("combine.x", &json!(1)).unwrap_err(),
            "the settings key is in the reserved combine. namespace"
        );
        assert_eq!(
            check_setting("jira.p", &json!("a".repeat(4_097))).unwrap_err(),
            "the value of jira.p is a string over 4096 bytes"
        );
        assert!(check_setting("jira.p", &json!(null)).is_err());
        assert!(check_setting("jira.p", &json!([1])).is_err());
    }

    #[test]
    fn one_and_one_point_zero_are_the_same_value() {
        assert!(same_setting_value(&json!(1), &json!(1.0)));
        assert!(same_setting_value(&json!(2.5), &json!(2.5)));
        assert!(!same_setting_value(&json!(1), &json!(2)));
        assert!(!same_setting_value(&json!(-1), &json!(u64::MAX)));
        assert!(!same_setting_value(&json!("1"), &json!(1)));
        assert!(!same_setting_value(&json!(true), &json!(1)));
        assert!(same_setting_value(&json!(true), &json!(true)));
        assert!(same_setting_value(&json!("a"), &json!("a")));
    }

    #[test]
    fn a_save_into_a_missing_file_needs_an_absent_expected() {
        let edit = edit_setting(&Ok(None), "jira.project", &json!("ABC"), None).unwrap();
        let bytes = edit.bytes.unwrap();
        assert_eq!(parse_space_settings(&bytes).unwrap(), edit.settings);
        assert_eq!(edit.settings.values["jira.project"], json!("ABC"));
        let conflict = edit_setting(&Ok(None), "jira.project", &json!("ABC"), Some(&json!("x")));
        assert_eq!(conflict, Err(SaveRefusal::Conflict));
    }

    #[test]
    fn a_save_keeps_the_other_keys_and_round_trips() {
        let edit = edit_setting(
            &stored(FILE, false),
            "jira.project",
            &json!("XYZ"),
            Some(&json!("ABC")),
        )
        .unwrap();
        assert_eq!(edit.settings.values["jira.project"], json!("XYZ"));
        assert_eq!(edit.settings.values["jira.limit"], json!(5));
        let bytes = edit.bytes.unwrap();
        assert_eq!(parse_space_settings(&bytes).unwrap(), edit.settings);
        assert!(bytes.ends_with(b"\n"));
    }

    #[test]
    fn a_mismatched_expected_is_a_conflict() {
        let read = stored(FILE, false);
        let refused = edit_setting(&read, "jira.project", &json!("XYZ"), Some(&json!("nope")));
        assert_eq!(refused, Err(SaveRefusal::Conflict));
        let refused = edit_setting(&read, "jira.project", &json!("XYZ"), None);
        assert_eq!(refused, Err(SaveRefusal::Conflict));
        let refused = edit_setting(&read, "jira.new", &json!("XYZ"), Some(&json!("a")));
        assert_eq!(refused, Err(SaveRefusal::Conflict));
    }

    #[test]
    fn a_value_the_file_already_holds_writes_nothing() {
        let edit = edit_setting(
            &stored(FILE, false),
            "jira.limit",
            &json!(5.0),
            Some(&json!(5)),
        )
        .unwrap();
        assert_eq!(edit.bytes, None);
        assert_eq!(edit.settings.values["jira.limit"], json!(5));
    }

    #[test]
    fn a_fallback_copy_is_read_only_and_a_bad_file_is_never_replaced() {
        assert_eq!(
            edit_setting(&stored(FILE, true), "jira.project", &json!("x"), None),
            Err(SaveRefusal::ReadOnly(FALLBACK_IN_USE.to_owned()))
        );
        let broken = edit_setting(&stored("{", false), "jira.project", &json!("x"), None);
        assert!(matches!(broken, Err(SaveRefusal::Unusable(_))));
        let large = Err(StoreError::TooLarge {
            size: 99_999,
            read_only: false,
        });
        assert_eq!(
            edit_setting(&large, "jira.project", &json!("x"), None),
            Err(SaveRefusal::Unusable(
                "settings.json is over 16384 bytes".to_owned()
            ))
        );
        let failed = Err(StoreError::Unavailable("disk".to_owned()));
        assert!(matches!(
            edit_setting(&failed, "jira.project", &json!("x"), None),
            Err(SaveRefusal::Failed(_))
        ));
    }

    #[test]
    fn the_size_and_key_limits_refuse_the_save() {
        let mut values = serde_json::Map::new();
        for i in 0..SPACE_SETTINGS_KEYS_MAX {
            values.insert(format!("a.k{i:03}"), json!(i));
        }
        let text = json!({"version": 1, "settings": values}).to_string();
        let keys = edit_setting(&stored(&text, false), "b.extra", &json!(1), None);
        assert_eq!(
            keys,
            Err(SaveRefusal::TooManyKeys(SPACE_SETTINGS_KEYS_MAX + 1))
        );

        let mut values = serde_json::Map::new();
        for i in 0..4 {
            values.insert(format!("a.k{i}"), json!("x".repeat(3_900)));
        }
        let text = json!({"version": 1, "settings": values}).to_string();
        let size = edit_setting(
            &stored(&text, false),
            "b.big",
            &json!("y".repeat(3_900)),
            None,
        );
        assert!(matches!(size, Err(SaveRefusal::TooLarge(n)) if n > SPACE_SETTINGS_MAX_BYTES));
    }

    #[test]
    fn each_refusal_has_its_code_and_text() {
        let wire = |refusal: SaveRefusal| refusal.wire("jira.project");
        assert_eq!(
            wire(SaveRefusal::Conflict),
            (
                ErrorCode::SettingConflict,
                "the setting jira.project changed since it was shown, so it wasn't saved"
                    .to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::ReadOnly("no".to_owned())),
            (
                ErrorCode::ReadOnly,
                "Combine can't write the project's files, so jira.project wasn't saved: no"
                    .to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::Failed("disk".to_owned())),
            (
                ErrorCode::Internal,
                "couldn't save jira.project (disk); nothing was saved".to_owned()
            )
        );
        assert_eq!(
            wire(SaveRefusal::TooLarge(20_000)).1,
            "saving jira.project would make settings.json 20000 bytes; the limit is 16384"
        );
        assert_eq!(
            wire(SaveRefusal::TooManyKeys(257)).1,
            "saving jira.project would make settings.json hold 257 keys; the limit is 256"
        );
        assert_eq!(
            wire(SaveRefusal::Unusable("bad".to_owned())),
            (
                ErrorCode::InvalidRequest,
                "the space settings can't be used, so jira.project wasn't saved: bad".to_owned()
            )
        );
    }
}
