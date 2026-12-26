//! The panel picker on the wire: the scalar values parameters and space settings hold, the
//! parameters of a `create_and_place`, and the plugin listing a `space_plugins` push carries.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Number, Value};

use crate::ids::RequestId;

/// The most values a `create_and_place` can carry in `params`.
pub const CREATE_PARAMS_MAX: usize = 32;

/// A JSON string, number or boolean: the value of a parameter or a space setting. Null, an array
/// and an object are refused when they are met, so a frame holding one is malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarValue {
    Bool(bool),
    Number(Number),
    String(String),
}

impl Serialize for ScalarValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bool(b) => serializer.serialize_bool(*b),
            Self::Number(n) => n.serialize(serializer),
            Self::String(s) => serializer.serialize_str(s),
        }
    }
}

struct ScalarVisitor;

impl Visitor<'_> for ScalarVisitor {
    type Value = ScalarValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string, a number or a boolean")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<ScalarValue, E> {
        Ok(ScalarValue::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<ScalarValue, E> {
        Ok(ScalarValue::Number(v.into()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<ScalarValue, E> {
        Ok(ScalarValue::Number(v.into()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<ScalarValue, E> {
        Number::from_f64(v)
            .map(ScalarValue::Number)
            .ok_or_else(|| E::custom("a number must be finite"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<ScalarValue, E> {
        Ok(ScalarValue::String(v.to_owned()))
    }

    fn visit_borrowed_str<E: de::Error>(self, v: &str) -> Result<ScalarValue, E> {
        Ok(ScalarValue::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<ScalarValue, E> {
        Ok(ScalarValue::String(v))
    }
}

impl<'de> Deserialize<'de> for ScalarValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ScalarVisitor)
    }
}

impl From<ScalarValue> for Value {
    fn from(value: ScalarValue) -> Value {
        match value {
            ScalarValue::Bool(b) => Value::Bool(b),
            ScalarValue::Number(n) => Value::Number(n),
            ScalarValue::String(s) => Value::String(s),
        }
    }
}

impl TryFrom<Value> for ScalarValue {
    type Error = Value;

    /// A scalar JSON value, or the value itself when it is null, an array or an object.
    fn try_from(value: Value) -> Result<Self, Value> {
        match value {
            Value::Bool(b) => Ok(Self::Bool(b)),
            Value::Number(n) => Ok(Self::Number(n)),
            Value::String(s) => Ok(Self::String(s)),
            other => Err(other),
        }
    }
}

/// The values a `create_and_place` gives the panel's parameters, by name: at most
/// [`CREATE_PARAMS_MAX`], with no name twice. `{}` gives none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateParams(pub BTreeMap<String, ScalarValue>);

impl Serialize for CreateParams {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

struct CreateParamsVisitor;

impl<'de> Visitor<'de> for CreateParamsVisitor {
    type Value = CreateParams;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of scalar values")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<CreateParams, A::Error> {
        let mut params = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            if params.len() == CREATE_PARAMS_MAX {
                return Err(de::Error::custom(format_args!(
                    "params holds more than {CREATE_PARAMS_MAX} values"
                )));
            }
            if params.contains_key(&name) {
                return Err(de::Error::custom("params repeats a name"));
            }
            params.insert(name, map.next_value::<ScalarValue>()?);
        }
        Ok(CreateParams(params))
    }
}

impl<'de> Deserialize<'de> for CreateParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(CreateParamsVisitor)
    }
}

/// Where an installed plugin comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginScope {
    Host,
    Project,
}

/// Whether a space can place a plugin's panels now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginAvailability {
    Available,
    PluginUnavailable,
    LockfileMismatch,
    LockfileUnusable,
}

/// The type of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    String,
    Integer,
    Number,
    Boolean,
}

/// The `format` of a string parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StringFormat {
    DateTime,
    Uri,
}

/// One parameter of a panel type, as its schema declares it. Every field is required; `null`
/// means the schema doesn't say. `setting` names the space setting that gives the parameter a
/// value when the panel doesn't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamListing {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ParamType,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub description: Option<String>,
    pub required: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub default: Option<ScalarValue>,
    #[serde(rename = "enum", deserialize_with = "Deserialize::deserialize")]
    pub enum_values: Option<Vec<ScalarValue>>,
    #[serde(rename = "const", deserialize_with = "Deserialize::deserialize")]
    pub const_value: Option<ScalarValue>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub minimum: Option<Number>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub maximum: Option<Number>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub min_length: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub max_length: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub pattern: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub format: Option<StringFormat>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub setting: Option<String>,
}

/// One panel type of a plugin. `reference` is `<plugin>@<major>/<panel type>`, the string a
/// `create_and_place` names it by; `params` is sorted by `name`. For a panel type that fills a
/// kind, `produces` is the kind's record type (the kind reference when the kind doesn't resolve),
/// and `fills` the kind reference as the type names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelTypeListing {
    pub reference: String,
    pub panel_type: String,
    pub title: String,
    pub produces: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fills: Option<String>,
    pub params: Vec<ParamListing>,
}

/// One installed plugin a space can see. `message` is `null` exactly when `availability` is
/// `available`; `types` is sorted by `panel_type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginEntry {
    pub name: String,
    pub major: u32,
    pub release: String,
    pub scope: PluginScope,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub description: Option<String>,
    pub availability: PluginAvailability,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub message: Option<String>,
    pub types: Vec<PanelTypeListing>,
}

/// A plugin the listing leaves out. `plugin` is `<name>@<major>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPlugin {
    pub plugin: String,
    pub reason: String,
}

/// How far the space's settings have been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsState {
    Loading,
    Missing,
    Loaded,
    Unusable,
}

/// The space settings: `values` is empty unless `state` is `loaded`, and `reason` is set exactly
/// when `state` is `unusable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsListing {
    pub state: SettingsState,
    pub values: BTreeMap<String, ScalarValue>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reason: Option<String>,
}

/// The plugins a space offers and its settings, answering a `watch_layout` with that `request`
/// and pushed with `request: null` when the listing changes. `plugins` is sorted by (`name`,
/// `major`); the daemon cuts it at one frame and names each plugin it dropped in `skipped`. It
/// is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpacePlugins {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub request: Option<RequestId>,
    pub space: String,
    pub plugins: Vec<PluginEntry>,
    pub skipped: Vec<SkippedPlugin>,
    pub settings: SettingsListing,
}
