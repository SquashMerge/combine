//! Builds the loader engine the daemon runs with (SPEC.md, Loaders).

use std::sync::Arc;

use crate::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use crate::ports::{CliSources, LoaderEngine, McpSources, NoCliSources, WallClock};

/// Starts the loader engine on its own thread, with no CLI sources.
pub fn build(limits: LoaderLimits, wall: Arc<dyn WallClock>) -> Arc<dyn LoaderEngine> {
    build_with_sources(limits, wall, Arc::new(NoCliSources))
}

/// Starts the loader engine on its own thread; its loaders may call `sources`. An engine that
/// can't start is logged once and the daemon starts anyway: every run answers
/// `LoaderEngineError::Unavailable`.
pub fn build_with_sources(
    limits: LoaderLimits,
    wall: Arc<dyn WallClock>,
    sources: Arc<dyn CliSources>,
) -> Arc<dyn LoaderEngine> {
    let engine = QuickJsLoaderEngine::start_with_sources(limits, wall, sources);
    report_engine(engine)
}

pub fn build_with_mcp(
    limits: LoaderLimits,
    wall: Arc<dyn WallClock>,
    sources: Arc<dyn CliSources>,
    mcp: Arc<dyn McpSources>,
) -> Arc<dyn LoaderEngine> {
    report_engine(QuickJsLoaderEngine::start_with_mcp(
        EngineShape::loaders_with(limits),
        wall,
        sources,
        mcp,
        tokio::runtime::Handle::current(),
    ))
}

fn report_engine(engine: QuickJsLoaderEngine) -> Arc<dyn LoaderEngine> {
    if let Some(reason) = engine.refused() {
        eprintln!("combined: the loader engine can't start: {reason}");
    }
    Arc::new(engine)
}

/// Starts the stream lane: a second engine that runs only the `onLines` mappings, with no CLI
/// sources. A lane that can't start is logged once, and every lines run answers unavailable.
pub fn build_lane(wall: Arc<dyn WallClock>) -> Arc<dyn LoaderEngine> {
    let engine = QuickJsLoaderEngine::start_with_shape(
        EngineShape::stream_lane(),
        wall,
        Arc::new(NoCliSources),
    );
    if let Some(reason) = engine.refused() {
        eprintln!("combined: the stream lane can't start: {reason}");
    }
    Arc::new(engine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{LoaderEngineError, LoaderEvents, LoaderOutput, LoaderRequest, McpAccess};
    use futures::executor::block_on;

    struct Fixed;

    impl WallClock for Fixed {
        fn now_unix_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    fn request(source: &str) -> LoaderRequest {
        LoaderRequest {
            page: None,
            source: source.to_owned(),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            may_stream: false,
            record_schema: None,
        }
    }

    #[test]
    fn build_gives_an_engine_that_runs_a_loader() {
        let engine = build(LoaderLimits::default(), Arc::new(Fixed));
        let run = block_on(engine.run(request(
            "export default async function load(ctx) { return []; }",
        )))
        .expect("the engine runs");
        assert_eq!(run.output, LoaderOutput::Returned("[]".to_owned()));
        assert_eq!(run.finished_ms, 1_700_000_000_000);
    }

    #[test]
    fn zero_limits_answer_unavailable() {
        let engine = build(
            LoaderLimits {
                memory_limit: 0,
                ..LoaderLimits::default()
            },
            Arc::new(Fixed),
        );
        let answer = block_on(engine.run(request("export default () => [];")));
        assert!(matches!(answer, Err(LoaderEngineError::Unavailable(_))));
    }
}
