//! The built-in `combine/` kinds: JSON files in this directory, compiled into the daemon. This
//! table is the one place production Rust names a kind; no Rust names a kind's fields.

use std::sync::{Arc, OnceLock};

use super::definition::{parse_kind, Kind, KindError};
use crate::model::KindId;

/// The major version of every built-in kind.
pub const BUILT_IN_KIND_MAJOR: u32 = 1;

/// Each built-in kind's file name, without `.json`, and its text.
pub const BUILT_IN_KINDS: [(&str, &str); 7] = [
    ("branch-review", include_str!("branch-review.json")),
    ("checks", include_str!("checks.json")),
    ("diff", include_str!("diff.json")),
    ("issue-detail", include_str!("issue-detail.json")),
    ("issue-list", include_str!("issue-list.json")),
    ("pr-detail", include_str!("pr-detail.json")),
    ("pr-list", include_str!("pr-list.json")),
];

static BUILT_IN: OnceLock<Result<Vec<Arc<Kind>>, KindError>> = OnceLock::new();

/// The built-in kinds, parsed once. An error means a shipped file broke the metamodel, which a
/// test pins.
pub(super) fn built_in_kinds() -> Result<&'static [Arc<Kind>], &'static KindError> {
    BUILT_IN.get_or_init(build).as_ref().map(Vec::as_slice)
}

fn build() -> Result<Vec<Arc<Kind>>, KindError> {
    BUILT_IN_KINDS
        .iter()
        .map(|(name, text)| {
            let id = KindId::new("combine", name)
                .unwrap_or_else(|| unreachable!("{name} is a built-in kind's file name"));
            parse_kind(id, BUILT_IN_KIND_MAJOR, text.as_bytes()).map(Arc::new)
        })
        .collect()
}
