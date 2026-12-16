//! Panel kinds: the kind file's metamodel checks and hashes, the built-in `combine/` kinds
//! compiled into the daemon, the registry that resolves a `KindId`, and the lookup that lists
//! and resolves them for a space (SPEC.md, Panel kinds). Pure: no I/O; the built-in kinds are files compiled in.

mod built_in;
mod definition;
mod installed;
mod registry;
mod resolve;

pub use built_in::{BUILT_IN_KINDS, BUILT_IN_KIND_MAJOR};
pub use definition::{
    parse_kind, Kind, KindError, KindRecord, KindRefusal, KindSelection, KIND_FILE_MAX_BYTES,
};
pub use installed::{check_plugin_kinds, KindIndex};
pub(crate) use installed::{parse_plugin_kinds, shipped_kinds};
pub use registry::{KindNotFound, KindRegistry, RegisterRefusal};
pub(crate) use resolve::{find_kind, resolve_selection_kinds, SelectionKinds};
pub use resolve::{resolve_panel_kinds, space_kind};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::ports::{ViewCheck, ViewCheckError, ViewDiagnostic};

pub(crate) const KIND_VIEW_BUDGET: Duration = Duration::from_secs(1);
const VIEW_REASON_MAX: usize = 1024;

#[derive(Clone)]
pub(crate) enum KindViewRefusal {
    Authored { kind: String, reason: String },
    Operational { kind: String, error: ViewCheckError },
    ScanBudget,
}

impl KindViewRefusal {
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Authored { reason, .. } => reason.clone(),
            Self::Operational { kind, error } => {
                let limit = match error {
                    ViewCheckError::TimeLimit => "time limit",
                    ViewCheckError::MemoryLimit => "memory limit",
                    ViewCheckError::Unavailable => "checker unavailable",
                };
                format!("the kind {kind}: the view check could not finish ({limit})")
            }
            Self::ScanBudget => "its view check could not finish (scan budget exhausted)".into(),
        }
    }

    pub(crate) fn log_category(&self) -> (&str, Option<&str>) {
        match self {
            Self::Authored { kind, .. } => ("invalid view", Some(kind)),
            Self::Operational { kind, error } => (
                match error {
                    ViewCheckError::TimeLimit => "view check time limit",
                    ViewCheckError::MemoryLimit => "view check memory limit",
                    ViewCheckError::Unavailable => "view checker unavailable",
                },
                Some(kind),
            ),
            Self::ScanBudget => ("view scan budget exhausted", None),
        }
    }
}

/// Checks just the view of a structurally parsed kind, within the caller's deadline.
pub(crate) fn check_kind_view(
    kind: &Kind,
    checker: &dyn ViewCheck,
    expired: Arc<dyn Fn() -> bool + Send + Sync>,
    stop: &Arc<AtomicBool>,
) -> Result<(), KindViewRefusal> {
    #[derive(Deserialize)]
    struct Definition<'a> {
        #[serde(borrow)]
        view: &'a RawValue,
    }

    let operational = |error| KindViewRefusal::Operational {
        kind: kind.id().to_string(),
        error,
    };
    let stopped = || stop.load(Ordering::Relaxed) || expired();
    if stopped() {
        return Err(operational(ViewCheckError::TimeLimit));
    }
    let result = serde_json::from_str::<Definition<'_>>(kind.raw_definition().as_str())
        .map_err(|_| ViewCheckError::Unavailable)
        .and_then(|definition| {
            checker.check(
                definition.view.get(),
                Arc::clone(&expired),
                Arc::clone(stop),
            )
        })
        .map_err(operational)
        .and_then(|errors| match errors.into_iter().next() {
            None => Ok(()),
            Some(error) => Err(KindViewRefusal::Authored {
                kind: kind.id().to_string(),
                reason: authored_reason(kind, &error),
            }),
        });
    if stopped() {
        Err(operational(ViewCheckError::TimeLimit))
    } else {
        result
    }
}

fn authored_reason(kind: &Kind, error: &ViewDiagnostic) -> String {
    let mut reason = format!("the kind {}: the view", kind.id());
    let message_limit = VIEW_REASON_MAX - reason.len() - 1;
    let mut message = String::new();
    push_safe(&mut message, &error.message, message_limit);
    let pointer_limit = VIEW_REASON_MAX - message.len() - 1;
    let root = reason.len();
    if !error.pointer.is_empty() && root + " at ".len() < pointer_limit {
        reason.push_str(" at ");
        let start = reason.len();
        for segment in error.pointer.split('/').skip(1) {
            let end = reason.len();
            if end == pointer_limit {
                break;
            }
            reason.push('/');
            if !push_safe(&mut reason, segment, pointer_limit) {
                reason.truncate(end);
                break;
            }
        }
        if reason.len() == start {
            reason.truncate(root);
        }
    }
    reason.push(' ');
    reason.push_str(&message);
    reason
}

/// Appends whole UTF-8 characters (or printable escapes), reporting whether all fit.
fn push_safe(out: &mut String, text: &str, limit: usize) -> bool {
    for ch in text.chars() {
        if ch.is_control() {
            let escaped = ch.escape_default().to_string();
            if out.len() + escaped.len() > limit {
                return false;
            }
            out.push_str(&escaped);
        } else {
            if out.len() + ch.len_utf8() > limit {
                return false;
            }
            out.push(ch);
        }
    }
    true
}
