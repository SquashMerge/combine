//! The benchmark for the loader engine's heap cap (docs/m3-l3b-loader-bench.md). Run it with
//! `sh tools/loader-bench`, which takes the large heavy-run tier and builds in release.
//! `./tools/verify` never runs it. For each representative loader it finds the smallest heap
//! cap at which two runs on one fresh engine both return, and the go line reports whether the
//! engine's cap is at least twice the largest of those.

use std::sync::Arc;
use std::time::Duration;

use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine, LOADER_MEMORY_LIMIT};
use combined::core::RESULT_MAX_BYTES;
use combined::model::SpaceId;
use combined::ports::{
    CliAnswer, CliCall, CliSources, CliValue, LoaderEngine, LoaderOutput, LoaderRequest,
    SourceCatalog, TraceOutcome, WallClock, CLI_OUTPUT_MAX_BYTES,
};
use serde_json::json;

const MIB: usize = 1024 * 1024;
const CEILING_MIB: usize = 256;
const RECORD_BYTES: usize = 1_000;

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

/// Answers every call with the same JSON text.
struct Fixed(String);

impl CliSources for Fixed {
    fn run(&self, call: CliCall) -> CliAnswer {
        CliAnswer::value(
            &call.label,
            CliValue::Json(self.0.as_str().into()),
            1_700_000_000_000,
            TraceOutcome::Ok,
        )
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

const MINIMAL: &str = "export default async function load(ctx) { return []; }";

const ISSUE: &str = r#"import { ref, link } from "@combine/loader";
export default async function load(ctx) {
  const pad = "x".repeat(ctx.params.pad);
  const out = [];
  for (let i = 0; i < ctx.params.n; i += 1) {
    out.push({
      ref: ref("jira", "example.atlassian.net", "PROJ", String(i)),
      title: "Issue " + i + " " + pad,
      state: "Open",
      native_state: "In Progress",
      url: "https://example.atlassian.net/browse/PROJ-" + i,
      assignees: ["alice", "bob"],
      labels: ["bug", "ui", "p2"],
      updated_at: "2023-11-14T22:13:20.000Z",
      priority: "High",
      native_priority: "P2",
      links: [link("relates", { type: "issue", ref: ref("jira", "example.atlassian.net", "PROJ", String(i + 1)), label: "Related " + i, state: "Open" })],
    });
  }
  return out;
}"#;

const PULL_REQUEST: &str = r#"import { ref, link } from "@combine/loader";
export default async function load(ctx) {
  const pad = "x".repeat(ctx.params.pad);
  const out = [];
  for (let i = 0; i < ctx.params.n; i += 1) {
    out.push({
      ref: ref("github", "github.com", "acme/repo", String(i)),
      title: "Pull request " + i + " " + pad,
      state: "Open",
      author: "alice",
      url: "https://github.com/acme/repo/pull/" + i,
      head: "feature/branch-" + i,
      base: "main",
      updated_at: "2023-11-14T22:13:20.000Z",
      checks: { state: "Failing", total: 12, failed: 2 },
      review: { state: "Approved" },
      additions: 120,
      deletions: 45,
      links: [link("closes", { type: "issue", ref: ref("github", "github.com", "acme/repo", String(i + 1)), label: "Fixes " + i, state: "Open" })],
    });
  }
  return out;
}"#;

const ROW: &str = r#"export default async function load(ctx) {
  const pad = "x".repeat(ctx.params.pad);
  const out = [];
  for (let i = 0; i < ctx.params.n; i += 1) {
    const row = { key: "row-" + i, url: "https://example.com/rows/" + i };
    for (let c = 0; c < 32; c += 1) {
      row["c" + String(c).padStart(2, "0")] = "cell " + i + "." + c + " " + pad;
    }
    out.push(row);
  }
  return out;
}"#;

const LOG: &str = r#"export default async function load(ctx) {
  const pad = "x".repeat(ctx.params.pad);
  const out = [];
  for (let i = 0; i < ctx.params.n; i += 1) {
    out.push({ at: "2023-11-14T22:13:20.000Z", text: "line " + i + " " + pad, level: "info", source: "bench" });
  }
  return out;
}"#;

const CLI_JSON: &str = r#"import { ok, ref } from "@combine/loader";
export default async function load(ctx) {
  const items = await ctx.cli.run("gh");
  return ok("combine/issue@1", items.map((it) => ({ ref: ref("github", "github.com", "acme/repo", String(it.number)), title: it.title, state: it.state === "open" ? "Open" : "Closed", native_state: it.state, url: it.html_url, assignees: it.assignees.map((a) => a.login), labels: it.labels.map((l) => l.name), updated_at: it.updated_at })));
}"#;

#[derive(Clone, Copy, PartialEq)]
enum Set {
    Decision,
    Informational,
}

impl Set {
    fn name(self) -> &'static str {
        match self {
            Set::Decision => "decision",
            Set::Informational => "informational",
        }
    }
}

struct Input {
    name: String,
    set: Set,
    source: &'static str,
    records: usize,
    pad: usize,
    cli: Option<String>,
    result_bytes: usize,
}

impl Input {
    fn request(&self) -> LoaderRequest {
        LoaderRequest {
            source: self.source.to_owned(),
            params: json!({ "n": self.records, "pad": self.pad }).to_string(),
            allowed_cli: None,
        }
    }

    fn cli_bytes(&self) -> usize {
        self.cli.as_ref().map_or(0, String::len)
    }
}

fn engine(memory_limit: usize, cli: &Option<String>) -> QuickJsLoaderEngine {
    let sources: Arc<dyn CliSources> = Arc::new(Fixed(cli.clone().unwrap_or_default()));
    QuickJsLoaderEngine::start_with_sources(
        LoaderLimits {
            time_limit: Duration::from_secs(60),
            memory_limit,
            ..LoaderLimits::default()
        },
        Arc::new(FixedClock),
        sources,
    )
}

/// The text of one run on `engine`, or `None` when it didn't return a result.
async fn run_once(engine: &QuickJsLoaderEngine, input: &Input) -> Option<String> {
    let run = engine
        .run_in(SpaceId("/bench".to_owned()), input.request())
        .await
        .ok()?;
    match run.output {
        LoaderOutput::Returned(text) => Some(text),
        _ => None,
    }
}

/// Whether two runs on one fresh engine at `mib` both return `bytes` bytes.
async fn returns_at(input: &Input, mib: usize, bytes: usize) -> bool {
    let engine = engine(mib * MIB, &input.cli);
    for _ in 0..2 {
        match run_once(&engine, input).await {
            Some(text) if text.len() == bytes => {}
            _ => return false,
        }
    }
    true
}

/// The result length at the ceiling, or `None` when the loader doesn't return there.
async fn ceiling_bytes(input: &Input) -> Option<usize> {
    let engine = engine(CEILING_MIB * MIB, &input.cli);
    run_once(&engine, input).await.map(|text| text.len())
}

/// The smallest heap cap, in MiB, at which two runs return as they do at the ceiling; `None`
/// when the loader doesn't return at the ceiling.
async fn peak_heap_mib(input: &Input) -> Option<usize> {
    let bytes = ceiling_bytes(input).await?;
    if !returns_at(input, CEILING_MIB, bytes).await {
        return None;
    }
    let (mut low, mut high) = (0, CEILING_MIB);
    while high - low > 1 {
        let middle = (low + high) / 2;
        if returns_at(input, middle, bytes).await {
            high = middle;
        } else {
            low = middle;
        }
    }
    Some(high)
}

/// An input of `records` records whose pad is tuned until a record is about 1,000 bytes;
/// `pads_per_record` is how many times the pad is repeated in one record.
async fn record_input(
    name: &str,
    source: &'static str,
    records: usize,
    start_pad: usize,
    pads_per_record: usize,
) -> Input {
    let mut input = Input {
        name: name.to_owned(),
        set: Set::Decision,
        source,
        records,
        pad: start_pad,
        cli: None,
        result_bytes: 0,
    };
    for _ in 0..6 {
        input.result_bytes = ceiling_bytes(&input)
            .await
            .unwrap_or_else(|| panic!("{name} returns at the ceiling"));
        let per_record = input.result_bytes / records;
        if (950..=1_050).contains(&per_record) {
            break;
        }
        let delta = (RECORD_BYTES as i64 * records as i64 - input.result_bytes as i64)
            / (records * pads_per_record) as i64;
        let delta = if delta == 0 {
            if per_record < RECORD_BYTES {
                1
            } else {
                -1
            }
        } else {
            delta
        };
        input.pad = usize::try_from(input.pad as i64 + delta).expect("the pad stays positive");
    }
    let per_record = input.result_bytes / records;
    assert!(
        (900..=1_100).contains(&per_record),
        "{name}: {per_record} bytes a record with pad {}",
        input.pad
    );
    input
}

/// A JSON array of GitHub-like issues, about 1,000 bytes each, of about `bytes` bytes in all,
/// and the length of each one's body pad.
fn github_items(bytes: usize) -> (String, usize) {
    let item = |number: usize, body: &str| {
        json!({
            "number": number,
            "title": format!("Issue {number} in the tracker"),
            "state": "open",
            "html_url": format!("https://github.com/acme/repo/issues/{number}"),
            "user": { "login": "alice" },
            "labels": [{ "name": "bug" }, { "name": "ui" }],
            "assignees": [{ "login": "bob" }],
            "updated_at": "2023-11-14T22:13:20Z",
            "body": body,
        })
    };
    let probe = item(100_000, "").to_string().len();
    let body = "x".repeat(RECORD_BYTES.saturating_sub(probe + 1));
    let one = item(100_000, &body).to_string().len() + 1;
    let count = (bytes + one / 2) / one;
    let items: Vec<_> = (0..count).map(|i| item(100_000 + i, &body)).collect();
    let text = serde_json::to_string(&items).expect("the items serialise");
    let off = text.len().abs_diff(bytes);
    assert!(
        off * 100 <= bytes,
        "{} bytes of CLI JSON for {bytes}",
        text.len()
    );
    (text, body.len())
}

async fn cli_input(name: &str, set: Set, bytes: usize) -> Input {
    let (cli, body_pad) = github_items(bytes);
    let records = cli.matches("\"number\"").count();
    let mut input = Input {
        name: name.to_owned(),
        set,
        source: CLI_JSON,
        records,
        pad: body_pad,
        cli: Some(cli),
        result_bytes: 0,
    };
    input.result_bytes = ceiling_bytes(&input).await.unwrap_or(0);
    input
}

fn mib_or_over(peak: Option<usize>) -> String {
    match peak {
        Some(mib) => mib.to_string(),
        None => format!(">{CEILING_MIB}"),
    }
}

#[tokio::test]
#[ignore = "benchmark: run tools/loader-bench (heavy.sh, release)"]
async fn loader_heap_benchmark() {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "loader_bench header engine=rquickjs profile={profile} ceiling_mib={CEILING_MIB} resolution_mib=1 runs_per_trial=2"
    );

    let mut minimal = Input {
        name: "minimal".to_owned(),
        set: Set::Decision,
        source: MINIMAL,
        records: 0,
        pad: 0,
        cli: None,
        result_bytes: 0,
    };
    minimal.result_bytes = ceiling_bytes(&minimal)
        .await
        .expect("minimal returns at the ceiling");
    let mut inputs = vec![minimal];
    for (kind, source, pad, pads) in [
        ("issue", ISSUE, 530, 1),
        ("pull_request", PULL_REQUEST, 500, 1),
        ("row", ROW, 9, 32),
        ("log", LOG, 915, 1),
    ] {
        for records in [500, 1_000] {
            inputs
                .push(record_input(&format!("{kind}_{records}"), source, records, pad, pads).await);
        }
    }
    inputs.push(cli_input("cli_json_1mb", Set::Decision, 1_000_000).await);
    inputs.push(cli_input("cli_json_2mb", Set::Decision, 2_000_000).await);

    let log_1000 = inputs
        .iter()
        .find(|input| input.name == "log_1000")
        .expect("log_1000 is in the set");
    let per_record = log_1000.result_bytes as f64 / log_1000.records as f64;
    let mut log_cap = Input {
        name: "log_result_cap".to_owned(),
        set: Set::Informational,
        source: LOG,
        records: (RESULT_MAX_BYTES as f64 * 0.97 / per_record) as usize,
        pad: log_1000.pad,
        cli: None,
        result_bytes: 0,
    };
    log_cap.result_bytes = ceiling_bytes(&log_cap)
        .await
        .expect("log_result_cap returns at the ceiling");
    assert!(
        (RESULT_MAX_BYTES / 100 * 95..=RESULT_MAX_BYTES).contains(&log_cap.result_bytes),
        "log_result_cap is {} bytes",
        log_cap.result_bytes
    );
    inputs.push(log_cap);
    let cli_cap = cli_input("cli_json_cap", Set::Informational, 1_985_000).await;
    assert!(
        (CLI_OUTPUT_MAX_BYTES / 100 * 99..=CLI_OUTPUT_MAX_BYTES).contains(&cli_cap.cli_bytes()),
        "cli_json_cap is {} bytes",
        cli_cap.cli_bytes()
    );
    inputs.push(cli_cap);

    for input in &inputs {
        println!(
            "loader_bench input name={} set={} records={} result_bytes={} cli_bytes={} pad={}",
            input.name,
            input.set.name(),
            input.records,
            input.result_bytes,
            input.cli_bytes(),
            input.pad
        );
    }

    let mut largest: Option<(usize, &str)> = None;
    for input in &inputs {
        let peak = peak_heap_mib(input).await;
        println!(
            "loader_bench metric=peak_heap input={} unit=MiB value={}",
            input.name,
            mib_or_over(peak)
        );
        if input.set == Set::Decision {
            let peak = peak.unwrap_or_else(|| panic!("{} fails at the ceiling", input.name));
            if largest.is_none_or(|(best, _)| peak > best) {
                largest = Some((peak, &input.name));
            }
        }
    }
    let (peak, name) = largest.expect("the decision set is not empty");
    println!("loader_bench metric=largest_peak_heap input={name} unit=MiB value={peak}");

    let cap_mib = LOADER_MEMORY_LIMIT / MIB;
    let rule = [8, 16, 32, 64].into_iter().find(|mib| *mib >= 2 * peak);
    // A decision loader that fails at the ceiling has already panicked.
    let go = LOADER_MEMORY_LIMIT >= 2 * peak * MIB;
    println!(
        "loader_bench go={go} cap_mib={cap_mib} largest_peak_heap_mib={peak} rule_cap_mib={}",
        rule.map_or("none".to_owned(), |mib| mib.to_string())
    );
}
