# Working in Combine

Combine is one desktop window over the herdr-core agent terminals on each of your machines, plus panels the agents build next to them. `SPEC.md` is the source of truth for what to build: read the relevant section before starting work, and update it in the same change when a decision changes.

## Before writing code

- **Terminal backend:** herdr-core, the `hc` CLI. Read its API with `hc schema`. Ignore the older `herdr` TUI app and its `herdr api schema`.
- **Architecture rules:** `.trellis/rules.toml` records the layering in SPEC.md, "Repository layout and architecture rules". Put new files where that layout says, and run `trellis rules check` before you finish.
  - Fix any new deviation, or raise it with the owner. Never add an `[[exceptions]]` entry or move a path between layers just to make a check pass.
  - A clean check is not the whole answer: trellis exits 0 on `unknown` and unassigned references. Review new ones on the boundaries in SPEC.md's architecture table, and every production file that lands in no layer.
- **Architecture guard:** `python3 -I tools/arch-guard/check.py` checks what trellis can't: member-crate dependency bans, I/O in core, JS-engine and Tauri imports outside their one home, listeners and PTYs, frontend source language, and production code reaching `spike/` or test paths. Run it before you finish; it must be clean. Its rules are in `tools/arch-guard/guard.toml`; change them only as part of a reviewed change to SPEC.md's architecture table. If you change `check.py`, run `python3 -I tools/arch-guard/test_check.py`.
- **npm dependencies:** declare every package the frontend imports in `app/web/package.json`. trellis proves an npm identity only when the nearest `package.json` declares it; an undeclared import is `unknown` and passes.
- **Third-party notices:** after changing `app/web`'s runtime dependencies or lockfile (bumps included), run `npm ci --prefix app/web --ignore-scripts` and `python3 -I -B tools/notices/build_notices.py`, then commit `THIRD-PARTY-NOTICES.txt`. `./tools/verify` fails on drift.
- **Retiring guard rules:** when a trellis issue from `docs/trellis-feature-request.md` lands, delete the guard rule it replaces in the same change that adds the `rules.toml` check, and move the fixture over.
- **Package names:** `combined`, `combine`, `combine-app` and `combine-web` are the app names `rules.toml` uses; `combine-protocol` is a library, mapped as a shared layer. Don't rename any of them without updating `rules.toml`.
- **Test support:** `test_features = ["test-support"]` marks reference sites as test only where the `cfg(feature = "test-support")` gate is on the code itself. A gate on `mod testing;` doesn't carry into `testing.rs`, so start each support file with `#![cfg(feature = "test-support")]` as well (trellis `docs/rules.md`, Amendment #988).
- **M0** lives in `spike/`, outside the Cargo workspace. Nothing may depend on it. Its findings are in `spike/m0/FINDINGS.md`; SPEC.md rev 9 records the decisions taken from them.
- **Your installed Combine uses the default herdr-core; tests never do.** The default herdr-core runs the agents working on this repo, including you.
  - **The owner's installed daemons use it.** On each host, the `combined` that launchd runs connects to that host's default core (`herdr_core_socket` in `~/.config/combine/daemon.json`), so the owner can watch and talk to the agents in Combine. That includes Describe typing a request into your terminal. This exception covers the owner's normal use only. You may install, configure and restart those installed daemons.
  - **Never touch the core or its terminals.** Coordinating with other agents through the default core is fine and expected (`hc send`, `hc read`, `hc ls`, `hc get`, `hc wait`). Never restart, stop, kill or rm the default core or its terminals, and never attach to them yourself.
  - **Never test against it, directly or through the owner's daemon.** Never point a test, probe, dev or slice build, factory run or the lane at the default core. Never connect any of them to the owner's installed `combined` either, whether through its socket, its MCP bridge (`combine mcp`) or the installed app: that daemon reaches the default core.
    - Every test, probe or tool that talks to a real herdr-core uses an isolated core: its own `HC_SESSION` and scratch XDG paths under a short `/tmp` path (macOS caps socket paths at 103 bytes). `spike/m0/env.sh` shows the setup.
    - A test that needs Combine end to end runs its own daemon, with its own data directory and socket, backed by that isolated core. The lane does this already.
    - Before any restart, stop, kill or rm of a herdr-core or its terminals, run the status check against the same isolated core you selected explicitly (`hc server status --json` with that core's `HC_SESSION` and socket). Require a core id other than the default's, and never query the default core to learn its id. The lane's stronger rule, that the id must match the one pinned at its start, still applies (SPEC.md, "The herdr-core run"). Restarting the owner's installed `combined` is not a herdr-core operation and needs no such check.
    - Code that connects to herdr-core takes the socket path explicitly, and tests refuse the default socket. herdr-core's own CONTRIBUTING.md asks the same: "Tests use isolated sessions; don't point them at a running core."
  - **The herdr-core run:** `sh tools/verify-herdr-core` runs the herdr-core contract suite against an isolated core it starts under `/tmp/chc.*` (through `heavy-medium.sh`; it needs `hc` and `python3`). `sh tools/verify-herdr-core --capture` refreshes the committed event fixtures. `./tools/verify` needs no `hc`. A change to the herdr-core adapter or to the lane must pass the run; SPEC.md, "The herdr-core run", has its safety rules.

## Shared heavy-run lock

This machine runs several projects' builds and test suites. Heavy work is serialized through one shared lease with two slots, used by Trellis, mimir, Combine and other projects, and short jobs have a separate small lane. The protocol is in `trellis-evidence/heavy-lock/README-v2.md`. There are three wrappers:

    $HOME/projects/squashmerge/trellis-evidence/heavy-lock/heavy-small.sh <command> [args...]
    $HOME/projects/squashmerge/trellis-evidence/heavy-lock/heavy-medium.sh <command> [args...]
    $HOME/projects/squashmerge/trellis-evidence/heavy-lock/heavy.sh <command> [args...]

Pick by how long the job can take: light work runs directly, a short check on an already-built target dir goes small, anything cold, long or workspace-wide goes medium, and measurements go large.

- **Light work runs directly:** `cargo check` and `cargo fmt`, including `cargo fmt --all --check`. Don't queue it as medium, where it waits behind whole builds.
- **Small (`heavy-small.sh`)** has its own queue and two slots, apart from the two main slots, so it never waits behind a medium or large job. `heavy-small.sh` sets `MIMIR_HEAVY_SMALL_SLOTS=2`. Some copies of `heavy_run.py` still default to one slot, so a client that takes the small tier through such a copy must set the count itself, or its ticket waits for slot 1 while slot 2 sits idle. Use it for short, bounded checks on a target dir that's already built:
  - one test binary or a few targeted tests: `cargo test -p combined --test ports -- --test-threads=4`;
  - `cargo clippy` or a build of one crate.

  Its limits:
  - It adds 10 to the command's niceness and sets `CARGO_BUILD_JOBS=4` and `NEXTEST_TEST_THREADS=4`. Those bound cargo's build jobs and nextest, not the test threads of a plain `cargo test`, so pass `-- --test-threads=4` yourself.
  - It stops the command 15 minutes after the command starts; time in the queue doesn't count (`MIMIR_HEAVY_SMALL_MAX_S`, default 900). The command gets SIGTERM, then after a grace period (`MIMIR_HEAVY_SMALL_GRACE_S`, default 20 seconds) its process group is killed and the wrapper exits 125. Rerun such a job as medium. A stopped cargo run can leave the target dir inconsistent, so run `cargo clean -p <pkg>` if linking then fails.
- **Medium (`heavy-medium.sh`)** takes one main slot, so two medium jobs can run at once. Use it for builds and checks:
  - `./tools/verify` (it takes the medium tier itself);
  - the full test suite (`cargo test --workspace`, `cargo nextest run`);
  - whole-workspace `cargo clippy --all-targets`;
  - release builds, including Tauri app bundles;
  - a cold build, or the first build in a new `CARGO_TARGET_DIR`;
  - a slice's `test_plan` command (see "Factory runs");
  - anything else that saturates the CPU for more than a few minutes, or could run past the small lane's cap.

  Example: `heavy-medium.sh cargo nextest run --workspace`.
- **Large (`heavy.sh`)** takes both main slots, so no other medium or large job runs beside it. Use it for benchmarks and any timing or memory measurement, so another job's load doesn't skew your numbers. M0's keystroke-latency and output-burst measurements and M1's latency test count. A job that names no tier counts as large. The small lane is separate and can run a job during a large one, so a measurement isn't isolated from it: check whether the small lane was busy during the measurement (a `heavy.lock.small.lease*` directory in `~/.mimir-heavy-locks/`; look, don't touch), and rerun a measurement it overlapped.
- **It queues.** The wrapper waits for a slot, then runs the command. A waiting large job stops new medium jobs from starting, so measurements aren't starved. The small lane has its own queue and waits on neither. The 4-hour timeout covers waiting and running together, in every lane. Start long runs in the background and wait for them to finish. Don't poll in a tight loop.
- **Never touch the lease directories** under `~/.mimir-heavy-locks/` (`heavy.lock.lease`, `heavy.lock.lease2`, `heavy.lock.intent`, the small lane's `heavy.lock.small.lease*`, and both queues): don't delete, rename or "break" them. A stale lease (a holder that died) is broken automatically after 10 minutes without a heartbeat.
- **No nesting.** Wrap the outermost command only. Inside a wrapped run `MIMIR_HEAVY_LOCK_HELD` is set, and nested calls run directly, so `./tools/verify` or `sh tools/verify-herdr-core` inside a lease doesn't queue again. Nested wrappers don't upgrade the tier: a `heavy.sh` call inside a medium lease still holds one slot. If any step measures timing or memory, wrap the outermost command in `heavy.sh`, or run the measurement separately after the medium lease is released. Never unset `MIMIR_HEAVY_LOCK_HELD` to force an upgrade. A small lease sets it too, and its nested calls keep the small lane's environment and cap, so run a script that calls `heavy-medium.sh` as medium.
- **Interrupting:** Ctrl-C or SIGTERM on the wrapper kills the command's process group and releases the lease. Never SIGKILL the wrapper: the child keeps running unlocked.
- Hold the lease for one command at a time. Don't wrap an interactive shell or a long idle wait.
- **Scripts:** run a test or check script whole through the wrapper. Don't wrap only some of the steps inside it.
- **Build directories:** give each checkout or worktree its own `CARGO_TARGET_DIR` under `$HOME/projects/squashmerge/combine-targets/<checkout-name>`, as Trellis does with `trellis-targets/`. Never share one between checkouts. The lock limits CPU use, not disk, so watch free space too.
- **Agents in a container or VM** can only take part if they see the same `~/.mimir-heavy-locks` directory through a bind mount. The protocol allows this, but it needs mounting and setting up.

## Factory runs

feature-factory runs need feature-factory 0.14.3 or later: older releases refuse this `.factory.json`, which sets `verify_unavailable_exit` and `verify_scope`.

- **Verify runs locally.** The repository verify is `sh tools/ci_verify.sh`, and with `verify_scope: "integration"` it runs once, after every slice is merged, on the integrated top. It runs `./tools/verify` on this Mac in a fresh detached worktree of that exact commit, under `$HOME/projects/squashmerge/combine-targets/factory-verify/<sha12>/` with its own `CARGO_TARGET_DIR`, and removes both on every exit. It refuses a dirty tracked tree. The log and a pass record stay in `~/.local/state/combine/factory-verify/` (`<sha>.log`, `<sha>.pass`); a recorded pass is reused. `./tools/verify` takes the medium lease itself. It exits 0 on a pass, 1 on a failure, and 75 (`verify_unavailable_exit`) on no answer: the checkout couldn't be made, the lease timed out or refused (wrapper status 124, 125 or 137, or its refusal line with 1), or the script was stopped (it sends TERM to `./tools/verify`, which releases the lease). On 75 the run pauses; resume it later. `verify_timeout_ms` is 4 hours, the lease's own budget, since the run can queue behind other projects. `verify.yml`'s macOS `verify` job runs on the repository's self-hosted runner, `combine-local-mac`, under the shared medium lease, for pushes to `main` and runs dispatched from `main` only; no pull request reaches that runner, and merges run `./tools/verify` locally on the exact head. Fork pull requests get only the `linux` job. The factory's repository verify stays this local mirror. Don't wrap `factory observe` or `factory merge` in `heavy-medium.sh`: `tools/verify` takes the lease itself, and a wrapper would hold a slot for the whole run.
- **Slice test plans are targeted.** A slice's `test_plan` names the commands that prove that slice, such as `cargo test -p combined --test <name>`, `npm --prefix app/web run test -- <file>`, or `sh tools/verify-herdr-core` when the slice changes the herdr-core adapter, its contract or the server loop. Never `./tools/verify`: the full suite runs in the repository verify. A `test_plan` command stays on `heavy-medium.sh`, because its first build in the slice's new `CARGO_TARGET_DIR` can take longer than the small lane's cap. Builders run `cargo fmt --all --check` directly, and rerun one test binary through `heavy-small.sh` (with `-- --test-threads=4`) once the slice's target dir is built. The wrapper goes on the slice command, never on the factory process that waits for the repository verify.
- **The test-verifier runs only the targeted acceptance tests.** It leaves the full suite to the repository verify and to the pull request's own CI.
- **Gate 3 approves on the repository verify's evidence (the local mirror).** Don't run `./tools/verify` locally to approve it.
- **The herdr-core run stays local.** CI has no `hc` or real core, so `sh tools/verify-herdr-core` runs in the slice that needs it, against its own isolated core (see "Your installed Combine uses the default herdr-core; tests never do").
