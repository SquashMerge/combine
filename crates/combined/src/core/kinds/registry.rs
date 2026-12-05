//! The registry that resolves a `KindId` to its kind.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use super::built_in::built_in_kinds;
use super::definition::{parse_kind, Kind, KindError};
use crate::model::KindId;

/// An id that is neither built in nor registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindNotFound(pub KindId);

impl fmt::Display for KindNotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the kind {} isn't built in or registered", self.0)
    }
}

impl std::error::Error for KindNotFound {}

/// Why a plugin kind wasn't registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterRefusal {
    Reserved(KindId),
    Duplicate(KindId),
    Invalid(KindError),
}

impl fmt::Display for RegisterRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegisterRefusal::Reserved(id) => {
                write!(f, "the kind {id} is in the reserved combine/ namespace")
            }
            RegisterRefusal::Duplicate(id) => write!(f, "the kind {id} is already registered"),
            RegisterRefusal::Invalid(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RegisterRefusal {}

/// The kinds the daemon can resolve: the built-in kinds, and the plugin kinds registered since.
#[derive(Debug, Clone)]
pub struct KindRegistry {
    kinds: BTreeMap<KindId, Arc<Kind>>,
}

impl KindRegistry {
    /// A registry holding the built-in kinds. There is no registry without them.
    pub fn with_built_ins() -> Result<KindRegistry, &'static KindError> {
        let kinds = built_in_kinds()?
            .iter()
            .map(|kind| (kind.id().clone(), Arc::clone(kind)))
            .collect();
        Ok(KindRegistry { kinds })
    }

    pub fn resolve(&self, id: &KindId) -> Result<Arc<Kind>, KindNotFound> {
        self.kinds
            .get(id)
            .cloned()
            .ok_or_else(|| KindNotFound(id.clone()))
    }

    /// Checks `bytes` as the kind file of `id` at `major` and makes the kind resolvable. The
    /// `combine/` namespace is reserved for the built-in kinds.
    pub fn register_plugin_kind(
        &mut self,
        id: KindId,
        major: u32,
        bytes: &[u8],
    ) -> Result<Arc<Kind>, RegisterRefusal> {
        if id.is_built_in() {
            return Err(RegisterRefusal::Reserved(id));
        }
        if self.kinds.contains_key(&id) {
            return Err(RegisterRefusal::Duplicate(id));
        }
        let kind =
            Arc::new(parse_kind(id.clone(), major, bytes).map_err(RegisterRefusal::Invalid)?);
        self.kinds.insert(id, Arc::clone(&kind));
        Ok(kind)
    }

    /// Every kind, in id order.
    pub fn kinds(&self) -> impl Iterator<Item = &Arc<Kind>> {
        self.kinds.values()
    }
}
