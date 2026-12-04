//! Combine's own look settings: the stored shape and the one set of rules for a valid file.
//! The web applies the same rules (`model/appSettings.ts`), and a shared fixture keeps the two
//! reporting the same field for the same file.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const VERSION: u32 = 1;

pub const PRESET_NAMES: [&str; 4] = ["graphite", "ink", "moss", "paper"];

/// The 42 colour names herdr's themes know.
pub const NAMED_COLOURS: [&str; 42] = [
    "background",
    "surface",
    "canvas",
    "chrome",
    "popover",
    "raised",
    "hover",
    "selected",
    "border",
    "input",
    "foreground",
    "terminal_foreground",
    "muted",
    "dim",
    "ring",
    "accent",
    "accent_foreground",
    "solid",
    "solid_foreground",
    "selection",
    "cursor",
    "working",
    "blocked",
    "done",
    "idle",
    "unknown",
    "ansi0",
    "ansi1",
    "ansi2",
    "ansi3",
    "ansi4",
    "ansi5",
    "ansi6",
    "ansi7",
    "ansi8",
    "ansi9",
    "ansi10",
    "ansi11",
    "ansi12",
    "ansi13",
    "ansi14",
    "ansi15",
];

const MAX_THEMES: usize = 16;
const ANSI_COUNT: usize = 16;
const FONT_NAME_MAX: usize = 128;

pub fn is_preset_name(name: &str) -> bool {
    PRESET_NAMES.contains(&name)
}

pub fn is_named_colour(name: &str) -> bool {
    NAMED_COLOURS.contains(&name)
}

/// 1 to 128 characters, no leading or trailing space, no control characters, none of the quote
/// or list characters.
pub fn is_valid_font_name(name: &str) -> bool {
    let length = name.chars().count();
    (1..=FONT_NAME_MAX).contains(&length)
        && !name.starts_with(is_space)
        && !name.ends_with(is_space)
        && !name.chars().any(|c| c.is_control())
        && !name.contains(['\'', '"', '\\', ',', ';', '{', '}'])
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `^[a-z0-9][a-z0-9-]{0,63}$`
fn is_theme_name(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_hex(digits: &str) -> bool {
    digits.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `#rrggbb`, in either case.
fn is_opaque_hex(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && is_hex(&text[1..])
}

/// `#rrggbb` or `#rrggbbaa`, in either case.
fn is_alpha_hex(text: &str) -> bool {
    (text.len() == 7 || text.len() == 9) && text.starts_with('#') && is_hex(&text[1..])
}

/// The first rule a value broke. `field` joins keys with a dot and marks array items as `[n]`;
/// it is empty when the root itself is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsError {
    pub field: String,
    pub reason: String,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.field.is_empty() {
            write!(f, "settings: {}", self.reason)
        } else {
            write!(f, "settings.{}: {}", self.field, self.reason)
        }
    }
}

impl std::error::Error for SettingsError {}

fn violation(field: impl Into<String>, reason: &str) -> SettingsError {
    SettingsError {
        field: field.into(),
        reason: reason.to_string(),
    }
}

fn sorted_keys(map: &Map<String, Value>) -> Vec<&String> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    keys
}

const KEYS: [&str; 12] = [
    "version",
    "follow_herdr",
    "theme",
    "themes",
    "font",
    "font_size",
    "font_weight",
    "font_weight_bold",
    "ui_font",
    "terminal_line_height",
    "terminal_cell_width",
    "minimum_contrast",
];

/// Inclusive limits of the numeric settings.
fn range_of(key: &str) -> (f64, f64) {
    match key {
        "font_size" => (8.0, 32.0),
        "font_weight" | "font_weight_bold" => (100.0, 900.0),
        "terminal_line_height" | "terminal_cell_width" => (0.8, 2.0),
        _ => (1.0, 21.0),
    }
}

fn check_theme_file(value: &Value, field: &str) -> Result<(), SettingsError> {
    let Some(theme) = value.as_object() else {
        return Err(violation(field, "must be an object"));
    };
    for key in sorted_keys(theme) {
        if ![
            "background",
            "foreground",
            "selection",
            "cursor",
            "ansi",
            "colors",
        ]
        .contains(&key.as_str())
        {
            return Err(violation(format!("{field}.{key}"), "unknown key"));
        }
    }
    for key in ["background", "foreground", "selection", "cursor"] {
        let item = theme.get(key);
        if item.is_none() && key == "cursor" {
            continue;
        }
        if !item.and_then(Value::as_str).is_some_and(is_opaque_hex) {
            return Err(violation(
                format!("{field}.{key}"),
                "must be a six digit hex colour",
            ));
        }
    }
    let ansi = theme.get("ansi").and_then(Value::as_array);
    let Some(ansi) = ansi.filter(|list| list.len() == ANSI_COUNT) else {
        return Err(violation(
            format!("{field}.ansi"),
            "must be a list of 16 colours",
        ));
    };
    for (index, item) in ansi.iter().enumerate() {
        if !item.as_str().is_some_and(is_opaque_hex) {
            return Err(violation(
                format!("{field}.ansi[{index}]"),
                "must be a six digit hex colour",
            ));
        }
    }
    let Some(colors) = theme.get("colors") else {
        return Ok(());
    };
    let Some(colors) = colors.as_object() else {
        return Err(violation(format!("{field}.colors"), "must be an object"));
    };
    for key in sorted_keys(colors) {
        if !is_named_colour(key) {
            return Err(violation(
                format!("{field}.colors.{key}"),
                "not a named colour",
            ));
        }
        if !colors[key.as_str()]
            .as_str()
            .is_some_and(|item| is_alpha_hex(item) || is_named_colour(item))
        {
            return Err(violation(
                format!("{field}.colors.{key}"),
                "must be a hex colour or a named colour",
            ));
        }
    }
    Ok(())
}

fn check_themes(value: &Value) -> Result<(), SettingsError> {
    let Some(themes) = value.as_object() else {
        return Err(violation("themes", "must be an object"));
    };
    if themes.len() > MAX_THEMES {
        return Err(violation("themes", "at most 16 themes"));
    }
    for name in sorted_keys(themes) {
        if !is_theme_name(name) || is_preset_name(name) {
            return Err(violation(
                format!("themes.{name}"),
                "not a usable theme name",
            ));
        }
        check_theme_file(&themes[name.as_str()], &format!("themes.{name}"))?;
    }
    Ok(())
}

fn check_theme_choice(
    value: &Value,
    themes: Option<&Map<String, Value>>,
) -> Result<(), SettingsError> {
    let exists = |name: Option<&Value>| {
        name.and_then(Value::as_str).is_some_and(|name| {
            is_preset_name(name) || themes.is_some_and(|t| t.contains_key(name))
        })
    };
    if value.is_string() {
        return if exists(Some(value)) {
            Ok(())
        } else {
            Err(violation("theme", "unknown theme"))
        };
    }
    let Some(pair) = value.as_object() else {
        return Err(violation(
            "theme",
            "must be a name or a light and dark pair",
        ));
    };
    for key in sorted_keys(pair) {
        if key != "light" && key != "dark" {
            return Err(violation(format!("theme.{key}"), "unknown key"));
        }
    }
    for key in ["light", "dark"] {
        if !exists(pair.get(key)) {
            return Err(violation(format!("theme.{key}"), "must name a theme"));
        }
    }
    Ok(())
}

fn check_font(root: &Map<String, Value>, key: &str) -> Result<(), SettingsError> {
    match root.get(key) {
        None => Ok(()),
        Some(Value::String(name)) if is_valid_font_name(name) => Ok(()),
        Some(_) => Err(violation(key, "not a usable font name")),
    }
}

fn check_number(root: &Map<String, Value>, key: &str) -> Result<(), SettingsError> {
    let Some(value) = root.get(key) else {
        return Ok(());
    };
    let Some(number) = value.as_f64().filter(|n| n.is_finite()) else {
        return Err(violation(key, "must be a number"));
    };
    let (min, max) = range_of(key);
    if number < min || number > max {
        return Err(violation(key, "out of range"));
    }
    if matches!(key, "font_weight" | "font_weight_bold") && number.fract() != 0.0 {
        return Err(violation(key, "must be a whole number"));
    }
    Ok(())
}

/// The first rule the parsed value breaks, in a fixed order: the root, unknown keys, `version`,
/// `follow_herdr`, `themes`, `theme`, `font`, then the numbers and `ui_font` in the order the
/// stored file lists them. The web check follows the same order.
pub fn check_settings(value: &Value) -> Result<(), SettingsError> {
    let Some(root) = value.as_object() else {
        return Err(violation("", "must be an object"));
    };
    for key in sorted_keys(root) {
        if !KEYS.contains(&key.as_str()) {
            return Err(violation(key.as_str(), "unknown key"));
        }
    }
    if root.get("version").and_then(Value::as_f64) != Some(f64::from(VERSION)) {
        return Err(violation("version", "must be 1"));
    }
    if root.get("follow_herdr").is_some_and(|v| !v.is_boolean()) {
        return Err(violation("follow_herdr", "must be true or false"));
    }
    if let Some(themes) = root.get("themes") {
        check_themes(themes)?;
    }
    if let Some(theme) = root.get("theme") {
        let themes = root.get("themes").and_then(Value::as_object);
        check_theme_choice(theme, themes)?;
    }
    check_font(root, "font")?;
    check_number(root, "font_size")?;
    check_number(root, "font_weight")?;
    check_number(root, "font_weight_bold")?;
    check_font(root, "ui_font")?;
    check_number(root, "terminal_line_height")?;
    check_number(root, "terminal_cell_width")?;
    check_number(root, "minimum_contrast")
}

/// `version` as any number equal to 1, so `1.0` loads as `check_settings` accepts it.
fn version_from_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let number = f64::deserialize(d)?;
    if number == f64::from(VERSION) {
        Ok(VERSION)
    } else {
        Err(serde::de::Error::custom("version must be 1"))
    }
}

/// Writes a whole number as an integer (`500`, not `500.0`) and any other as a float.
fn whole_as_integer<S: serde::Serializer>(value: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 => {
            s.serialize_i64(*n as i64)
        }
        Some(n) => s.serialize_f64(*n),
        None => s.serialize_none(),
    }
}

/// A theme as herdr shapes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeFile {
    pub background: String,
    pub foreground: String,
    pub selection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub ansi: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<BTreeMap<String, String>>,
}

/// A theme name, or a light and dark pair of names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ThemeChoice {
    Name(String),
    Pair { light: String, dark: String },
}

/// Combine's stored look settings. Every key but `version` is optional, and an absent key stays
/// absent when saved. The numbers are f64, so `500.0` and `500` load the same.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(deserialize_with = "version_from_number")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_herdr: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub themes: Option<BTreeMap<String, ThemeFile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub font_size: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub font_weight: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub font_weight_bold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub terminal_line_height: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub terminal_cell_width: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "whole_as_integer"
    )]
    pub minimum_contrast: Option<f64>,
}

impl AppSettings {
    /// What a missing or invalid file loads as: the version alone.
    pub fn empty() -> Self {
        AppSettings {
            version: VERSION,
            follow_herdr: None,
            theme: None,
            themes: None,
            font: None,
            font_size: None,
            font_weight: None,
            font_weight_bold: None,
            ui_font: None,
            terminal_line_height: None,
            terminal_cell_width: None,
            minimum_contrast: None,
        }
    }

    /// Checks the value, then reads it. A value that passes the check always reads.
    pub fn from_value(value: Value) -> Result<AppSettings, SettingsError> {
        check_settings(&value)?;
        serde_json::from_value(value).map_err(|e| violation("", &e.to_string()))
    }
}

/// Reads stored bytes: JSON, then the check, then the settings.
pub fn parse_settings(bytes: &[u8]) -> Result<AppSettings, SettingsError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| violation("", &format!("not JSON: {e}")))?;
    AppSettings::from_value(value)
}

#[cfg(test)]
mod tests {
    use super::super::testing::same_json;
    use serde_json::json;

    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn shared_cases_accept_and_reject_like_the_web() {
        let cases = fixture("app-settings-cases.json");
        let cases = cases.as_array().expect("a list of cases");
        assert!(cases.len() > 40);
        for case in cases {
            let name = case["name"].as_str().expect("name");
            let result = check_settings(&case["settings"]);
            match case["field"].as_str() {
                None => assert_eq!(result, Ok(()), "{name} is accepted"),
                Some(field) => {
                    let error = result.expect_err(name);
                    assert_eq!(error.field, field, "{name}: {}", error.reason);
                }
            }
        }
    }

    #[test]
    fn accepted_cases_read_into_settings_and_write_back_the_same_numbers() {
        let cases = fixture("app-settings-cases.json");
        for case in cases.as_array().expect("cases") {
            if !case["field"].is_null() {
                continue;
            }
            let name = case["name"].as_str().expect("name");
            let settings = AppSettings::from_value(case["settings"].clone()).expect(name);
            let written = serde_json::to_value(&settings).expect("serialize");
            assert!(same_json(&written, &case["settings"]), "{name}: {written}");
        }
    }

    #[test]
    fn load_fixtures_round_trip_by_value_and_keep_absent_keys_absent() {
        for name in ["app-settings-load.json", "app-settings-load-sparse.json"] {
            let load = fixture(name);
            let settings = AppSettings::from_value(load["settings"].clone()).expect(name);
            let written = serde_json::to_value(&settings).expect("serialize");
            assert!(same_json(&written, &load["settings"]), "{name}: {written}");
        }
    }

    #[test]
    fn validation_order_is_pinned_with_several_violations() {
        let themes_bad = json!({"midnight": {"background": "blue", "ansi": []}});
        let all_bad = |without: &[&str]| {
            let mut value = json!({
                "version": 2, "follow_herdr": "yes", "themes": themes_bad, "theme": "nope",
                "font": "A,B", "font_size": 1, "font_weight": 50, "font_weight_bold": 50,
                "ui_font": "A,B", "terminal_line_height": 9, "terminal_cell_width": 9,
                "minimum_contrast": 99, "zzz": 1
            });
            let valid = json!({
                "version": 1, "follow_herdr": true, "theme": "graphite", "font": "A",
                "font_size": 15, "font_weight": 500, "font_weight_bold": 700, "ui_font": "A",
                "terminal_line_height": 1, "terminal_cell_width": 1, "minimum_contrast": 1
            });
            let object = value.as_object_mut().expect("object");
            for key in without {
                match valid.get(*key) {
                    Some(fixed) => object.insert((*key).to_string(), fixed.clone()),
                    None => object.remove(*key),
                };
            }
            check_settings(&value).expect_err("a violation").field
        };
        let mut gone: Vec<&str> = Vec::new();
        let expected = [
            ("zzz", "zzz"),
            ("version", "version"),
            ("follow_herdr", "follow_herdr"),
            ("themes", "themes.midnight.background"),
            ("theme", "theme"),
            ("font", "font"),
            ("font_size", "font_size"),
            ("font_weight", "font_weight"),
            ("font_weight_bold", "font_weight_bold"),
            ("ui_font", "ui_font"),
            ("terminal_line_height", "terminal_line_height"),
            ("terminal_cell_width", "terminal_cell_width"),
            ("minimum_contrast", "minimum_contrast"),
        ];
        assert_eq!(check_settings(&json!([1])).expect_err("root").field, "");
        for (removed, first) in expected {
            assert_eq!(all_bad(&gone), first, "after removing {gone:?}");
            gone.push(removed);
        }
    }

    #[test]
    fn whole_numbers_load_and_write_as_integers() {
        for text in [
            r#"{"version": 1.0}"#,
            r#"{"version": 1.0, "font_weight": 500.0}"#,
        ] {
            let settings = parse_settings(text.as_bytes()).expect(text);
            assert_eq!(settings.version, 1);
        }
        let settings =
            parse_settings(br#"{"version": 1.0, "font_weight": 500.0, "font_size": 15.5}"#)
                .expect("parses");
        let written = serde_json::to_string(&settings).expect("serialize");
        assert_eq!(
            written,
            r#"{"version":1,"font_size":15.5,"font_weight":500}"#
        );
        assert_eq!(
            serde_json::to_string(&AppSettings::empty()).expect("serialize"),
            r#"{"version":1}"#
        );
    }

    #[test]
    fn a_non_object_root_and_bad_json_are_refused() {
        assert_eq!(parse_settings(b"[1]").expect_err("list").field, "");
        assert_eq!(parse_settings(b"{").expect_err("bad json").field, "");
        assert_eq!(parse_settings(b"{\"version\":1}"), Ok(AppSettings::empty()));
    }

    #[test]
    fn font_names_follow_the_rule() {
        assert!(is_valid_font_name("JetBrains Mono"));
        for bad in ["", " Mono", "Mono ", "A,B", "A\"B", "A\nB", "A{"] {
            assert!(!is_valid_font_name(bad), "{bad:?}");
        }
        assert!(is_valid_font_name(&"a".repeat(128)));
        assert!(!is_valid_font_name(&"a".repeat(129)));
    }

    #[test]
    fn the_named_colours_are_the_42_herdr_names() {
        let unique: std::collections::BTreeSet<_> = NAMED_COLOURS.iter().collect();
        assert_eq!(unique.len(), 42);
        let presets = fixture("herdr/presets.json");
        let graphite = presets
            .as_array()
            .and_then(|list| list.iter().find(|p| p["name"] == "graphite"))
            .and_then(|p| p["colors"].as_object())
            .expect("graphite colors");
        for name in NAMED_COLOURS {
            assert!(graphite.contains_key(name), "{name}");
        }
        assert_eq!(graphite.len(), 42);
    }
}
