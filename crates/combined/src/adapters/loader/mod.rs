//! The loader adapter: Pele, run headlessly behind [`DiagramCheck`](crate::ports::DiagramCheck),
//! and the loader engine behind [`LoaderEngine`](crate::ports::LoaderEngine) (SPEC.md, Feedback
//! and Loaders). The diagram check runs on a thread and runtime of its own; the loader engine
//! runs on a pool of worker threads, each with its own runtime. The View definition check runs
//! on its calling thread, independently of the pool. Only `engine.rs` and `loader_isolate.rs`
//! name the JS engine.

mod combine_loader;
mod diagram_check;
mod engine;
mod host_validator;
mod loader_engine;
mod loader_isolate;
mod pele;

pub use diagram_check::{
    DiagramLimits, EngineStats, PeleDiagramCheck, Warmup, BLOCK_TIME_LIMIT, MAX_SOURCE_BYTES,
    MEMORY_LIMIT, TIME_LIMIT,
};
pub use loader_engine::{
    EngineShape, LoaderLimits, QuickJsLoaderEngine, LOADER_MEMORY_LIMIT, LOADER_QUEUE,
};
pub use loader_isolate::QuickJsViewCheck;
pub use pele::{
    MAX_MESSAGE_BYTES, MAX_SNIPPET_BYTES, PELE_GLOBAL_SHA256, PELE_INTEGRITY, PELE_LICENSE_SHA256,
    PELE_MAX_EDGES, PELE_OUTPUT_LIMIT, PELE_VERSION,
};

/// The cap tests of both engines measure time and memory, so they run one at a time. They are
/// synchronous and never `.await` while holding this.
#[cfg(test)]
static ENGINE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(super) fn serial() -> std::sync::MutexGuard<'static, ()> {
    ENGINE_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
