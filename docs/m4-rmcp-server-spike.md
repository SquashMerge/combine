# Spike #271: should the MCP server move to `rmcp`?

Issue #271, run on 2026-12-10, against `rmcp` **3.13.0** (released 2026-12-09, the newest on crates.io that day) and the server as it stands at rev 101 (`crates/combined/src/mcp_server/`, `crates/combined/src/rpc/mcp_channel.rs`, `crates/combined/src/rpc/server/mcp_events.rs` and the `mcp` frame handling in `rpc/server.rs`).

- **Method:** reading `rmcp` 3.13.0's source as published on crates.io, its changelog and rust-sdk PR #1049, and a throwaway prototype (below) built outside the workspace in a scratch directory and deleted afterwards. No production code changed. Nothing talked to a herdr-core or to an installed daemon.
- **Result: stay.** `rmcp` can be fed whole messages without a byte stream, so D7's first reason no longer holds as written. But almost every behaviour on #271's list has to be kept outside `rmcp` or worked around in front of it, two of them (exact id echo and parsing without a JSON tree) can't be kept inside `rmcp`'s own typed parser without a fork. A port could avoid the fork only by keeping Combine's parser in front of `rmcp` and building its typed messages from it, which keeps most of the code the port was meant to remove. And the port would add more glue than it removes, on top of a crate that ships about once a week. The server stays hand-written.

## Answers

| Question | Answer |
| --- | --- |
| 1. Message-at-a-time adapter | **Yes, mechanically.** `Transport<RoleServer>` sends and receives typed messages (`ServerJsonRpcMessage`, `ClientJsonRpcMessage`), and `SinkStreamTransport::new(sink, stream)` (or a `(Sink, Stream)` pair through `IntoTransport`) takes any message sink and stream. `serve_directly(handler, transport, None)` skips the startup handshake (it doesn't make the server stateless: see section 1). The prototype served whole frames from an in-memory channel this way. **But** the adapter, not `rmcp`, parses each frame, and `rmcp`'s typed parse builds a JSON tree. #1049's bound applies only to `AsyncRwTransport` (byte streams) and is in 3.6.0 (2026-10-19) and later. |
| 2. Each behaviour | Two eras per request: **workaround** (`serve_directly`, plus pre-checks for Combine's texts). Caps: **workaround** (keep Combine's pre-scan in the adapter); "no JSON tree": **fork** of `rmcp`'s parser, or keep Combine's parser in the adapter. Id echo as written: **fork** of the parser, or a synthetic-id remap in the adapter. Tool thread and 16-place queue: **kept outside** (`rmcp` runs every request at once). Cancellation: **kept outside**. Space pin: **as is**, in Combine's code. Skills: **as is**, with different error texts. Events: **kept outside** (custom requests; the flush and the in-flight rule are the server loop's). Error texts: **workaround** per text, several only by pre-empting `rmcp`. Audit lines: **as is** (Combine's own). See section 2. |
| 3. Size | Removes roughly 300 to 500 of the 5,259 production lines in the table in section 3 (4,614 in `mcp_server/`, plus `rpc/mcp_channel.rs` and `rpc/server/mcp_events.rs`; the `mcp` frame handling in `rpc/server.rs` isn't counted) (reply building, era shaping, dispatch); adds an estimated 500 to 650 lines of glue (adapter, id remap, text pre-checks, sync bridge). Removes no tests: the 14 top-level `mcp_*.rs` test files (16 Rust files and 12,779 lines with `mcp_era/mod.rs` and `mcp_support/mod.rs`) and `mcp_e2e.rs` (976 lines) pin the wire and stay. `rmcp` with `server` is 61 crates; 24 crate names are new to `combined`'s graph, or 9 once #224 has brought the client in (`schemars` 1.x and its derive, `uuid`, `ref-cast`, `dyn-clone`, `pastey`, `getrandom` 0.4). See section 3 for build time. |
| 4. Risk to M4 | **High for no gain.** M1 #223 is mid-build in `mcp_server/` (`list_sources`), E4 #245 changes `events/list`, the plugin topics and list-changed notifications at flush, and M2 #224 pins `rmcp` exactly for the client. A port would conflict with #223 and #245 file by file, and would tie every client bump to a re-check of the server's wire texts. |
| 5. Recommendation | **Stay.** No partial step either: sharing `rmcp`'s model types brings the same id and tree problems without the dispatch. Revisit only on the triggers in "Recommendation". |

## 1. A message-at-a-time adapter

### The transport traits in 3.13.0

`src/transport.rs`:

```rust
pub trait Transport<R>: Send where R: ServiceRole {
    type Error: std::error::Error + Send + Sync + 'static;
    fn send(&mut self, item: TxJsonRpcMessage<R>)
        -> impl Future<Output = Result<(), Self::Error>> + Send + 'static;
    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<R>>> + Send;
    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
```

- The unit is a typed message, not bytes. `IntoTransport` is implemented for a `Transport`, for a `(Sink, Stream)` pair or a type that is both, for `AsyncRead + AsyncWrite`, and for a `Worker`.
- `transport::sink_stream::SinkStreamTransport::new(sink, stream)` takes a `Sink<ServerJsonRpcMessage>` and a `Stream<Item = ClientJsonRpcMessage>`. Its own docs aim it at "a duplex object stream, such as a websocket connection": exactly the `mcp` frame case.
- `transport::OneshotTransport` serves one message and closes; the streamable HTTP server uses it for stateless requests.

So D7's first reason ("`rmcp`'s transports carry byte streams, not whole-message frames") was true of the stdio and child-process transports it looked at, and is not true of `rmcp` as a whole today. No byte-stream detour is needed: the adapter turns each frame's text into a `ClientJsonRpcMessage` and each `ServerJsonRpcMessage` into one frame.

### The lifecycle

`serve_server` (`src/service/server.rs`, `serve_server_with_ct_inner`) commits a session to one lifecycle on its first committing request: `initialize`, or the first request with complete 2026-07-28 `_meta`. Before that, a legacy request that isn't `initialize` or `ping` is answered with a missing-metadata error and the session keeps waiting. Combine answers a legacy `tools/list` with no `initialize` first (Agent integration, Legacy: "it needn't come first").

A `server/discover` request is a bootstrap probe there: it is answered, and the session stays open to either lifecycle until `initialize` or the first supported non-discover request with complete inline metadata commits it.

`serve_directly(service, transport, None)` (`src/service.rs`) starts the service loop without that handshake, and the prototype confirms it works over a sink and a stream. It does not by itself make the server stateless the way Combine is ("never stored"):

- **`initialize` still stores state.** The default `ServerHandler::initialize` (`src/handler/server.rs`) calls `context.peer.set_peer_info(...)`, and `RequestContext::protocol_version` (`src/service.rs`) falls back to that saved version for any later request without a valid inline one. The adapter must intercept `initialize`, or the handler must override it without storing peer info.
- **Versions are refused, not read as legacy.** `validate_request_meta` refuses a `_meta` version that `supported_protocol_versions` doesn't list, rather than treating every request that isn't 2026-07-28 as legacy. A supported older version in `_meta` runs as legacy in `rmcp`, where Combine's modern check refuses it.
- **`server/discover` always needs inline metadata,** even in direct mode.

So `serve_directly` gives per-request eras only once the adapter gates methods and versions under Combine's per-request rules before `rmcp` sees them.

### Where the bounds go

- **#1049** ("fix(transport): bound the incoming line buffer in AsyncRwTransport", merged 2026-10-14, in **3.6.0**, released 2026-10-19) bounds `AsyncRwTransport::receive`: an over-long line is dropped and logged, default 16 MiB, `with_max_line_length` to change it. It doesn't touch `SinkStreamTransport`, which receives messages already parsed. On the frame path the bound is the adapter's job, before it parses, which is where Combine's 1 MiB and depth-64 scan already sit.
- **The typed parse builds a tree.** `JsonRpcMessage`'s `Deserialize` (`src/model.rs`, `from_buffered_deserializer`) is an untagged enum over `#[serde(flatten)]` shape checks, so serde buffers the whole message into its private `Content` tree before choosing a variant. Under that, `CustomRequest.params` and `CustomNotification.params` are `serde_json::Value`, `CallToolRequestParams.arguments` is a `JsonObject` (`Map<String, Value>`), and `NumberOrString`'s `Deserialize` goes through a `Value`. Memory is still bounded by the adapter's 1 MiB cap times serde's per-node overhead, but SPEC's "into fixed types and never a JSON tree" can't hold. Keeping it inside `rmcp`'s parse needs a fork of the model's deserializers. Without a fork, the adapter would keep Combine's own envelope parse, build `rmcp`'s typed messages from it, and pass the raw `arguments` text and the id's text alongside (for example in the request's extensions). That keeps the bounds and the echo, but it also keeps the parsing code the port was meant to remove.
- **Depth.** serde_json's recursion limit (128) is the only depth bound on `rmcp`'s parse. Combine's scan (64) runs first in the adapter.

## 2. Each behaviour on #271's list

| Behaviour (SPEC, Agent integration) | In `rmcp` 3.13.0 | Verdict |
| --- | --- | --- |
| **Two eras, per request, never stored** | `serve_directly` skips the handshake, but `initialize` still stores peer info and unsupported `_meta` versions are refused (section 1). Other differences: `rmcp` reads a `null` `protocolVersion` as absent, so legacy, where Combine answers `-32602` `… must be a string`; `rmcp`'s missing-capabilities text is `request _meta is missing or has malformed required fields: …` where Combine's is `Invalid params: io.modelcontextprotocol/clientCapabilities is required`; `-32022`'s `requested` isn't clipped to 128 bytes. A modern `ping` gets `-32601` with the message `ping`, not `Method not found: ping`. `rmcp` adds `ttlMs: 0, cacheScope: "private"` to a list or read result that sets no hints (`fill_missing_cache_hints`), and its struct order decides where `resultType` and `_meta` fall. | **Workaround:** keep `era.rs`'s checks in the adapter and answer refusals before `rmcp` sees them; intercept `initialize`; set every hint explicitly. |
| **Caps: 1 MiB, depth 64, id 1 KiB** | No cap on the sink/stream path (#1049 is byte-stream only). Ids: `NumberOrString` is `Number(i64)` or `String(Arc<str>)`. | **Workaround** for size and depth (pre-scan, as today). **Fork** of `rmcp`'s parser for "no JSON tree", or keep Combine's parser in the adapter (above). The id cap is a pre-check. |
| **Ids echoed byte for byte; `1`, `1.0` and `1e0` are three ids; a lone-surrogate string id runs** | `NumberOrString::deserialize` folds `1.0` and `1e0` into `Number(1)` and the reply says `1`; refuses a number over `i64::MAX` or with a fraction, so the whole message fails to parse; decodes a string and re-encodes it, so `"ab"` comes back as `"ab"`; serde_json refuses a lone surrogate, so that request can't be parsed at all. | **Fork** of the parser, or a remap in the adapter: replace every id with a synthetic integer, keep a table back to the id's text, and splice the text into each reply. That is new state per channel, and it has to cover cancels and stream notifications too. |
| **One request at a time on the channel's thread, 16 waiting places** | `serve_inner` spawns every request as its own task (`spawn_service_task`), with no limit and no queue. Handlers are `async` on tokio. Combine's `PanelApi` blocks (`blocking_recv` in `rpc/panel_calls.rs`, `thread::sleep` in the create wait in `calls.rs`), and tokio's `blocking_recv` panics inside an async context, so each call needs `spawn_blocking` or a hand-off to a thread. | **Kept outside:** `Queue` in `mcp_channel.rs` stays, and the adapter hands `rmcp` one request at a time, so `rmcp`'s concurrency goes unused. |
| **Cancellation** | `rmcp` handles `notifications/cancelled` in the service loop: it cancels the request's `CancellationToken` and drops its reply when it comes (`local_ct_pool`; "dropping response for cancelled request"). The handler runs on unless it watches the token. That matches Combine's "the running call runs to its end, only its reply is dropped". It has no notion of a waiting request, since nothing waits. Ids are matched as `NumberOrString`, so `1` and `1.0` cancel each other, and a plain request that reuses an in-flight id loses its reply (the first reply removes the token, and the second is dropped as cancelled), where Combine answers both. | **Kept outside:** the server loop's `prescan` must still consume every cancel before it is queued, so it works on a full queue; `rmcp` never sees one. |
| **Per-request space pin (rev 77)** | Nothing in `rmcp` either helps or hinders: `ChannelSpace::pin` runs at the start of each handled request in Combine's code. | **As is.** |
| **Skills (#176)** | 3.13.0 models `skills/list` and `skills/get` (`ListSkillsRequest`, `GetSkillRequest`) and checks the result before sending (`validate_skills`, URI match). A `skills/get` URI that isn't a `SKILL.md` gets `rmcp`'s `"<uri> is not the uri of a SKILL.md"` before the handler runs; Combine's is `No skill is served at <uri>`, cut to 256 bytes. | **As is** for the happy path; **workaround** for the texts. |
| **Events (#176): `events/*`, in-flight `-32600`, flush** | No events extension in 3.13.0: `events/list`, `events/poll` and `events/stream` arrive as `CustomRequest` with `Value` params. An `events/stream` handler can call `peer.send_notification`, but notifications then go through `rmcp`'s sink as they are made, so Combine's flush rules (built at flush, only for an idle writer, at most 1 MiB, after the connection's replies, never queued) can't apply. The in-flight rule needs the waiting and running ids, which only Combine's queue has. | **Kept outside:** `events.rs`, `mcp_events.rs` and the server loop's stream table stay; the stream is opened by the loop as today, and `rmcp` would see only the hand-off. |
| **Exact error texts** | Every refusal `rmcp` makes before the handler has its own text: method not found is the bare method name; a `tools/call` whose params object doesn't parse is `invalid parameters for tools/call` with `data` `{ detail }` (`validate_peer_request`), and one whose params aren't an object fails the whole typed parse (the prototype got `unrecognized JSON-RPC message`, which the adapter must answer), where Combine has `Invalid params: params must be an object with a name`, `name is required` and `Unknown tool: …`. The frame-fit rule (`-32603 … larger than one frame`, keeping the id) needs the reply's encoded size, which only the adapter's sink sees. | **Workaround:** pre-check in the adapter for each refusal, and rewrite oversized replies in the sink. |
| **Audit lines** | `rmcp` logs through `tracing` and writes nothing Combine's audit needs; the audit lines are written by Combine's tool and stream code. | **As is.** |

## 3. Size

### What would go, and what would come

Production lines today (excluding `#[cfg(test)]` modules):

| File | Lines | Under a port |
| --- | --- | --- |
| `mcp_server/calls.rs` | 2,391 | Stays: the tools, their argument types (`deny_unknown_fields`, read from `RawValue`) and results. With `rmcp` the arguments would arrive as a `JsonObject` and be written back to text to keep the fixed-type parse. |
| `mcp_server/events.rs` | 587 | Stays (no events extension in `rmcp`). |
| `mcp_server/mod.rs` | 449 | Dispatch replaced by a `ServerHandler` impl of similar size; `McpServer`, `ChannelSpace` and the options stay. |
| `mcp_server/jsonrpc.rs` | 220 | Bounds and fit rule stay; about 80 lines of reply building could go. |
| `mcp_server/era.rs` | 192 | Checks stay (texts); result shaping (about 50 lines) could go. |
| `mcp_server/skills.rs`, `resources.rs`, `tools.rs` | 513 | Could map to `rmcp`'s `Skill`, `Resource` and `Tool` types; the content and digests stay. |
| `mcp_server/cancel.rs` | 137 | Stays (the server loop's prescan). |
| `mcp_server/api.rs`, `audit.rs` | 125 | Stay. |
| `rpc/mcp_channel.rs` | 505 | Stays (queue, thread, `SpacePanels`). |
| `rpc/server/mcp_events.rs` | 140 | Stays. |

Best case, 300 to 500 lines go. The glue a port needs:

- the frame adapter: frame text to `ClientJsonRpcMessage` after the existing bounds, `ServerJsonRpcMessage` to a frame with the fit rule (about 150 lines);
- the id remap (about 100);
- pre-checks that keep Combine's texts ahead of `rmcp`'s, which is most of `era.rs` and the `tools/call` checks moved, not removed (about 150);
- the bridge from async handlers to the blocking panel API (about 100);
- the `ServerHandler` impl and the conversions to and from `rmcp`'s model (about 150).

That is roughly 500 to 650 lines added for 300 to 500 removed: the server grows.

### Tests

None go. The protocol suites (`tests/mcp_server.rs`, `mcp_channel.rs`, `mcp_events.rs`, `mcp_event_streams.rs`, `mcp_skills.rs` and the others: 14 top-level `mcp_*.rs` files, or 16 Rust files and 12,779 lines with `mcp_era/mod.rs` and `mcp_support/mod.rs`, plus `crates/combine/tests/mcp_e2e.rs` at 976) assert the wire byte for byte and are what would prove a port changed nothing. The test lines that name `-32600` (18), `-32602` (23), `-32601` (9) or `-32022` (4), counted by grep, and the id-echo cases are the first that would need checking, and many would fail against `rmcp`'s defaults until the workarounds above are written.

### Dependencies

`rmcp = "=3.13.0"`, `default-features = false`, `features = ["server"]` (which turns on `transport-async-rw`, `schemars`, `pastey` and `uuid`):

- 61 crates in `rmcp`'s own graph (normal and build edges).
- 24 crate names new to `combined`'s current graph of 93: `rmcp`, `schemars` 1.2.3, `schemars_derive`, `serde_derive_internals` 0.30, `dyn-clone`, `ref-cast`, `ref-cast-impl`, `indexmap`, `jiff` 1.x, `jiff-core`, `once_cell`, `pastey`, `thiserror` 2, `thiserror-impl`, `tinyvec`, `tokio-util`, `tracing`, `tracing-attributes`, `tracing-core`, `unicode-general-category`, `unicode-normalization`, `uuid`, `getrandom` 0.4 and `futures-macro` (`rmcp` takes `futures` with default features).
- Once M2 #224 has added `rmcp` for the client (`client`, `transport-async-rw`, streamable HTTP with `reqwest`), the server feature adds 9 of those: `schemars`, `schemars_derive`, `serde_derive_internals`, `dyn-clone`, `ref-cast`, `ref-cast-impl`, `uuid`, `pastey` and `getrandom` 0.4.
- `rmcp` 3.13.0 is 64,958 lines of Rust source; `src/model.rs` alone is 6,710.
- Cadence: 15 releases from 3.2.0 (2026-08-31) to 3.13.0 (2026-12-09), about one a week, several with model changes. SPEC pins `rmcp` exactly, so every bump the client takes would need the server's wire texts re-checked.

Build time, indicative only: the prototype's debug build (89 units, `rmcp`'s graph plus tokio and serde_json) took 10.9 s wall, with `rmcp` itself 4.6 s, its longest unit, ahead of tokio (3.5 s). It ran in the shared medium lane with `sccache`, so most of the other crates were cache hits and the figure is no isolated measurement. A release build and a cold cache would be slower. The point stands without a precise number: `rmcp` would be the largest new crate in the daemon's build.

## 4. Risk to M4

- **M1 #223** (open, mid-build) touches `mcp_server` for `list_sources`' MCP sources, besides `model/cli_settings.rs`, `core/sources.rs` and the CLI. A port rewrites the dispatch that #223 edits.
- **M2 #224** (open) builds the client on `rmcp`, pinned exactly, in `adapters/sources/`, and decides whether its caps can be set (with a hand-written fallback). Until #224 lands, the server can't even assume `rmcp` is in the graph. After it, one pin would serve two roles with different needs: the client wants the newest transport fixes, the server wants its wire texts frozen.
- **E4 #245** (open) makes `events/list` per space, paged and read through the server loop, adds plugin topics to `events/poll` and `events/stream`, and sends `notifications/events/list_changed` at flush. All of it is in the code a port would keep outside `rmcp`, but a port in flight at the same time would conflict with it in `mod.rs`, `events.rs` and the loop.
- The arch rules would change too: `rmcp` (and `tracing`, `schemars`) in the daemon's entry layer is a reviewed architecture-table, `guard.toml` and trellis change, as #224 already notes for the client.

None of this is on M4's critical path, and the port buys no feature. The risk is all cost.

## Prototype

A throwaway crate in a scratch directory outside the repository (`[workspace]` of its own, `CARGO_TARGET_DIR` under `combine-targets/spike-271`, deleted afterwards), pinned exactly:

```toml
rmcp = { version = "=3.13.0", default-features = false, features = ["server"] }
tokio = { version = "=1.54.1", features = ["macros", "rt-multi-thread", "sync", "time"] }
serde_json = { version = "=1.0.154", features = ["raw_value"] }
futures = { version = "=0.3.34" }
```

### What it is

- **Frames in.** A `tokio::sync::mpsc` channel of `String`s stands for incoming `mcp` frames. An adapter task applies Combine's 1 MiB cap and depth-64 scan (the same byte scan as `nests_deeper_than`), then `serde_json::from_str::<ClientJsonRpcMessage>`. It answers anything it refuses itself, and passes the typed message on.
- **Frames out.** A `futures::sink::unfold` serializes each `ServerJsonRpcMessage` to one string on a second channel, which stands for outgoing frames.
- **Serving.** The two ends go to `SinkStreamTransport::new(sink, stream)`, served with `serve_directly(handler, transport, None)`.
- **The handler.** A `ServerHandler` that lists one tool, `slow` (it sleeps 300 ms and logs its start, end and whether its token was cancelled), answers `events/poll` and `events/stream` through `on_custom_request`, and supports the four legacy versions and 2026-07-28.

The core, abridged:

```rust
let stream = futures::stream::unfold(typed_rx, |mut rx| async move {
    rx.recv().await.map(|m| (m, rx))
}).boxed();
let sink = Box::pin(futures::sink::unfold(frames_out, |tx, m: ServerJsonRpcMessage| async move {
    tx.send(serde_json::to_string(&m).map_err(std::io::Error::other)?)
        .await.map_err(std::io::Error::other)?;
    Ok::<_, std::io::Error>(tx)
}));
let _service = serve_directly(handler, SinkStreamTransport::new(sink, stream), None);
```

### What it showed

Each line is the frame sent, then the frame that came back. `(adapter)` marks a message `rmcp`'s typed parse refused, which the adapter has to answer itself.

| Case | Sent | Came back | Combine today |
| --- | --- | --- | --- |
| Legacy, no `initialize` first | `{"jsonrpc":"2.0","id":1,"method":"tools/list"}` | the tool list, legacy shape | same |
| Modern `tools/list` | `_meta` with 2026-07-28 and `clientCapabilities` | `{"resultType":"complete","ttlMs":0,"cacheScope":"private","tools":[…]}`: hints filled as `0`/`private`, no `_meta.serverInfo` | `ttlMs` 3,600,000, `cacheScope` `public`, `_meta` with `serverInfo` last |
| Legacy `ping` | | `{"result":{}}` | same |
| Modern `ping` | | `-32601`, message `ping` | `-32601`, `Method not found: ping` |
| Id `1.0` | `"id":1.0` | `"id":1` | `"id":1.0` |
| Id `1e0` | `"id":1e0` | `"id":1` | `"id":1e0` |
| Escaped string id | `"id":"\u0061b"` | `"id":"ab"` | `"id":"\u0061b"` |
| Id over `i64` | `"id":12345678901234567890` | (adapter) `unrecognized JSON-RPC message` | runs, id echoed |
| Lone-surrogate id | `"id":"\ud800"` | (adapter) `unexpected end of hex escape …` | runs, can't be cancelled |
| `protocolVersion: null` | | answered as legacy | `-32602` `… must be a string` |
| Unsupported version | `2099-01-01` | `-32022` `Unsupported protocol version`, `data` `{requested, supported}` | same code and message, `requested` clipped to 128 bytes |
| No `clientCapabilities` | | `-32602` `request _meta is missing or has malformed required fields: io.modelcontextprotocol/clientCapabilities` | `-32602` `Invalid params: io.modelcontextprotocol/clientCapabilities is required` |
| `tools/call` with `params: [1]` | | (adapter) `unrecognized JSON-RPC message` | `-32602` `Invalid params: params must be an object with a name` |
| Unknown method | `prompts/list` | `-32601`, message `prompts/list` | `-32601`, `Method not found: prompts/list` |
| `method` twice | `{"jsonrpc":"2.0","id":7,"method":"tools/list","method":"ping"}` | (adapter) `unrecognized JSON-RPC message` | `-32600` `Invalid Request: duplicate field …`, `"id":7` (the id is salvaged; a notification with no id gets `null`) |
| `jsonrpc: "1.0"` | | (adapter) `unrecognized JSON-RPC message` | `-32600` `jsonrpc must be "2.0"`, id echoed |
| `events/poll` | modern | reached `on_custom_request`, answered | same route, Combine's own handler |
| Depth 65 | | refused by the adapter's scan before `rmcp` | same |

Concurrency and cancellation: four `tools/call` sent back to back (ids 20 to 23), then cancels for 21 (running) and 23:

```
[tool slow id=21 ran 2789..3195 ms, cancelled=true]
[tool slow id=20 ran 2789..3195 ms, cancelled=false]
[tool slow id=23 ran 2789..3195 ms, cancelled=true]
[tool slow id=22 ran 2789..3195 ms, cancelled=false]
<- {"jsonrpc":"2.0","id":20,"result":{"content":[{"type":"text","text":"done"}],"isError":false}}
<- {"jsonrpc":"2.0","id":22,"result":{"content":[{"type":"text","text":"done"}],"isError":false}}
peak concurrent tool calls: 4
```

All four ran at once, and both cancelled calls ran to their end with only their replies dropped. Under Combine's rules they run one at a time, and 23, still waiting when its cancel came, is dropped unrun and writes no audit line.

`events/stream` as a custom request: the handler's three `peer.send_notification` calls went straight out as frames while the request stayed open, and a cancel for its id ended it with no reply. Those notifications were sent as they were made, not at a flush, and nothing told the handler whether the connection's writer was idle. That is why the stream has to stay in the server loop.

### Findings

1. Q1 holds: `rmcp` serves whole messages with no byte stream. `serve_directly` skips the handshake, and gives per-request eras once the adapter handles `initialize` and gates versions itself.
2. Everything Combine is strict about, it isn't. The adapter has to answer every message the typed parse refuses, and must pre-empt `rmcp`'s own refusals to keep Combine's texts.
3. Id text is lost at parse, so the exact echo needs a remap or a fork.
4. `rmcp`'s concurrency and cancellation model is the opposite of the channel's queue, so the queue stays in front.

## Recommendation

**Stay.** The server remains hand-written (D7). The revised reasons:

1. `rmcp` can take whole messages (`SinkStreamTransport`, `serve_directly`; both already existed by 0.8.5), so "its transports carry byte streams" no longer holds. But its typed parse builds a JSON tree and re-encodes ids, so SPEC's bounds (no tree, ids echoed as written, three distinct number ids) can't be kept inside that parser without a fork. Keeping Combine's parser in front instead keeps the code a port would remove.
2. The behaviours that make the server Combine's (the one-at-a-time thread and its queue, cancellation before queueing, the in-flight rule, event streams built at flush, the exact texts) all live outside `rmcp` under a port, so it removes little and adds more glue than it removes.
3. One exactly pinned, fast-moving crate would then gate both the client and the server.

**No partial step.** Sharing `rmcp`'s model types alone keeps problem 1 and gains nothing over today's fixed types. The client (#224) uses `rmcp`; the server doesn't, and the two share no code.

**Revisit** only if one of these happens: `rmcp`'s model can carry an id's raw text and parse params without a `Value` (a `RawValue` or borrowed mode); the MCP revision after 2026-07-28 changes enough of the base protocol that tracking it by hand costs more than these workarounds; or Combine needs a second server transport (HTTP, say) that `rmcp` would supply.
