# M4 acceptance runs

## M4-D3 — A test plugin supplies its own kind

The automated wire and web tests cover different parts of the flow. The live wire test,
`live_install_appends_and_selects`, runs in `sh tools/verify-herdr-core` on a private core of its
own (SPEC.md, "The plugin-kind test"). This manual run checks the default-feature macOS app,
including its rendered View, against the live daemon. Do it in
the GUI session by hand, without desktop automation or Accessibility permissions. Do not use an
installed Combine app, daemon, core or agent, even if setup fails.

### 1. Prepare the release binaries and dedicated bundle

Use a checkout at the revision under test. Run from its root in a dedicated POSIX shell outside
herdr-core; keep that shell for the run. Stop at the first failed check; if any service has
already started, use the checked cleanup below. Set `CARGO_TARGET_DIR` to this checkout's absolute
build directory and `MEDIUM` to the shared `heavy-medium.sh` (see `AGENTS.md`).

```sh
export CARGO_TARGET_DIR
checkout=$(pwd -P)
target=$(rustc -vV | sed -n 's/^host: //p')
identifier=com.squashmerge.combine.m4d3
release="$CARGO_TARGET_DIR/$target/release"
app="$release/bundle/macos/Combine.app"
fixture="$checkout/app/web/test/fixtures/m4-samples"
stand_in="$checkout/crates/combined/tests/m4_plugin_kind/hold-space.sh"

unset APPLE_SIGNING_IDENTITY APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_ID APPLE_PASSWORD \
  APPLE_TEAM_ID APPLE_API_KEY APPLE_API_KEY_PATH APPLE_API_ISSUER \
  TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
"$MEDIUM" sh tools/run-each.sh \
  cargo build --locked --release --target "$target" -p combine@0.1.0 -p combined \
  -- npm ci --prefix app/web --ignore-scripts \
  -- npm run build --prefix app/web
(
  cd app/src-tauri || exit 1
  "$MEDIUM" ../web/node_modules/.bin/tauri build --target "$target" --bundles app \
    --config '{"identifier":"com.squashmerge.combine.m4d3"}'
)
/usr/bin/codesign --force --deep --sign - "$app"
```

Do not add `csp-probe`, `test-support` or any other test feature. Reuse a bundle only if built
for the same revision with this identifier and the default features. In either case verify the
identifier, signature and executable before continuing:

```sh
plist="$app/Contents/Info.plist"
app_exe="$app/Contents/MacOS/$(/usr/bin/plutil -extract CFBundleExecutable raw -o - "$plist")"
test "$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$plist")" = "$identifier" &&
  /usr/bin/codesign --verify --deep --strict "$app" &&
  test -x "$app_exe" && test -x "$release/combine" && test -x "$release/combined"
```

### 2. Start a fresh core and a private daemon

Use the repo's lane functions. The core gets a scratch HOME, XDG state/config/runtime,
ZDOTDIR and a unique session; nothing inherits the current terminal or a default socket.
`COMBINE_DEFAULT_CORE_IDS`, if set, must be a space-separated list of additional known default
IDs (letters, digits, `_` and `-` only). Never connect to a default core to learn its ID.

```sh
. ./tools/herdr-core-lane.sh
LANE_HC=${COMBINE_HC_BIN:-$(command -v hc)}
test -x "$LANE_HC" && command -v python3 >/dev/null
umask 077
LANE_ROOT=$(mktemp -d /tmp/chc.XXXXXX)
lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
  test "$(stat -f %Lp "$LANE_ROOT")" = 700
LANE_SESSION=c$(lane_root_suffix "$LANE_ROOT")
LANE_SOCKET=$(lane_expected_socket "$LANE_ROOT" "$LANE_SESSION")
private_home="$LANE_ROOT/home"
lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$private_home"
mkdir -m 700 "$private_home" "$LANE_ROOT/tmp" "$LANE_ROOT/state" "$LANE_ROOT/config" \
  "$LANE_ROOT/run" "$LANE_ROOT/zdot" "$LANE_ROOT/daemon" "$LANE_ROOT/m4-d3-space"
mkdir -m 700 "$LANE_ROOT/config/herdr-core"
printf 'headless = "200x120"\nnotes = false\n' >"$LANE_ROOT/config/herdr-core/config.toml"

private_hc() (
  HOME="$private_home" TMPDIR="$LANE_ROOT/tmp" "$@"
)
core_id() {
  lane_check_kind "$LANE_SOCKET" socket || return 1
  status=$(private_hc lane_hc_socket server status --json) || return 1
  printf '%s\n' "$status" | python3 -I -c '
import json, re, sys
core = json.load(sys.stdin)["core"]["id"]
if not re.fullmatch(r"[0-9a-f]{32}", core):
    sys.exit("invalid core id")
print(core)'
}
check_pin() {
  case ${COMBINE_DEFAULT_CORE_IDS:-} in *[!A-Za-z0-9_\ -]*) return 1 ;; esac
  lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
    lane_check_socket_path "$LANE_SOCKET" "$LANE_ROOT" "$LANE_SESSION" "$private_home" || return 1
  id_now=$(core_id) || return 1
  lane_check_not_default "$id_now" "${COMBINE_DEFAULT_CORE_IDS:-}" &&
    lane_check_core_id "$id_now" "$pinned"
}
private_hc lane_hc server start --json >/dev/null
pinned=$(core_id)
check_pin
```

Use the explicit core socket for `terminal.run`. This names `/bin/sh` and the stand-in script
directly, with no login shell, template, inherited terminal or agent. Finish the app checks
before the stand-in's ten-minute sleep ends.

```sh
terminal=$(python3 -I - "$LANE_SOCKET" "$pinned" "$LANE_ROOT/m4-d3-space" "$stand_in" <<'PY'
import json, os, socket, sys

path, pin, space, script = sys.argv[1:]
with socket.socket(socket.AF_UNIX) as sock:
    sock.settimeout(10)
    sock.connect(path)
    with sock.makefile("rwb") as wire:
        def call(id_, method, params):
            wire.write(json.dumps(dict(jsonrpc="2.0", id=id_, method=method,
                                       params=params)).encode() + b"\n")
            wire.flush()
            reply = json.loads(wire.readline())
            assert reply["id"] == id_ and "error" not in reply, reply
            return reply["result"]

        hello = call(1, "hello", {"generation": 1, "framed": False})
        assert hello["core"]["id"] == pin and not hello["framed"]
        terminal = call(2, "terminal.run", {
            "argv": ["/bin/sh", script], "cwd": os.path.realpath(space),
            "env": {}, "labels": {}, "size": {"cols": 80, "rows": 24}, "no_parent": True,
        })
        assert terminal["state"] == "live" and "/" not in terminal["address"]
        print(terminal["address"])
PY
)
test -n "$terminal" &&
  private_hc lane_hc_socket read "$terminal" --json |
  python3 -I -c 'import json, sys; assert "m4-d3-space-ready" in json.load(sys.stdin)["text"]'
```

Require `check_pin` to pass again before starting the daemon. Its config, data and 0600 socket
are private and explicit.

```sh
config="$LANE_ROOT/daemon/daemon.json"
daemon_socket="$LANE_ROOT/daemon/wire.sock"
if check_pin &&
  printf '{"version":1,"backend":"herdr-core","herdr_core_socket":"%s","data_dir":"%s","socket":"%s"}\n' \
    "$LANE_SOCKET" "$LANE_ROOT/data" "$daemon_socket" >"$config"; then
  env -i PATH="$(lane_path)" HOME="$private_home" TMPDIR="$LANE_ROOT/tmp" \
    "$release/combined" serve --config "$config" >"$LANE_ROOT/daemon.out" 2>&1 &
  daemon_pid=$!
else
  printf 'Refusing to start the daemon; retaining %s\n' "$LANE_ROOT" >&2
fi
```

Wait for `lane_check_kind "$daemon_socket" socket` and `test -s "$LANE_ROOT/data/host.json"`
to pass, with the daemon still running. If they have not passed within a minute, stop and
inspect only the scratch log. Do not retry against any other socket.

### 3. Connect the dedicated app

```sh
client_dir="$private_home/Library/Application Support/$identifier"
mkdir -p "$client_dir"
printf '{"version":1,"hosts":[{"name":"private","socket":"%s"}]}\n' "$daemon_socket" \
  >"$client_dir/hosts.json"
printf '{"version":1,"follow_herdr":false}\n' >"$client_dir/settings.json"
env -i PATH="$(lane_path)" HOME="$private_home" TMPDIR="$LANE_ROOT/tmp" \
  "$app_exe" >"$LANE_ROOT/app.out" 2>&1 &
app_pid=$!
```

Wait for the `private` host and `m4-d3-space` to appear in the app. Require the scratch hosts
file to acquire the private daemon's ID; if this never happens, or another host or ID appears,
abort. Do not substitute owner config. Save both processes' start times locally, so PID reuse
cannot pass the unchanged-process check.

```sh
python3 -I - "$client_dir/hosts.json" "$LANE_ROOT/data/host.json" "$daemon_socket" <<'PY'
import json, sys

with open(sys.argv[1]) as f:
    hosts = json.load(f)["hosts"]
with open(sys.argv[2]) as f:
    host_id = json.load(f)["host_id"]
assert host_id and hosts == [{"name": "private", "socket": sys.argv[3], "host_id": host_id}]
PY
app_started=$(ps -p "$app_pid" -o lstart=)
daemon_started=$(ps -p "$daemon_pid" -o lstart=)
test -n "$app_started" && test -n "$daemon_started"
```

### 4. Install and exercise the plugin without restarting

1. In `m4-d3-space`, open **Add panel → Plugin** and check that neither **Sample catalogue** nor
   **Sample selection** is offered. Dismiss the picker, leaving the app connected.
2. From the same shell, run the normal CLI install, confirm the `m4-samples` host install, and
   keep only its plugin hash for the results:

   ```sh
   env -i PATH="$(lane_path)" HOME="$private_home" TERM="${TERM:-dumb}" \
     "$release/combine" plugin install "$fixture" --config "$config"
   ```

3. In the same app, reopen **Add panel → Plugin**, place **Sample catalogue**, then choose
   **Split right → Plugin** and place **Sample selection**. Check that the catalogue renders the
   authored heading **M4-D3 sample cards**, with exactly one **Amber sample**, no **Cobalt sample**,
   and no applied selection in the follower.
4. Press **Load more** once. Check that **Amber sample** remains first and **Cobalt sample**
   appears second, each once, and **Load more** is no longer offered.
5. Click **Cobalt sample**. On that same app connection, check that the follower reads exactly
   `Applied selection: "sample-b"` and both catalogue items remain. Do not rebuild, restart or
   reconnect during these steps. Before quitting, require both process checks to pass:

   ```sh
   test "$(ps -p "$app_pid" -o lstart=)" = "$app_started" &&
     test "$(ps -p "$daemon_pid" -o lstart=)" = "$daemon_started"
   ```

### 5. Checked cleanup

Quit only the dedicated app using its own menu, then `wait "$app_pid"` in the launch shell.
Before sending TERM to the daemon, positively identify it as this shell's child with the
expected executable and unchanged start time. If either process cannot be accounted for, do
not signal by name or guess a PID; retain the scratch directory.

```sh
obs=$(ps -ww -p "$daemon_pid" -o ppid=,comm= | sed 's/^ *//')
lane_check_own_child "$daemon_pid" "$release/combined" "${obs%% *}" "${obs#* }" "$$" &&
  test "$(ps -p "$daemon_pid" -o lstart=)" = "$daemon_started" &&
  kill -TERM "$daemon_pid" && wait "$daemon_pid"
```

Once the app and daemon are gone, use fresh status on the exact core socket and require the
original non-default pin before stopping it. Check the stop result and wait up to ten seconds
for the socket to disappear. Only that verified stop permits scratch removal; in any other
case leave it intact. Do not run status after stop (it can start a core).

```sh
stop_private_core() {
  for pid in "${app_pid:-}" "${daemon_pid:-}"; do
    if [ -n "$pid" ] && [ -n "$(ps -p "$pid" -o pid=)" ]; then
      return 1
    fi
  done
  check_pin || return 1
  stopped=$(private_hc lane_hc_socket server stop --json) || return 1
  printf '%s\n' "$stopped" | python3 -I -c '
import json, sys
sys.exit(0 if json.load(sys.stdin)["stopped"] is True else 1)' || return 1
  n=0
  while [ "$n" -lt 100 ] && [ -S "$LANE_SOCKET" ]; do
    sleep 0.1
    n=$((n + 1))
  done
  [ ! -e "$LANE_SOCKET" ] && [ ! -L "$LANE_SOCKET" ] &&
    lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
    rm -rf -- "$LANE_ROOT"
}
stop_private_core || printf 'Cleanup not verified; retaining %s\n' "$LANE_ROOT" >&2
```

### 6. The dedicated bundle's WebKit data

The run leaves WebKit data in the account's real Library, outside the scratch root, so clean it
up as well. The app runs with the scratch `HOME`, and Tauri's own files
(`hosts.json`, `settings.json`) follow it into the scratch root, which the step above removes.
AppKit and WebKit don't follow `HOME`: Foundation takes the home folder from the account record
(`NSHomeDirectory()` and the caches directory, asked under `env -i HOME=<scratch>`, both answer
the account's own home), and WebKit's networking and web content processes are XPC services that
don't get the app's environment. WebKit writes under the bundle identifier:

- `Library/WebKit/com.squashmerge.combine.m4d3/` (`WebsiteData`: local storage, IndexedDB,
  resource load statistics and salts);
- `Library/Caches/com.squashmerge.combine.m4d3/` (`WebKit`: the network cache, HSTS, alternative
  services and cache storage).

Those are the folders another dedicated bundle of this app (the CSP probe's
`com.squashmerge.combine.cspprobe`) left behind. None of it belongs to the installed app
(`com.squashmerge.combine`), and the next run works either way, but nothing should outlive the
run. The other places listed below are the per-bundle ones macOS can also use (cookies, window
state restoration, preferences); this app's bundles haven't written them so far.

Once the app has quit and the core is stopped, define the cleanup below in the launch shell. It
can touch only `com.squashmerge.combine.m4d3`: every path and the preferences domain are spelled
from that fixed name, never from a variable, and it refuses to build any path until the account's
home from the directory service is a non-empty absolute path to an existing directory (not a
link) with a `Library` folder. Without an argument it only prints what it would remove. With
`--delete` it tries every item and exits nonzero if any removal (`rm` or `defaults delete`)
failed, even when the items after it were absent; then the cleanup is incomplete, so look at what
it named.

```sh
m4d3_webkit_cleanup() (
  case $# in
    0) delete= ;;
    1) [ "$1" = --delete ] || { echo 'usage: m4d3_webkit_cleanup [--delete]' >&2; exit 2; }
      delete=1 ;;
    *) echo 'usage: m4d3_webkit_cleanup [--delete]' >&2; exit 2 ;;
  esac
  home=$(/usr/bin/dscl -plist . -read "/Users/$(/usr/bin/id -un)" NFSHomeDirectory |
    /usr/bin/plutil -extract 'dsAttrTypeStandard:NFSHomeDirectory.0' raw -o - -) || home=
  case $home in
    /*) ;;
    *) echo "no absolute account home: '$home'; nothing removed" >&2; exit 1 ;;
  esac
  if [ ! -d "$home" ] || [ -L "$home" ] || [ ! -d "$home/Library" ] || [ -L "$home/Library" ]; then
    echo "the account home $home is not a directory with a Library folder; nothing removed" >&2
    exit 1
  fi
  lib="$home/Library"
  failed=0
  for path in "$lib/WebKit/com.squashmerge.combine.m4d3" \
    "$lib/Caches/com.squashmerge.combine.m4d3" \
    "$lib/HTTPStorages/com.squashmerge.combine.m4d3" \
    "$lib/HTTPStorages/com.squashmerge.combine.m4d3.binarycookies" \
    "$lib/Saved Application State/com.squashmerge.combine.m4d3.savedState"; do
    if [ -e "$path" ] || [ -L "$path" ]; then
      if [ -n "$delete" ]; then
        if /bin/rm -rf -- "$path" && [ ! -e "$path" ] && [ ! -L "$path" ]; then
          echo "removed $path"
        else
          echo "could not remove $path" >&2
          failed=1
        fi
      else
        echo "would remove $path"
      fi
    fi
  done
  if [ -e "$lib/Preferences/com.squashmerge.combine.m4d3.plist" ]; then
    if [ -n "$delete" ]; then
      if /usr/bin/defaults delete com.squashmerge.combine.m4d3; then
        echo "deleted the preferences of com.squashmerge.combine.m4d3"
      else
        echo "could not delete the preferences of com.squashmerge.combine.m4d3" >&2
        failed=1
      fi
    else
      echo "would delete the preferences of com.squashmerge.combine.m4d3"
    fi
  fi
  exit "$failed"
)
m4d3_webkit_cleanup
```

Expect the WebKit and Caches folders. Look at anything else it lists before going on, and
record it in the results. Then delete:

```sh
m4d3_webkit_cleanup --delete
```

The preferences go through `defaults delete`, not `rm`, because the preferences daemon caches
the file.

### Packaged-app results

Status: Pending — owner run during D1–D3 test deploy

Record observations only; omit personal names, emails, hostnames, personal paths and raw logs.

| Check | Result |
| --- | --- |
| Checked revision; app bundle identifier and version; CLI, daemon and core versions | Pending |
| Fixture plugin hash reported by install | Pending |
| Isolation: verified bundle, private endpoints and matching host ID; checked cleanup | Pending |
| WebKit folders left under the account's Library, and removed | Pending |
| Same app and daemon processes and uninterrupted connection | Pending |
| Absent before install; host install succeeded; both panels offered afterward | Pending |
| Authored heading and first page (Amber only); follower initially empty | Pending |
| Append kept Amber before Cobalt, one of each, and offered no more pages | Pending |
| Clicked Cobalt; same-connection follower showed `Applied selection: "sample-b"` | Pending |

## M4-D1 — List clicks update placed GitHub panels

**Result: not yet run** — the owner runs both flows by hand in the dedicated macOS app.
The automated tests do not run this procedure. Do not use the installed app, daemon, core or
agents, or run D1 concurrently with D3: both runs deliberately use the dedicated bundle ID
`com.squashmerge.combine.m4d3` so the fixed-ID WebKit cleanup applies.

### Prepare the dedicated build and check GitHub access

Follow D3 §1 with one checkout at the revision under test. Use the matched app, `combined` and
`combine` CLI from that build, with default features. These runs were done on a protocol 22
build before v0.1.0; v0.1.0 speaks protocol 23 and a build from this tree speaks protocol 24, and
the three must still match. Verify the bundle ID,
signature and executables as in §1. Work in the dedicated shell, outside herdr-core.

Follow the first block of D3 §2 only up to (but not including) `private_hc lane_hc server start`.
That creates the checked mode-0700 scratch root, private HOME and `m4-d3-space`, and defines the
pin checks. Before logging in, save the identity of that new root for checked cleanup:

```sh
scratch_identity=$(/usr/bin/stat -f '%d:%i:%u:%Lp' "$LANE_ROOT")
d1_scratch_is_original() {
  lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
    test "$(/usr/bin/stat -f '%u:%Lp' "$LANE_ROOT")" = "$(/usr/bin/id -u):700" &&
    test -n "$scratch_identity" &&
    test "$(/usr/bin/stat -f '%d:%i:%u:%Lp' "$LANE_ROOT")" = "$scratch_identity"
}
d1_scratch_is_original
```

Preflight before starting the timed stand-in (and before starting the core). Set `repo` to the
authorized GitHub.com `owner/name` to exercise. Resolve `gh` to an absolute executable path;
use that exact executable for the preflight and all six CLI sources.

```sh
gh_bin=$(command -v gh)
case "$gh_bin" in
  /*) gh_bin=$(python3 -I -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$gh_bin") ;;
  *) gh_bin= ;;
esac
test -n "$gh_bin" && test -f "$gh_bin" && test -x "$gh_bin"

scratch_gh() (
  cd "$LANE_ROOT/m4-d3-space" || exit 1
  /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$private_home" "$gh_bin" "$@"
)
scratch_gh --version
```

Require version **2.106.1** before proceeding. Use the following fresh, owner-authorized login
for GitHub.com only in the restricted scratch HOME. Decline Git credential-helper setup.
`--insecure-storage` keeps the credential in the scratch file rather than the Keychain. Verify
that `auth status` identifies the intended active account and its token source is
`$private_home/.config/gh/hosts.yml`. Do not print the credential file or ask `gh` to show the
token. Require both list commands to succeed in the same cleared environment used by the
daemon's CLI runner:

```sh
scratch_gh auth login --hostname github.com --web --insecure-storage
scratch_gh auth status --hostname github.com
scratch_gh pr list --repo "$repo" --state open
scratch_gh issue list --repo "$repo" --state open
```

Choose two open PRs with distinguishable detail text, check names and changed paths or patches,
and two open issues with distinguishable detail text. Choose rows visible in the first page of
the lists. If the executable, scratch login or authorized repository access cannot be verified,
stop. Do not fall back to Keychain, a pre-existing login, copied configuration or inherited
tokens. Do not put credentials, auth output or private record content in run results.

If aborting before any service has started, remove only the scratch root, including the login,
and only if `d1_scratch_is_original` passes:

```sh
d1_scratch_is_original && /bin/rm -rf -- "$LANE_ROOT"
```

Otherwise retain the restricted directory if its identity cannot be verified. Once any service
has started, use the checked cleanup below instead.

### Connect and approve the private GitHub panels

1. Resume D3 §2 at core start. Verify the pinned non-default core ID against the exact scratch
   socket, start only the `m4-d3-space` stand-in, recheck the pin and start the private daemon
   using the explicit `"$config"` and `"$daemon_socket"`. Follow §3 to connect only the dedicated
   app. Save each launch PID and its start time at launch for cleanup; require §3's matching
   private host ID before continuing. Skip D3's sample-plugin exercise.
2. In the launch shell, install the checkout's GitHub plugin on this private host only. Review
   the proposed install and confirm it. In `"$LANE_ROOT/m4-d3-space/.workspace/settings.json"`,
   set `github.repo` to the same `owner/name` using
   `{"version":1,"settings":{"github.repo":"owner/name"}}`.

   ```sh
   private_combine() {
     /usr/bin/env -i PATH="$(lane_path)" HOME="$private_home" TERM="${TERM:-dumb}" "$release/combine" "$@"
   }
   private_combine plugin install "$checkout/plugins/github" --config "$config"
   ```

3. In `settings.json` beside `"$config"`, put **only** the six definitions named below from the
   [GitHub plugin README's allowlist](../plugins/github/README.md#1-add-the-allowlist-entries),
   under `"cli"` with `"version": 1`. Keep the README's arguments, slots and other fields; set
   each `program` to the verified `"$gh_bin"` path. Review and confirm each definition
   separately. Stop on a refusal or error and verify that all six entries are approved.

   ```sh
   for label in github-prs-repo github-issues-repo github-pr-detail github-pr-checks \
     github-pr-diff github-issue-detail; do
     private_combine approvals approve "$label" --config "$config" || break
   done
   private_combine approvals list --config "$config"
   ```

4. In `m4-d3-space`, use **Add panel → Plugin → github** to place **Pull requests**.
   Use **Split right** or **Split down → Plugin → github** to place **Pull request detail**,
   **Checks** and **Diff** in separate tiles. Keep the list and all three followers visible.
   Likewise place **Issues** and **Issue detail** where both can be visible for their flow.
   Resolve any pending execution manifest and setting approval with **Review and approve** in
   the private app, or `private_combine trust approve "$manifest_hash" --config "$config"` for
   the reviewed manifest. Placement may already approve a manifest whose settings are approved.
   Manifest/setting approval and CLI-source approval are independent. Verify both before clicking.

### Click A, then B, without reopening any follower

1. Click the first chosen PR (A) in **Pull requests**. In the three placed tiles, confirm PR A's
   title or body in **Pull request detail**, A's check name in **Checks**, and A's file path or
   patch in **Diff**. Click PR B in that same list; confirm each of those three tiles shows its
   B evidence and no longer shows the A evidence.
2. Click issue A in **Issues**. Confirm A's title or body in the placed **Issue detail** tile.
   Click issue B in that list; confirm B's title or body replaces A's.
3. A selected row, a receipt or a popup does not count. Check all four replacements in the
   placed tiles without reopening or refreshing the panels, restarting or reconnecting. Require
   the unchanged app and daemon process checks from D3 §4 before quitting. Finish while the
   stand-in is still live. Record the checked revision and versions, isolation and approvals,
   which of the four replacements were observed, and whether cleanup was verified. Use only the
   labels A and B, not record text or identifiers, repository names or raw logs.

### Clean up

Use D3 §§5–6. Require the original private scratch root, account for the app and daemon, and
check the daemon's executable, parent and start time before signalling it. Require a fresh
identity check on the exact isolated core socket against the original non-default pin before
core stop. Require the successful stop response and socket removal before deleting the scratch
root, including `"$private_home/.config/gh/hosts.yml"`. If cleanup cannot be verified, keep the
root restricted and retain it. After the verified stop and app exit, preview then delete only
the fixed `com.squashmerge.combine.m4d3` WebKit and related data as in §6.

## M4-D2 — Cross-provider issue selection

The owner runs this by hand on one matched build: protocol 22 for the pre-release build these runs
were done on, protocol 23 for v0.1.0, protocol 24 for a build from this tree. Use only authorized
read access to Jira, Linear and GitHub.com. Do not run concurrently with D1 or D3: all three
use the dedicated D3 bundle ID so the fixed-ID WebKit cleanup applies. Never use the
installed app, daemon, core, agents or credentials. Stop at the first failed check.

### Prepare the dedicated build and check provider access

1. Follow D3 §1 from one checkout at the revision under test. Verify the bundle identifier,
   signature and executable, and require both `"$release/combine" --version` and
   `"$release/combined" --version` to report the same protocol (24 on a build from this tree; 23 on
   v0.1.0; 22 only on the pre-release build these runs were first done on). The app must be from that same build
   with default features. Work in the dedicated shell outside herdr-core.
2. Follow the first block of D3 §2 up to, but not including, `private_hc lane_hc server start`.
   Save the fresh scratch root's identity before putting credentials in it:

   ```sh
   d2_root_identity=$(/usr/bin/stat -f '%d:%i:%u:%Lp' "$LANE_ROOT")
   d2_check_root() {
     lane_check_root "$LANE_ROOT" && lane_check_kind "$LANE_ROOT" dir &&
       test "$(/usr/bin/stat -f '%u:%Lp' "$LANE_ROOT")" = "$(/usr/bin/id -u):700" &&
       test -n "$d2_root_identity" &&
       test "$(/usr/bin/stat -f '%d:%i:%u:%Lp' "$LANE_ROOT")" = "$d2_root_identity"
   }
   d2_check_root
   ```

3. Use D1's scratch GitHub setup in this fresh HOME. For D2 the required list is the open
   PR list of the authorized GitHub.com `owner/name` (set `repo` to that value). Use the
   verified absolute `gh` and `acli` executables for both the preflight and their respective
   allowlist entries. Run from the same directory and with the same cleared environment as
   the broker:

   ```sh
   space_dir="$LANE_ROOT/m4-d3-space"
   d2_provider() (
     cd "$space_dir" || exit 1
     /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 HOME="$private_home" "$@"
   )
   d2_executable() {
     case "$1" in /*) test -f "$1" && test -x "$1" ;; *) return 1 ;; esac
   }
   gh_bin=$(command -v gh)
   acli_bin=$(command -v acli)
   d2_executable "$gh_bin" && d2_executable "$acli_bin"
   ```

   Stop if either executable check fails. Check the CLI versions; the documented entries
   were checked with `gh` 2.106.1 and `acli` 1.3.42. If not already signed in for this scratch
   run, use `d2_provider "$gh_bin" auth login --hostname github.com --web --insecure-storage`.
   Decline Git credential-helper setup. `d2_provider "$gh_bin" auth status --hostname github.com`
   must name the intended account and the scratch `"$private_home/.config/gh/hosts.yml"` as
   the token source, without printing the token. `d2_provider "$gh_bin" pr list --repo "$repo"
   --state open --limit 20` must show two suitable PRs on the first page. Call them A and B. With each
   number, run `d2_provider "$gh_bin" pr view "$number" --json number,title,headRefName,body
   --repo "github.com/$repo"`. Verify A names a Jira key of the configured project and B
   has no Jira key in its title, branch or body. A must resolve to a readable Jira issue
   with a recognizable description; pick a different issue for the Jira list gesture.

4. Choose the authorized Jira site hostname and project key (set `jira_site` and
   `jira_project`); choose a visible open work item (set `jira_key`). First check that
   `d2_provider "$acli_bin" jira auth status` in the empty scratch credential context reports
   no sign-in. Sign in only with `d2_provider "$acli_bin" jira auth login` and credentials
   kept under the scratch HOME. Use the CLI's protected input, not arguments, environment
   variables or a token pasted at a shell prompt. Verify `jira auth status` now succeeds and
   names `jira_site` and the intended account. If scratch-only storage cannot be verified,
   stop; do not use Keychain or an installed login as a fallback. Check a populated project
   list and the detail for the open item and for PR A's Jira key:

   ```sh
   jql="project = \"$jira_project\" AND statusCategory != Done ORDER BY updated DESC"
   d2_provider "$acli_bin" jira workitem search --jql "$jql" \
     --fields key,issuetype,summary,status,priority,assignee,labels --limit 20 --json
   d2_provider "$acli_bin" jira workitem view "$jira_key" \
     --fields summary,status,assignee,priority,labels,description,comment,updated --json
   ```

   Repeat the view for A's key; both populated views must include `fields.updated` and
   `fields.comment.total`. Also check that a known absent key returns exit 1 immediately after
   a successful auth check, as in the [Jira README's hand checks](../plugins/jira/README.md#check-the-commands-by-hand).
   An empty list, an auth failure, or exit 1 on a known readable item does not pass preflight.

### Configure and start the private host

1. Set `config="$LANE_ROOT/daemon/daemon.json"` and `daemon_socket="$LANE_ROOT/daemon/wire.sock"`.
   In `settings.json` alongside `"$config"`, set `"version": 1` and add to `"cli"`:
   `github-prs-repo` from the [GitHub README](../plugins/github/README.md#1-add-the-allowlist-entries),
   plus `jira-issues`, `jira-issue-detail`, `jira-auth-status` and `jira-pr-view` from the
   [Jira README](../plugins/jira/README.md#1-add-the-allowlist-entries). Copy the definitions
   by label, using the verified absolute programs and keeping the arguments, slots and other
   fields. Keep `jira-issue-detail` and `jira-auth-status` paired: the former includes
   `"not_found": {"status":1,"check":"jira-auth-status"}`. For Linear, add the shipped
   [Linear definition](../plugins/linear/README.md#manual-install-and-source-reference) as an entry in
   `mcp.servers`:

   ```json
   {"label":"linear","transport":"http","url":"https://mcp.linear.app/mcp","bearer_env":"LINEAR_API_KEY","timeout_ms":8000,"ttl_ms":0}
   ```

2. In `"$space_dir/.workspace/settings.json"` set version 1 and the following settings,
   replacing the examples with the authorized repo, Jira project and site, and the Linear
   workspace slug and team key. Do not add an assignee filter for this run.

   ```json
   {"version":1,"settings":{"github.repo":"owner/name","jira.project":"PROJ","jira.site":"example.atlassian.net","linear.workspace":"example","linear.team":"ENG"}}
   ```

3. Verify `d2_check_root` again. The owner supplies a read-only, team-restricted Linear API
   key for that workspace as one newline-terminated line in the mode-0600 regular file
   `"$LANE_ROOT/linear.key"`. Use a protected input that does not echo the key or leave backups
   outside this root. Do not source the file, put the key in configuration or pass the value
   on argv. Do not export it from the launch shell.
4. Resume D3 §2 at core start. Pin the non-default core and run the stand-in in `m4-d3-space`.
   In place of D3's daemon setup and launch block, use the one below. The shell
   starts clean, refuses a missing, symlinked, wrongly owned or mis-moded key file and rejects
   a blank or multiline key. Only the wrapper and the daemon receive the key, not the app,
   `combine` or the provider CLI processes. Do not enable tracing or dump process environments.

   ```sh
   if d2_check_root && check_pin &&
     printf '{"version":1,"backend":"herdr-core","herdr_core_socket":"%s","data_dir":"%s","socket":"%s"}\n' \
       "$LANE_SOCKET" "$LANE_ROOT/data" "$daemon_socket" >"$config"; then
     /usr/bin/env -i PATH="$(lane_path)" HOME="$private_home" TMPDIR="$LANE_ROOT/tmp" \
       /bin/sh -c '
         set +x +v
         [ -f "$1" ] && [ ! -L "$1" ] &&
           [ "$(/usr/bin/stat -f "%u:%Lp" "$1")" = "$(/usr/bin/id -u):600" ] || exit 1
         {
           IFS= read -r LINEAR_API_KEY || exit 1
           case $LINEAR_API_KEY in *[![:space:]]*) ;; *) exit 1 ;; esac
           extra=
           if IFS= read -r extra || [ -n "$extra" ]; then exit 1; fi
         } <"$1" || exit 1
         export LINEAR_API_KEY
         exec "$2" serve --config "$3"
       ' d2-daemon "$LANE_ROOT/linear.key" "$release/combined" "$config" \
       >"$LANE_ROOT/daemon.out" 2>&1 &
     daemon_pid=$!
     daemon_started=$(ps -p "$daemon_pid" -o lstart=)
     test -n "$daemon_started"
   else
     printf 'Refusing to start the daemon; retaining %s\n' "$LANE_ROOT" >&2
     false
   fi
   ```

   Wait for the private socket and host identity as in D3 §2; stop if a check fails. Connect
   the dedicated app with D3 §3's separate cleared environment. Capture the app PID and start
   time at launch, then require the matching private host ID and the scratch space. Do not
   start the D3 sample-plugin exercise.

5. In the launch shell, use the dedicated CLI with the same explicit private config. Review
   each proposal, confirm only the listed definition or grant, and stop on any failure or
   refusal. Approve the MCP definition first, then its three read tools separately. Do not
   approve any write tools. Check both approval lists before exercising the panels.

   ```sh
   d2_combine() {
     /usr/bin/env -i PATH="$(lane_path)" HOME="$private_home" TERM="${TERM:-dumb}" \
       "$release/combine" "$@" --config "$config"
   }
   (
     set -e
     for plugin in github jira linear; do
       d2_combine plugin install "$checkout/plugins/$plugin"
     done
     for label in github-prs-repo jira-issues jira-issue-detail jira-auth-status jira-pr-view; do
       d2_combine approvals approve "$label"
     done
     d2_combine approvals list
     d2_combine approvals mcp approve linear
     for tool in list_issues get_issue list_comments; do
       d2_combine approvals mcp approve-tool linear "$tool"
     done
     d2_combine approvals mcp list
   )
   ```

6. In the one private space, use **Add panel → Plugin** and **Split right** or **Split down**
   to place these panels individually: GitHub **Pull requests**, Jira **Open issues** and
   **Issue detail**, and Linear **Linear issues** and **Linear issue detail**. Keep each list
   and the details visible for its checks, with the PR list and Jira detail in separate tiles.
   Approve the reviewed panel execution manifests and their space-setting values separately
   from the install, CLI definitions and MCP grants. Use **Review and approve** in the private
   app or `d2_combine trust list --project "$space_dir"` and
   `d2_combine trust approve "$manifest_hash" --project "$space_dir"`. Placement can approve a
   manifest whose settings are already approved; verify the live panels are approved and the
   lists are populated. Confirm Linear's workspace and team using the populated authorized list
   and the returned issue links, without recording them. An empty Linear list cannot verify
   that the bearer matches the configured workspace/team; stop.

### Check the placed details

| Ordinary row click | Expected in the already placed tiles |
| --- | --- |
| Jira open issue | Jira shows that issue's exact key, summary and description. The Linear detail settles to **No issue selected.** |
| Linear issue | Linear shows that issue's exact key, title and description. Jira loses the earlier issue and settles to **No issue selected.** |
| GitHub PR A (keyed) | Jira shows the linked issue's exact key, title and description, distinct from the Jira list witness. |
| GitHub PR B (no key) | The same visible Jira tile now shows **No issue selected.** and no longer shows A's title or description. It must not be stale, still loading or showing an error. |

Wait for each new draw before proceeding. A selected row, private popup, stale detail,
missing tile or failed read does not count. Do not reopen, refresh, restart or reconnect to
make a check pass. Before quitting, require the D3 §4 unchanged-process checks, the same
private host and the original core pin. Finish while the stand-in is still live.

### Clean up and record the result

Before any service has started, remove the scratch state only if `d2_check_root` passes.
Once any service has started, require the original restricted root and use D3 §§5–6:
account for the app and daemon with the executable, parent and start-time checks, then
recheck the exact isolated core socket against the original non-default pin before stopping
the core. Require `d2_check_root` again before D3 §5 removes the root after the successful
checked stop and socket disappearance. This removes the Linear input, both CLI logins and all
scratch logs/config.
If any identity or shutdown check fails, do not signal by name or delete anything; keep the
scratch state restricted. After verified shutdown, preview and remove only the dedicated
bundle's WebKit data as in D3 §6.

Record the tested revision, protocol and tool versions, verified isolation, provider access
and approval checks, each of the four observations and cleanup outcome. Use witness labels,
not issue keys, private payloads, account names, hostnames, credentials or raw logs.

**Result: not yet run**
