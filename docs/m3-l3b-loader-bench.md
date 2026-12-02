# M3-L3b benchmark: the loader engine's heap cap

Part 1 of run #173. The result is **go**: the cap is 16 MiB, at least twice the largest peak heap of the decision set, which was 7 MiB. #166's remainder made the fixtures schema-valid and re-ran the bench: every peak was the same, and the decision stands (Re-run with schema-valid fixtures, below).

- **Command:** `sh tools/loader-bench` (exit 0, twice). It takes the large tier of the shared heavy-run lease (`heavy.sh`) itself, and both runs were started outside any other lease.
- **Commit:** 7c46ceb (the bench's final code). The first run used that code with `LOADER_MEMORY_LIMIT` temporarily set to 64 MiB; the second ran it as committed, at 16 MiB.
- **Date:** 2026-11-30.
- **Machine:** Apple M5 Pro, 18 cores, 64 GiB, macOS 27.2, aarch64-apple-darwin; rustc 1.98.1 (48a229cea 2026-09-01); release profile.

## Method

For each input the bench finds the smallest heap cap, at 1 MiB resolution, at which two runs on one fresh engine both return the result the loader gives at the 256 MiB ceiling. Since the re-run, a trial compares the result's SHA-256 with the ceiling result's; the first runs compared only its length. It checks the ceiling first, then bisects (0, 256) MiB. The time limit is 60 s, so only the heap decides. Each record-type loader's pad is tuned until a record is about 1,000 bytes of result (between 900 and 1,100). A decision loader that doesn't return at the ceiling stops the bench; since the re-run, so does a decision result that its record type's checks refuse, while an informational input that doesn't return there is reported as `value=>256`.

Bisection measures what the engine needs under its own cap. Reading the heap with QuickJS's `malloc_size` was not used: the post-run heap read is not a peak (docs/m2-s2-bench.md), and a peak hook would need a custom allocator, which means an `unsafe` trait that Combine's crates forbid. The bisected number can sit slightly below the peak seen at a roomy cap, because QuickJS collects under pressure; the 2x headroom absorbs that.

## Inputs

| Input | Set | Records | Result bytes | CLI bytes | Final pad |
| --- | --- | --- | --- | --- | --- |
| `minimal` | decision | 0 | 2 | 0 | 0 |
| `issue_500` | decision | 500 | 514,953 | 0 | 530 |
| `issue_1000` | decision | 1,000 | 1,030,454 | 0 | 530 |
| `pull_request_500` | decision | 500 | 516,843 | 0 | 500 |
| `pull_request_1000` | decision | 1,000 | 1,034,344 | 0 | 500 |
| `row_500` | decision | 500 | 498,761 | 0 | 9 |
| `row_1000` | decision | 1,000 | 1,001,261 | 0 | 9 |
| `log_500` | decision | 500 | 499,891 | 0 | 915 |
| `log_1000` | decision | 1,000 | 999,891 | 0 | 915 |
| `cli_json_1mb` | decision | 1,000 | 287,038 | 1,000,001 | 732 |
| `cli_json_2mb` | decision | 2,000 | 574,038 | 2,000,001 | 732 |
| `log_8mb_result` | informational | 8,000 | 8,006,891 | 0 | 915 |
| `cli_json_10mb` | informational | 9,900 | 2,841,338 | 9,900,001 | 732 |

`log_8mb_result` is within 7,500,000 and the 8,388,608-byte result cap (core/records/result.rs:16). `cli_json_10mb` is within the 10,000,000-byte CLI output cap. The two informational inputs are limits stated in SPEC, not part of the decision.

## Results

Peak heap, MiB: the smallest cap at which two runs return.

| Input | Set | Peak heap (MiB) |
| --- | --- | --- |
| `minimal` | decision | 1 |
| `issue_500` | decision | 2 |
| `issue_1000` | decision | 4 |
| `pull_request_500` | decision | 2 |
| `pull_request_1000` | decision | 4 |
| `row_500` | decision | 3 |
| `row_1000` | decision | 5 |
| `log_500` | decision | 2 |
| `log_1000` | decision | 3 |
| `cli_json_1mb` | decision | 4 |
| `cli_json_2mb` | decision | 7 |
| `log_8mb_result` | informational | 20 |
| `cli_json_10mb` | informational | 34 |

## Decision

- **P = 7 MiB**, from `cli_json_2mb` (about 2 MB of CLI JSON mapped to 2,000 `issue` records). The largest record-type loader was `row_1000` at 5 MiB.
- **C by D3:** the smallest of 8, 16, 32 and 64 MiB with C >= 2P = 14 MiB is **16 MiB**. `LOADER_MEMORY_LIMIT` is 16 MiB; the diagram check's `MEMORY_LIMIT` stays 64 MiB.
- **Known limits at 16 MiB:** a result near the 8 MiB result cap needs 20 MiB, and CLI output near the 10 MB cap needs 34 MiB. Each fails with `memory_limit`.
- **For the worker pool (part 2, applied there):** T = min(8, 256 MiB / 16 MiB) = 8 worker threads with given-up workers included, so N = `LOADER_WORKERS` = 4 and G = `ABANDONED_WORKERS_MAX` = 4. The worst-case heap T x C is 128 MiB; the worker stacks are 8 x 8 MiB = 64 MiB of reserved address space.
- **D4:** `OOM_MARGIN` stays 1 MiB. At 16 MiB it is 6.25% of the cap; a run that throws near its cap is at worst reported `memory_limit` and its runtime rebuilt.
- **Depth tests:** at 16 MiB the two tests that nest a result 200,000 deep ran out of heap before the stack, so they nest 20,000 deep, which still passes.

## Raw output

Every `loader_bench` line of each run, in order, as the run printed it. The header is printed on the same line as the test harness's `test loader_heap_benchmark ... `, so that prefix is left off it. For the `cli_json_*` inputs the pad is the length of the body string of each item.

First run, with `LOADER_MEMORY_LIMIT` temporarily at 64 MiB (`go=true` against that cap):

```
loader_bench header engine=rquickjs profile=release ceiling_mib=256 resolution_mib=1 runs_per_trial=2
loader_bench input name=minimal set=decision records=0 result_bytes=2 cli_bytes=0 pad=0
loader_bench input name=issue_500 set=decision records=500 result_bytes=514953 cli_bytes=0 pad=530
loader_bench input name=issue_1000 set=decision records=1000 result_bytes=1030454 cli_bytes=0 pad=530
loader_bench input name=pull_request_500 set=decision records=500 result_bytes=516843 cli_bytes=0 pad=500
loader_bench input name=pull_request_1000 set=decision records=1000 result_bytes=1034344 cli_bytes=0 pad=500
loader_bench input name=row_500 set=decision records=500 result_bytes=498761 cli_bytes=0 pad=9
loader_bench input name=row_1000 set=decision records=1000 result_bytes=1001261 cli_bytes=0 pad=9
loader_bench input name=log_500 set=decision records=500 result_bytes=499891 cli_bytes=0 pad=915
loader_bench input name=log_1000 set=decision records=1000 result_bytes=999891 cli_bytes=0 pad=915
loader_bench input name=cli_json_1mb set=decision records=1000 result_bytes=287038 cli_bytes=1000001 pad=732
loader_bench input name=cli_json_2mb set=decision records=2000 result_bytes=574038 cli_bytes=2000001 pad=732
loader_bench input name=log_8mb_result set=informational records=8000 result_bytes=8006891 cli_bytes=0 pad=915
loader_bench input name=cli_json_10mb set=informational records=9900 result_bytes=2841338 cli_bytes=9900001 pad=732
loader_bench metric=peak_heap input=minimal unit=MiB value=1
loader_bench metric=peak_heap input=issue_500 unit=MiB value=2
loader_bench metric=peak_heap input=issue_1000 unit=MiB value=4
loader_bench metric=peak_heap input=pull_request_500 unit=MiB value=2
loader_bench metric=peak_heap input=pull_request_1000 unit=MiB value=4
loader_bench metric=peak_heap input=row_500 unit=MiB value=3
loader_bench metric=peak_heap input=row_1000 unit=MiB value=5
loader_bench metric=peak_heap input=log_500 unit=MiB value=2
loader_bench metric=peak_heap input=log_1000 unit=MiB value=3
loader_bench metric=peak_heap input=cli_json_1mb unit=MiB value=4
loader_bench metric=peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench metric=peak_heap input=log_8mb_result unit=MiB value=20
loader_bench metric=peak_heap input=cli_json_10mb unit=MiB value=34
loader_bench metric=largest_peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench go=true cap_mib=64 largest_peak_heap_mib=7 rule_cap_mib=16
```

Final run, at 16 MiB:

```
loader_bench header engine=rquickjs profile=release ceiling_mib=256 resolution_mib=1 runs_per_trial=2
loader_bench input name=minimal set=decision records=0 result_bytes=2 cli_bytes=0 pad=0
loader_bench input name=issue_500 set=decision records=500 result_bytes=514953 cli_bytes=0 pad=530
loader_bench input name=issue_1000 set=decision records=1000 result_bytes=1030454 cli_bytes=0 pad=530
loader_bench input name=pull_request_500 set=decision records=500 result_bytes=516843 cli_bytes=0 pad=500
loader_bench input name=pull_request_1000 set=decision records=1000 result_bytes=1034344 cli_bytes=0 pad=500
loader_bench input name=row_500 set=decision records=500 result_bytes=498761 cli_bytes=0 pad=9
loader_bench input name=row_1000 set=decision records=1000 result_bytes=1001261 cli_bytes=0 pad=9
loader_bench input name=log_500 set=decision records=500 result_bytes=499891 cli_bytes=0 pad=915
loader_bench input name=log_1000 set=decision records=1000 result_bytes=999891 cli_bytes=0 pad=915
loader_bench input name=cli_json_1mb set=decision records=1000 result_bytes=287038 cli_bytes=1000001 pad=732
loader_bench input name=cli_json_2mb set=decision records=2000 result_bytes=574038 cli_bytes=2000001 pad=732
loader_bench input name=log_8mb_result set=informational records=8000 result_bytes=8006891 cli_bytes=0 pad=915
loader_bench input name=cli_json_10mb set=informational records=9900 result_bytes=2841338 cli_bytes=9900001 pad=732
loader_bench metric=peak_heap input=minimal unit=MiB value=1
loader_bench metric=peak_heap input=issue_500 unit=MiB value=2
loader_bench metric=peak_heap input=issue_1000 unit=MiB value=4
loader_bench metric=peak_heap input=pull_request_500 unit=MiB value=2
loader_bench metric=peak_heap input=pull_request_1000 unit=MiB value=4
loader_bench metric=peak_heap input=row_500 unit=MiB value=3
loader_bench metric=peak_heap input=row_1000 unit=MiB value=5
loader_bench metric=peak_heap input=log_500 unit=MiB value=2
loader_bench metric=peak_heap input=log_1000 unit=MiB value=3
loader_bench metric=peak_heap input=cli_json_1mb unit=MiB value=4
loader_bench metric=peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench metric=peak_heap input=log_8mb_result unit=MiB value=20
loader_bench metric=peak_heap input=cli_json_10mb unit=MiB value=34
loader_bench metric=largest_peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench go=true cap_mib=16 largest_peak_heap_mib=7 rule_cap_mib=16
```

## Re-run with schema-valid fixtures

The #178 review found that the fixtures weren't all schema-valid, and that a trial compared only the result's length. #166's remainder fixed both:

- `issue` pads `native_state` (4,096-byte cap) and `pull_request` pads `head`, instead of `title` (512-byte cap);
- the pull request's link uses the `fixes` relation instead of the unsupported `closes`;
- each row carries its 32 columns in `cells`, as `combine/row@1` requires;
- a trial compares the result's SHA-256;
- the bench checks every decision input's result at the ceiling against its record type.

A non-ignored test, `the_bench_fixtures_return_schema_valid_records`, checks each fixture's result the same way.

- **Command:** `sh tools/loader-bench` (exit 0), started outside any other lease; it took the large tier itself.
- **Code:** this branch's `tests/loader_bench.rs` (the #166 change), on main at 7cf11bf.
- **Date:** 2026-12-01. **Machine:** the same Apple M5 Pro, 18 cores, 64 GiB, macOS 27.2; rustc 1.98.1; release profile.

Only the result sizes of `pull_request_*` (one byte shorter per record: `fixes`) and `row_*` (the `cells` object) changed. Every peak is the same as before. P is still 7 MiB, from `cli_json_2mb`, and the cap stays 16 MiB.

```
loader_bench header engine=rquickjs profile=release ceiling_mib=256 resolution_mib=1 runs_per_trial=2
loader_bench input name=minimal set=decision records=0 result_bytes=2 cli_bytes=0 pad=0
loader_bench input name=issue_500 set=decision records=500 result_bytes=514953 cli_bytes=0 pad=530
loader_bench input name=issue_1000 set=decision records=1000 result_bytes=1030454 cli_bytes=0 pad=530
loader_bench input name=pull_request_500 set=decision records=500 result_bytes=516343 cli_bytes=0 pad=500
loader_bench input name=pull_request_1000 set=decision records=1000 result_bytes=1033344 cli_bytes=0 pad=500
loader_bench input name=row_500 set=decision records=500 result_bytes=503761 cli_bytes=0 pad=9
loader_bench input name=row_1000 set=decision records=1000 result_bytes=1011261 cli_bytes=0 pad=9
loader_bench input name=log_500 set=decision records=500 result_bytes=499891 cli_bytes=0 pad=915
loader_bench input name=log_1000 set=decision records=1000 result_bytes=999891 cli_bytes=0 pad=915
loader_bench input name=cli_json_1mb set=decision records=1000 result_bytes=287038 cli_bytes=1000001 pad=732
loader_bench input name=cli_json_2mb set=decision records=2000 result_bytes=574038 cli_bytes=2000001 pad=732
loader_bench input name=log_8mb_result set=informational records=8000 result_bytes=8006891 cli_bytes=0 pad=915
loader_bench input name=cli_json_10mb set=informational records=9900 result_bytes=2841338 cli_bytes=9900001 pad=732
loader_bench metric=peak_heap input=minimal unit=MiB value=1
loader_bench metric=peak_heap input=issue_500 unit=MiB value=2
loader_bench metric=peak_heap input=issue_1000 unit=MiB value=4
loader_bench metric=peak_heap input=pull_request_500 unit=MiB value=2
loader_bench metric=peak_heap input=pull_request_1000 unit=MiB value=4
loader_bench metric=peak_heap input=row_500 unit=MiB value=3
loader_bench metric=peak_heap input=row_1000 unit=MiB value=5
loader_bench metric=peak_heap input=log_500 unit=MiB value=2
loader_bench metric=peak_heap input=log_1000 unit=MiB value=3
loader_bench metric=peak_heap input=cli_json_1mb unit=MiB value=4
loader_bench metric=peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench metric=peak_heap input=log_8mb_result unit=MiB value=20
loader_bench metric=peak_heap input=cli_json_10mb unit=MiB value=34
loader_bench metric=largest_peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench go=true cap_mib=16 largest_peak_heap_mib=7 rule_cap_mib=16
```

## Re-run at the M3-L4 caps (run 157)

The result is **go=true**. M3-L4 cut the result cap to 983,040 bytes (960 KiB), the record cap to 8,192 bytes, a table to 1,000 records and CLI output to 2,000,000 bytes, and added a 1,000-point series cap. The decision set is unchanged and the heap cap stays 16 MiB; only the two informational inputs moved to the new caps.

- **Command:** `sh tools/loader-bench` (exit 0), run outside any heavy-run lease; it took the large tier itself.
- **Commit:** 7639899 (the code with the new caps; the bench's own code is part of it).
- **Date:** 2026-12-01.
- **Machine:** Apple M5 Pro, 18 cores, 64 GiB, macOS 27.2, aarch64-apple-darwin; rustc 1.98.1 (48a229cea 2026-09-01); release profile.

The informational inputs, replacing `log_8mb_result` and `cli_json_10mb`:

| Input | Set | Records | Result bytes | CLI bytes | Final pad | Peak heap (MiB) |
| --- | --- | --- | --- | --- | --- | --- |
| `log_result_cap` | informational | 953 | 952,891 | 0 | 915 | 3 |
| `cli_json_cap` | informational | 1,985 | 569,733 | 1,985,001 | 732 | 7 |

`log_result_cap` is within [95%, 100%] of `RESULT_MAX_BYTES` (983,040): 96.9%. `cli_json_cap` is within [99%, 100%] of `CLI_OUTPUT_MAX_BYTES` (2,000,000): 99.25%. The decision inputs and their peaks are identical to the final run at 16 MiB above (P = 7 MiB, from `cli_json_2mb`). This run predates #166's schema-valid fixtures (Re-run with schema-valid fixtures, above): it ran on the earlier fixtures, so its `pull_request_*` and `row_*` result sizes are the older ones. That change moved no peak. Its check of every decision input's result against its record type now skips the 1,000-record inputs, whose results (about 1 MB) are over the 960 KiB result cap; `the_bench_fixtures_return_schema_valid_records` still checks every fixture's records.

Known limits, updated: at 16 MiB a result at the 960 KiB result cap needs 3 MiB, and CLI output at the 2 MB cap needs 7 MiB, so both fit with margin. The earlier limits (a result near 8 MiB needing 20 MiB, CLI output near 10 MB needing 34 MiB) no longer apply, because those inputs can't reach the loader any more.

Every `loader_bench` line of the run, in order (the header's test-harness prefix left off):

```
loader_bench header engine=rquickjs profile=release ceiling_mib=256 resolution_mib=1 runs_per_trial=2
loader_bench input name=minimal set=decision records=0 result_bytes=2 cli_bytes=0 pad=0
loader_bench input name=issue_500 set=decision records=500 result_bytes=514953 cli_bytes=0 pad=530
loader_bench input name=issue_1000 set=decision records=1000 result_bytes=1030454 cli_bytes=0 pad=530
loader_bench input name=pull_request_500 set=decision records=500 result_bytes=516843 cli_bytes=0 pad=500
loader_bench input name=pull_request_1000 set=decision records=1000 result_bytes=1034344 cli_bytes=0 pad=500
loader_bench input name=row_500 set=decision records=500 result_bytes=498761 cli_bytes=0 pad=9
loader_bench input name=row_1000 set=decision records=1000 result_bytes=1001261 cli_bytes=0 pad=9
loader_bench input name=log_500 set=decision records=500 result_bytes=499891 cli_bytes=0 pad=915
loader_bench input name=log_1000 set=decision records=1000 result_bytes=999891 cli_bytes=0 pad=915
loader_bench input name=cli_json_1mb set=decision records=1000 result_bytes=287038 cli_bytes=1000001 pad=732
loader_bench input name=cli_json_2mb set=decision records=2000 result_bytes=574038 cli_bytes=2000001 pad=732
loader_bench input name=log_result_cap set=informational records=953 result_bytes=952891 cli_bytes=0 pad=915
loader_bench input name=cli_json_cap set=informational records=1985 result_bytes=569733 cli_bytes=1985001 pad=732
loader_bench metric=peak_heap input=minimal unit=MiB value=1
loader_bench metric=peak_heap input=issue_500 unit=MiB value=2
loader_bench metric=peak_heap input=issue_1000 unit=MiB value=4
loader_bench metric=peak_heap input=pull_request_500 unit=MiB value=2
loader_bench metric=peak_heap input=pull_request_1000 unit=MiB value=4
loader_bench metric=peak_heap input=row_500 unit=MiB value=3
loader_bench metric=peak_heap input=row_1000 unit=MiB value=5
loader_bench metric=peak_heap input=log_500 unit=MiB value=2
loader_bench metric=peak_heap input=log_1000 unit=MiB value=3
loader_bench metric=peak_heap input=cli_json_1mb unit=MiB value=4
loader_bench metric=peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench metric=peak_heap input=log_result_cap unit=MiB value=3
loader_bench metric=peak_heap input=cli_json_cap unit=MiB value=7
loader_bench metric=largest_peak_heap input=cli_json_2mb unit=MiB value=7
loader_bench go=true cap_mib=16 largest_peak_heap_mib=7 rule_cap_mib=16
```
