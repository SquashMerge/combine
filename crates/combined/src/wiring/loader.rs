//! Builds the loader engine and the View definition checker (SPEC.md, Loaders).

use std::sync::Arc;

use crate::adapters::loader::{
    EngineShape, LoaderLimits, QuickJsLoaderEngine, QuickJsViewCheck, LOADER_MEMORY_LIMIT,
};
use crate::ports::{CliSources, LoaderEngine, McpSources, NoCliSources, ViewCheck, WallClock};

/// Constructs a checker without starting a loader pool or taking a worker place.
pub fn build_view_check() -> Arc<dyn ViewCheck> {
    Arc::new(QuickJsViewCheck::new(LOADER_MEMORY_LIMIT))
}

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
    use crate::model::SpaceId;
    use crate::ports::{
        LoaderEngineError, LoaderEvents, LoaderOutput, LoaderPreflight, LoaderRequest, LoaderView,
        LoaderViewVerdict, McpAccess, RecordSchema, RunFence, ScheduledLoaderRequest,
        ScheduledViewOutcome, ViewDiagnostic,
    };
    use futures::executor::block_on;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    struct Fixed;

    impl WallClock for Fixed {
        fn now_unix_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    fn request(source: &str) -> LoaderRequest {
        LoaderRequest {
            checkout: None,
            page: None,
            source: source.to_owned(),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            time_limit_secs: crate::model::TIME_LIMIT_DEFAULT_SECS,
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
    fn v2_scheduled_reply_keeps_the_terminal_clock_sample() {
        struct MovingWall(AtomicU64);

        impl WallClock for MovingWall {
            fn now_unix_ms(&self) -> u64 {
                self.0.load(Ordering::Relaxed)
            }
        }

        let wall = Arc::new(MovingWall(AtomicU64::new(1_000)));
        let engine = build(LoaderLimits::default(), wall.clone());
        let (view, key) = LoaderView::new("{}".into(), 900, move |run| {
            assert_eq!(run.finished_ms, 1_000);
            wall.0.store(1_500, Ordering::Relaxed);
            LoaderPreflight::BareArray
        });
        let request = ScheduledLoaderRequest {
            loader: LoaderRequest {
                checkout: None,
                record_schema: Some(RecordSchema::Registry("combine/log@1".into())),
                ..request("export default () => [];")
            },
            view: Some(view),
            emission: None,
        };
        let reply =
            block_on(engine.run_scheduled(SpaceId("/work".into()), request, RunFence::new()))
                .expect("a worker reply");
        let (run, ScheduledViewOutcome::Checked(receipt)) = reply.into_parts() else {
            panic!("the worker did not return a receipt");
        };
        assert_eq!(receipt.verdict_for(&key), Some(LoaderViewVerdict::Passed));
        assert_eq!(run.finished_ms, 1_000);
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

    #[test]
    fn view_check_returns_authored_diagnostics_in_order() {
        let deadline = Instant::now() + Duration::from_secs(1);
        let answer = build_view_check().check(
            r#"{"node":"stack","bogus":1,"children":[{"node":"nope"}]}"#,
            Arc::new(move || Instant::now() >= deadline),
            Arc::default(),
        );
        assert_eq!(
            answer,
            Ok(vec![
                ViewDiagnostic {
                    pointer: "/bogus".into(),
                    message: "isn't a member of a stack node".into(),
                },
                ViewDiagnostic {
                    pointer: "/children/0/node".into(),
                    message: "names no node the view language has".into(),
                },
            ]),
        );
    }
}
