# Combine

<img src="docs/brand/combine-mark.svg" alt="" width="144" height="144">

Combine is one desktop window over the [herdr-core](https://github.com/herdrdev/herdr-core) agent terminals on each of your machines, plus the panels your agents build next to them: diagrams, tables, logs and views of the tools they use. It is named for the combine harvester and for the verb: it combines every agent terminal, and the views agents build around them, into one window.

A small daemon on each agent host owns the terminals, the agents' MCP server and the panel loaders. The desktop app is a client that reaches each daemon over SSH, or over a Unix socket on the same machine. The daemon opens no network port.

## Install

Combine runs on macOS (Apple silicon and Intel) and Linux (x86_64 and arm64). Releases are on the [releases page](https://github.com/SquashMerge/combine/releases); [docs/install.md](docs/install.md) covers herdr-core, the daemon and CLI, running the daemon as a service, the app and adding hosts.

## Status

Early: 0.1.0 is the first release. The design and the milestones are in [SPEC.md](SPEC.md).

## Working on it

Read [AGENTS.md](AGENTS.md) first. The architecture is enforced from the first commit: `trellis rules check` (`.trellis/rules.toml`) and `python3 -I tools/arch-guard/check.py` must both be clean.

## License

Combine is source-available under the [Business Source License 1.1](LICENSE) (`BUSL-1.1`).
You may use it in production free of charge if you are an individual, use it non-commercially
or for education or research, or are an organization (with affiliates) of no more than 5
employees and contractors, under US$5M annual revenue and under US$50M total outside funding.
Non-production use (reading, modifying, testing) is always free; anyone may also evaluate it in
production for up to 30 days. While a version is under the BSL, offering it, or a product
substantially derived from it, to third parties as a commercial hosted service or embedded
product is outside the free grant and needs a commercial license. Each version converts to the
Apache License 2.0 three years after it is first publicly distributed under BSL-1.1, and those
restrictions then end.
The licensor is squashmerge.ai; for commercial licensing, contact support@squashmerge.ai. The [LICENSE](LICENSE) text governs; this
summary does not.

Third-party material is not part of the Licensed Work and keeps its own license; [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) lists what the app and the daemon ship, with each license text.
