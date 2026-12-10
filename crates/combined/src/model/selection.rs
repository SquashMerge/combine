use std::collections::BTreeMap;

use serde_json::Value;

/// A run's owned snapshot of held followed values, without a connection identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectionContext {
    pub state: BTreeMap<String, Value>,
    pub last: Option<String>,
}
