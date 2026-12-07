//! Panel kinds: the kind file's metamodel checks and hashes, the built-in `combine/` kinds
//! compiled into the daemon, and the registry that resolves a `KindId` (SPEC.md, Panel kinds).
//! Pure: no I/O; the built-in kinds are files compiled in.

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
pub use registry::{KindNotFound, KindRegistry, RegisterRefusal};
pub use resolve::resolve_panel_kinds;
pub(crate) use resolve::{find_kind, resolve_selection_kinds, SelectionKinds};
