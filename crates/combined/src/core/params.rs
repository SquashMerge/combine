//! Plugin parameters: checking a value against its schema and resolving a panel's values from
//! the panel, the space settings and the defaults (SPEC.md, Plugins). Pure: no I/O.

use std::collections::BTreeMap;

use serde_json::{Number, Value};

use super::records::{parse_rfc3339_ms, valid_url};
use super::trust::{Problem, ProblemCode};
use crate::model::{
    param_string_len, ParamFormat, ParamKind, ParamProperty, ParamSchema, SpaceSettings,
    PARAM_STRING_MAX_BYTES,
};

/// The most bytes of JSON text a panel's resolved parameters may take.
pub const RESOLVED_PARAMS_MAX_BYTES: usize = 16_384;

/// Why resolving parameters failed.
pub type ParamsProblem = Problem;

/// Where a parameter's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamLevel {
    Panel,
    Setting,
    Default,
}

impl ParamLevel {
    /// `panel`, `setting` or `default`.
    pub fn as_str(self) -> &'static str {
        match self {
            ParamLevel::Panel => "panel",
            ParamLevel::Setting => "setting",
            ParamLevel::Default => "default",
        }
    }
}

/// What the space's settings.json offers a resolution.
#[derive(Debug, Clone, Copy)]
pub enum SettingsInput<'a> {
    /// There is no settings.json: every key is unset.
    Missing,
    Loaded(&'a SpaceSettings),
    /// The file can't be used, for the reason given.
    Unusable(&'a str),
}

/// One parameter's resolved value.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedParam {
    pub name: String,
    pub value: Value,
    pub from: ParamLevel,
    /// The settings key, when `from` is `setting`.
    pub setting: Option<String>,
}

/// A panel's parameters, resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamResolution {
    /// In name order; a parameter with no value is left out.
    pub params: Vec<ResolvedParam>,
    /// The space settings values the resolution read, by key.
    pub settings_read: BTreeMap<String, Value>,
    /// The resolved object as compact JSON, keys in byte order: what `ctx.params` holds.
    pub json: String,
}

fn integer_of(number: &Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

/// Checks `value` against `prop`; the error is what follows the parameter's name in a message.
/// The first failing check wins.
pub fn check_value(prop: &ParamProperty, value: &Value) -> Result<(), String> {
    match (prop.kind, value) {
        (ParamKind::String, Value::String(_)) | (ParamKind::Boolean, Value::Bool(_)) => {}
        (ParamKind::Number, Value::Number(_)) => {}
        (ParamKind::Integer, Value::Number(number)) if number.is_i64() || number.is_u64() => {}
        (ParamKind::String, _) => return Err("must be a string".to_owned()),
        (ParamKind::Integer, _) => return Err("must be an integer".to_owned()),
        (ParamKind::Number, _) => return Err("must be a number".to_owned()),
        (ParamKind::Boolean, _) => return Err("must be true or false".to_owned()),
    }
    if let Value::String(text) = value {
        if param_string_len(text) > PARAM_STRING_MAX_BYTES {
            return Err(format!("is over {PARAM_STRING_MAX_BYTES} bytes"));
        }
    }
    if prop
        .enum_values
        .as_ref()
        .is_some_and(|values| !values.contains(value))
    {
        return Err("must be one of the values its enum lists".to_owned());
    }
    if prop
        .const_value
        .as_ref()
        .is_some_and(|expected| expected != value)
    {
        return Err("must be its const value".to_owned());
    }
    if let Value::String(text) = value {
        let len = param_string_len(text) as u64;
        if let Some(min) = prop.min_length.filter(|min| len < *min) {
            return Err(format!("is shorter than {min} bytes"));
        }
        if let Some(max) = prop.max_length.filter(|max| len > *max) {
            return Err(format!("is longer than {max} bytes"));
        }
    }
    if let Value::Number(number) = value {
        check_range(prop, number)?;
    }
    if let (Value::String(text), Some(pattern)) = (value, &prop.pattern) {
        if !pattern.regex.is_match(text) {
            return Err("doesn't match its pattern".to_owned());
        }
    }
    if let (Value::String(text), Some(format)) = (value, prop.format) {
        match format {
            ParamFormat::DateTime if parse_rfc3339_ms(text).is_none() => {
                return Err("isn't an RFC 3339 date-time".to_owned());
            }
            ParamFormat::Uri if !valid_url(text) => {
                return Err("isn't an https or http URL".to_owned());
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_range(prop: &ParamProperty, value: &Number) -> Result<(), String> {
    let below = |bound: &Number| {
        if prop.kind == ParamKind::Integer {
            integer_of(value) < integer_of(bound)
        } else {
            value.as_f64() < bound.as_f64()
        }
    };
    let above = |bound: &Number| {
        if prop.kind == ParamKind::Integer {
            integer_of(value) > integer_of(bound)
        } else {
            value.as_f64() > bound.as_f64()
        }
    };
    if let Some(min) = prop.minimum.as_ref().filter(|min| below(min)) {
        return Err(format!("is below {min}"));
    }
    if let Some(max) = prop.maximum.as_ref().filter(|max| above(max)) {
        return Err(format!("is above {max}"));
    }
    Ok(())
}

fn invalid(
    message: String,
    param: Option<&str>,
    level: Option<ParamLevel>,
    setting: Option<&str>,
) -> Problem {
    Problem {
        code: ProblemCode::InvalidParams,
        message,
        param: param.map(str::to_owned),
        level,
        setting: setting.map(str::to_owned),
    }
}

fn undeclared(schema: &ParamSchema, panel_params: &BTreeMap<String, Value>) -> Option<Problem> {
    panel_params
        .keys()
        .any(|name| !schema.properties.contains_key(name))
        .then(|| {
            invalid(
                "params has a value the panel type doesn't declare".to_owned(),
                None,
                Some(ParamLevel::Panel),
                None,
            )
        })
}

fn check_named(
    name: &str,
    prop: &ParamProperty,
    value: &Value,
    level: ParamLevel,
    setting: Option<&str>,
) -> Result<(), Problem> {
    check_value(prop, value).map_err(|why| {
        let from = match (level, setting) {
            (ParamLevel::Panel, _) => "panel".to_owned(),
            (ParamLevel::Setting, Some(key)) => format!("space setting {key}"),
            (ParamLevel::Setting, None) => "space setting".to_owned(),
            (ParamLevel::Default, _) => "default".to_owned(),
        };
        invalid(
            format!("params.{name} {why} (from the {from})"),
            Some(name),
            Some(level),
            setting,
        )
    })
}

/// What `create_panel` checks: no undeclared panel key, and each panel value valid. Settings
/// and defaults are left to the evaluation.
pub fn check_panel_params(
    schema: &ParamSchema,
    panel_params: &BTreeMap<String, Value>,
) -> Result<(), Problem> {
    if let Some(problem) = undeclared(schema, panel_params) {
        return Err(problem);
    }
    for (name, value) in panel_params {
        if let Some(prop) = schema.properties.get(name) {
            check_named(name, prop, value, ParamLevel::Panel, None)?;
        }
    }
    Ok(())
}

/// Resolves each declared parameter, in byte order: the panel's value, else its
/// `x-combine-setting` value, else the default. A value that fails is an error naming its level
/// and never falls through to the next.
pub fn resolve_params(
    schema: &ParamSchema,
    panel_params: &BTreeMap<String, Value>,
    settings: SettingsInput<'_>,
) -> Result<ParamResolution, Problem> {
    if let Some(problem) = undeclared(schema, panel_params) {
        return Err(problem);
    }
    let mut params = Vec::new();
    let mut settings_read = BTreeMap::new();
    for (name, prop) in &schema.properties {
        if let Some(value) = panel_params.get(name) {
            check_named(name, prop, value, ParamLevel::Panel, None)?;
            params.push(ResolvedParam {
                name: name.clone(),
                value: value.clone(),
                from: ParamLevel::Panel,
                setting: None,
            });
            continue;
        }
        if let Some(key) = &prop.setting {
            match settings {
                SettingsInput::Unusable(reason) => {
                    return Err(Problem {
                        code: ProblemCode::SettingsUnusable,
                        message: format!("the space settings can't be used: {reason}"),
                        param: Some(name.clone()),
                        level: Some(ParamLevel::Setting),
                        setting: Some(key.clone()),
                    });
                }
                SettingsInput::Loaded(loaded) => {
                    if let Some(value) = loaded.values.get(key) {
                        check_named(name, prop, value, ParamLevel::Setting, Some(key))?;
                        settings_read.insert(key.clone(), value.clone());
                        params.push(ResolvedParam {
                            name: name.clone(),
                            value: value.clone(),
                            from: ParamLevel::Setting,
                            setting: Some(key.clone()),
                        });
                        continue;
                    }
                }
                SettingsInput::Missing => {}
            }
        }
        if let Some(value) = &prop.default {
            check_named(name, prop, value, ParamLevel::Default, None)?;
            params.push(ResolvedParam {
                name: name.clone(),
                value: value.clone(),
                from: ParamLevel::Default,
                setting: None,
            });
        } else if schema.required.contains(name) {
            return Err(invalid(
                format!(
                    "params.{name} is required and neither the panel, a space setting nor a default gives it"
                ),
                Some(name),
                None,
                None,
            ));
        }
    }
    let values: BTreeMap<String, Value> = params
        .iter()
        .map(|param| (param.name.clone(), param.value.clone()))
        .collect();
    let json = compact_json(&values);
    if json.len() > RESOLVED_PARAMS_MAX_BYTES {
        return Err(invalid(
            format!(
                "the resolved params are {} bytes of JSON text; the limit is {RESOLVED_PARAMS_MAX_BYTES}",
                json.len()
            ),
            None,
            None,
            None,
        ));
    }
    Ok(ParamResolution {
        params,
        settings_read,
        json,
    })
}

/// The parameters the list panels of the plugin `name` give the Views of their popup, each with the
/// space setting it stands for. A View gets the value the list panel's own file sets.
pub(super) fn list_attributes(name: &str, major: u32) -> &'static [(&'static str, &'static str)] {
    match (name, major) {
        ("jira", 2) => &[("site", "jira.site")],
        ("linear", 1) => &[("workspace", "linear.workspace"), ("team", "linear.team")],
        _ => &[],
    }
}

/// Map the required attributes of a same-install detail fill without flattening
/// setting or default provenance into panel overrides.
pub(super) fn detail_overrides(
    attributes: &[(&str, &str)],
    source: &[ResolvedParam],
    schema: &ParamSchema,
    settings: SettingsInput<'_>,
) -> Option<BTreeMap<String, Value>> {
    let mut overrides = BTreeMap::new();
    let mut mapped = ParamSchema::default();
    for &(name, setting) in attributes {
        let param = source.iter().find(|param| param.name == name)?;
        let property = schema.properties.get(name)?;
        if param.from == ParamLevel::Setting
            && (param.setting.as_deref() != Some(setting)
                || property.setting.as_deref() != Some(setting))
        {
            return None;
        }
        mapped.properties.insert(name.to_owned(), property.clone());
        mapped.required.insert(name.to_owned());
        if param.from == ParamLevel::Panel {
            overrides.insert(name.to_owned(), param.value.clone());
        }
    }
    let target = resolve_params(&mapped, &overrides, settings).ok()?;
    target
        .params
        .iter()
        .all(|param| source.contains(param))
        .then_some(overrides)
}

/// A map of scalar values as compact JSON with its keys in byte order.
pub(crate) fn compact_json(values: &BTreeMap<String, Value>) -> String {
    let mut text = String::from("{");
    for (at, (key, value)) in values.iter().enumerate() {
        if at > 0 {
            text.push(',');
        }
        text.push_str(&serde_json::to_string(key).unwrap_or_default());
        text.push(':');
        text.push_str(&serde_json::to_string(value).unwrap_or_default());
    }
    text.push('}');
    text
}
