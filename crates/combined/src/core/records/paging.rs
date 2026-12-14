//! What a paged result adds to the checks: the page envelope's cursor and the paging key every
//! record must hold once, uniquely.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use super::descriptor::{Paging, RunDescriptor};
use super::result::{record_violation, InvalidOutput};
use super::schema::Violation;

/// The `page` of a checked paged result: the cursor for the next page and whether the result
/// was cut short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultPage {
    pub next_cursor: Option<Arc<str>>,
    pub truncated: bool,
}

impl ResultPage {
    /// Reads the `page` object of a result that already passed the schema check.
    pub fn of(page: &Value) -> Option<ResultPage> {
        let object = page.as_object()?;
        let next_cursor = match object.get("next_cursor") {
            Some(Value::String(cursor)) => Some(Arc::from(cursor.as_str())),
            _ => None,
        };
        let truncated = object.get("truncated").and_then(Value::as_bool) == Some(true);
        Some(ResultPage {
            next_cursor,
            truncated,
        })
    }

    /// The cursor a target may ask for next: none when the page was cut short.
    pub fn offer(&self) -> Option<&Arc<str>> {
        self.next_cursor.as_ref().filter(|_| !self.truncated)
    }
}

/// The paging a descriptor declares, whichever kind of descriptor it is.
pub fn paging_of(descriptor: &RunDescriptor) -> Option<&Paging> {
    match descriptor {
        RunDescriptor::Registry(descriptor) => descriptor.paging.as_ref(),
        RunDescriptor::Own(descriptor) => descriptor.paging(),
    }
}

/// Every record must hold `key`, and no two records of one result may hold the same value.
pub(super) fn check_paging_keys(key: &str, records: &[Value]) -> Result<(), InvalidOutput> {
    let mut seen = HashSet::new();
    for (index, record) in records.iter().enumerate() {
        let Some(value) = record.pointer(key) else {
            return Err(record_violation(
                index,
                Violation::new(key, "is missing: the panel pages by this key"),
            ));
        };
        if !seen.insert(crate::core::canonical_json(value)) {
            return Err(record_violation(
                index,
                Violation::new(key, "repeats the key of an earlier record"),
            ));
        }
    }
    Ok(())
}
