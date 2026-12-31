# Streaming

A plugin panel whose type produces `combine/log@1` can tail a live source instead of re-running. A chart or a table can too: see [the end](#a-chart-or-a-table).

## A log

- The source is a CLI allowlist entry with `"mode": "stream"` in the host's `settings.json`. Only the user adds and approves entries. Name the label in your plugin's `capabilities.cli`. A stream entry has no `output`, `timeout_ms` or `ttl_ms`.
- In `load`, call `ctx.cli.stream(label, args)` once. It returns nothing and starts nothing. When `load` succeeds, its result is the base that the stream's lines are appended to: return a snapshot (often the last lines, read with a run entry) or `ok("combine/log@1", [])`.
- Optionally `export async function onLines(ctx, lines)`. `lines` is an array of up to 100 `{ at, text }`, oldest first: `at` is when the daemon read the line, and `text` is the line with control characters escaped as `\uXXXX`, cut at 4 KiB. Return an array of at most 100 `combine/log@1` records. It has 100 ms and `ctx.params`; `ctx.cli.run` answers `not_approved` and `ctx.cli.stream` throws. Without `onLines`, each line becomes `{ at, text }`.
- Use one mapping function in both `load` (on the snapshot) and `onLines`. In `run_loader`, `ctx.cli.stream` throws a `TypeError`: wrap it in `try`/`catch` there.
- Test `onLines` with `run_loader`: give `type` "combine/log@1" and `lines`, 1 to 100 sample lines as strings without line ends. It runs only `onLines` on them, made `{ at, text }` as in a stream, under the same 100 ms, and answers the records it returns. What a stream would drop fails: `invalid_output` for a return value that isn't an array of at most 100 valid records (or `undefined`), `loader_error` for a throw, and `time_limit` past 100 ms.
- A failing `onLines` appends nothing, and its lines count as dropped, which the panel shows.
- The command restarts after it exits, and what it prints again is appended again. Prefer `tail -n 0 -F`, `kubectl logs -f --since=…` and line-buffered flags (`stdbuf -oL`, `--line-buffered`).
- A streaming panel usually has no `refresh`: each `load` replaces the result and restarts its appends.
- The process runs only while the panel is trusted, its source approved, and the panel in a layout a client watches.

## A chart or a table

The type produces `combine/series@1` or `combine/row@1`, with no `paging`, `kind` or `selection`. What a log needs of its source and its command holds here too.

- `onLines` is required. For a chart with `x_axis` `time` return the new points, newer than those before: an older one is left out. For a category chart or a table return all bars or rows each time; `[]` empties it. Return `undefined` for no change.
- `ctx.cli.stream(label, args, { window_secs: 600 })` keeps the last 10 minutes of a time chart (10 to 86400). Without it the newest 1,000 points stay.
- Print one whole line of JSON per update, at most 64 KiB, about once or twice a second. A program that prints many small lines loses some: 20 a second are read, and `onLines` runs at most twice a second with up to 40 `{ at, text }`, `text` as it was printed.
- Return at most 1,000 records and 63 KiB of JSON. Every row needs a `key`.
- `load` still returns the first records, or `[]`. A new `load` starts from its own records and goes on with the stream.
- Test with `run_loader`: the panel's `type`, its `columns` or `x_axis`, and 1 to 40 `lines`.

## Its state

`panel_status` shows the stream in `run.stream`: its state (running, restarting, waiting for a place, stopped, or a reload asked for or backing off), its label, when the command started, records appended (for a table or a category chart: how often it was replaced), lines dropped, and in `points_skipped` a time chart's points left out as older than its newest one or in another unit. A single point in the future leaves out all that follow it.
