//! Loaders over an architecture answer in Combine's real engine, under its real limits:
//!   loader-bench <spike folder> <rounds> <input.json>...
//! With 0 rounds it finds the smallest heap each loader needs instead, which no other load on the Mac changes.
//! Prints one JSON line a measurement. Commands are stood in for by /bin/cat of the same bytes.

use std::io::Read;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine, LOADER_MEMORY_LIMIT};
use combined::adapters::sources::CliRunner;
use combined::core::RESULT_MAX_BYTES;
use combined::model::SpaceId;
use combined::ports::{
    CliAnswer, CliCall, CliCommand, CliSources, CliValue, CommandEnd, LoaderEngine, LoaderEvents,
    LoaderOutput, LoaderRequest, McpAccess, SourceCatalog, SourceRunner, TraceOutcome, WallClock,
    CLI_OUTPUT_MAX_BYTES,
};
use serde_json::{json, value::RawValue, Value};

const MIB: usize = 1024 * 1024;

struct Clock;
impl WallClock for Clock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

struct Fixed(CliValue);
impl CliSources for Fixed {
    fn run(&self, call: CliCall) -> CliAnswer {
        CliAnswer::value(&call.label, self.0.clone(), 1_700_000_000_000, TraceOutcome::Ok)
    }
    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

fn engine(heap: usize, seconds: u64, value: &CliValue) -> QuickJsLoaderEngine {
    let limits = LoaderLimits {
        time_limit: Duration::from_secs(seconds),
        memory_limit: heap,
        ..LoaderLimits::default()
    };
    QuickJsLoaderEngine::start_with_sources(limits, Arc::new(Clock), Arc::new(Fixed(value.clone())))
}

async fn run(engine: &QuickJsLoaderEngine, source: &str) -> Result<String, String> {
    let request = LoaderRequest {
        source: source.to_owned(),
        params: "{}".to_owned(),
        selection: None,
        page: None,
        allowed_cli: None,
        mcp_access: McpAccess::Denied,
        checkout: None,
        events: LoaderEvents::default(),
        may_stream: false,
        record_schema: None,
    };
    match engine.run_in(SpaceId("/spike".to_owned()), request).await {
        Ok(run) => match run.output {
            LoaderOutput::Returned(text) => Ok(text),
            LoaderOutput::Failed(failure) => Err(format!("{}: {:?}", failure.code.as_str(), failure.loader_message)),
            other => Err(format!("{other:?}").chars().take(80).collect()),
        },
        Err(error) => Err(error.to_string()),
    }
}

async fn heap_mib(source: &str, value: &CliValue) -> Option<usize> {
    let (mut low, mut high) = (0, 512);
    let want = run(&engine(high * MIB, 60, value), source).await.ok()?.len();
    while high - low > 1 {
        let middle = (low + high) / 2;
        let one = engine(middle * MIB, 60, value);
        let good = |r: Result<String, String>| r.is_ok_and(|t| t.len() == want);
        if good(run(&one, source).await) && good(run(&one, source).await) {
            high = middle;
        } else {
            low = middle;
        }
    }
    Some(high)
}

fn times(mut ms: Vec<f64>) -> Value {
    ms.sort_by(f64::total_cmp);
    let r = |v: f64| (v * 100.0).round() / 100.0;
    json!({ "n": ms.len(), "median": r((ms[(ms.len() - 1) / 2] + ms[ms.len() / 2]) / 2.0), "slowest": r(ms[ms.len() - 1]) })
}

fn timed<T>(rounds: usize, mut what: impl FnMut() -> T) -> Value {
    times((0..rounds).map(|_| { let t = Instant::now(); std::hint::black_box(what()); t.elapsed().as_secs_f64() * 1e3 }).collect())
}

fn command(path: &Path) -> (String, f64) {
    let (tell, told) = mpsc::channel();
    let t = Instant::now();
    let _running = CliRunner::new(None).start(
        CliCommand { program: "/bin/cat".into(), args: vec![path.display().to_string()], env: Default::default(), cwd: "/tmp".into(), timeout_ms: 8_000 },
        Box::new(move |end| { let _ = tell.send(end); }),
    );
    let end = told.recv().expect("an end");
    let ms = t.elapsed().as_secs_f64() * 1e3;
    (match end { CommandEnd::Exited { stdout } => format!("ok {}", stdout.len()), other => format!("{other:?}").chars().take(60).collect() }, ms)
}

fn unpack(line: &str) -> String {
    let packed = base64::engine::general_purpose::STANDARD.decode(line.trim()).expect("base64");
    let mut text = String::new();
    flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut text).expect("gzip");
    text
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (spike, rounds) = (Path::new(&args[1]), args[2].parse::<usize>().expect("rounds"));
    let read = |p: &str| std::fs::read_to_string(spike.join(p)).expect(p);
    println!("{}", json!({ "caps": { "heap_mib": LOADER_MEMORY_LIMIT / MIB, "result": RESULT_MAX_BYTES, "output": CLI_OUTPUT_MAX_BYTES } }));
    for input in &args[3..] {
        let path = Path::new(input).canonicalize().expect("input");
        let text = std::fs::read_to_string(&path).expect("input");
        let part = |p: &Path| p.file_stem().unwrap().to_string_lossy().into_owned();
        let name = format!("{}-{}", part(path.parent().unwrap()), part(&path));
        let packed = {
            let mut gz = flate2::read::GzEncoder::new(text.as_bytes(), flate2::Compression::default());
            let mut out = Vec::new();
            gz.read_to_end(&mut out).unwrap();
            base64::engine::general_purpose::STANDARD.encode(out)
        };
        let packed_path = path.with_extension("b64");
        std::fs::write(&packed_path, &packed).unwrap();
        let heap_only = rounds == 0;
        let commands = [("json", &path), ("gzip", &packed_path)];
        for (form, p) in commands.into_iter().filter(|_| !heap_only) {
            let runs: Vec<_> = (0..rounds).map(|_| command(p)).collect();
            println!("{}", json!({ "input": name, "what": format!("command {form} (cat)"), "bytes": std::fs::metadata(p).unwrap().len(), "end": runs[0].0, "ms": times(runs.iter().map(|r| r.1).collect()) }));
        }
        if !heap_only {
            println!("{}", json!({ "input": name, "what": "native gunzip", "ms": timed(rounds, || unpack(&packed)) }));
            println!("{}", json!({ "input": name, "what": "native JSON check", "ms": timed(rounds, || serde_json::from_str::<&RawValue>(&text).map(|v| v.get().len()).unwrap()) }));
        }
        let json_value = CliValue::Json(text.as_str().into());
        let text_value = CliValue::Text(packed.as_str().into());
        for (loader, source, value) in [
            ("full", read("loaders/full.js"), &json_value),
            ("fields", read("loaders/fields.js"), &json_value),
            ("rows", read("loaders/rows.js"), &json_value),
            ("gzip+rows", read("build/gzip.js"), &text_value),
        ] {
            if heap_only {
                println!("{}", json!({ "input": name, "loader": loader, "heap_mib": heap_mib(&source, value).await }));
                continue;
            }
            let real = engine(LOADER_MEMORY_LIMIT, 10, value);
            let mut ms = Vec::new();
            let mut last = Err(String::new());
            for _ in 0..rounds {
                let t = Instant::now();
                last = run(&real, &source).await;
                ms.push(t.elapsed().as_secs_f64() * 1e3);
            }
            let big = run(&engine(512 * MIB, 60, value), &source).await;
            let result = big.as_ref().map(String::len).unwrap_or(0);
            if let Ok(big) = &big {
                // What the page would be given: the loader's one record.
                let record = big.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap();
                std::fs::write(path.with_file_name(format!("{}.{}.page.json", part(&path), loader.replace('+', "-"))), record).unwrap();
            }
            println!("{}", json!({ "input": name, "loader": loader, "at_real_limits": last.as_ref().map(|_| "ok").map_err(|e| e.clone()).unwrap_or_else(|_| "failed"), "why": last.as_ref().err(),
                "result": result, "of_result_cap": (result as f64 / RESULT_MAX_BYTES as f64 * 100.0).round() / 100.0, "ms": times(ms),
                "result_check_ms": big.as_ref().ok().map(|t| timed(rounds, || serde_json::from_str::<Value>(t).unwrap())) }));
        }
    }
}
