# Installing Combine

Combine has three parts:

- **`combined`**, the daemon. It runs on every machine where your agents run (an *agent host*), as you, next to herdr-core.
- **`combine`**, the CLI on the same machines. It holds `combine mcp` (the agents' MCP shim), `combine approvals`, `combine plugin install` and `combine trust`.
- **Combine**, the desktop app. It runs where you sit (a *client*) and reaches each agent host's daemon over SSH, or over a Unix socket on the same machine.

One machine can be both an agent host and a client. `SPEC.md` is the design; [daemon.md](daemon.md) covers the daemon in more depth.

## Supported platforms

| Platform | Daemon and CLI | App |
| --- | --- | --- |
| macOS, Apple silicon (arm64) | `combined-<version>-aarch64-apple-darwin.tar.gz` | `Combine-<version>-aarch64-apple-darwin.app.zip` |
| macOS, Intel (x86_64) | `combined-<version>-x86_64-apple-darwin.tar.gz` | `Combine-<version>-x86_64-apple-darwin.app.zip` |
| Linux, x86_64 | `combined-<version>-x86_64-unknown-linux-gnu.tar.gz` | `.AppImage` or `.deb` of the same name |
| Linux, arm64 | `combined-<version>-aarch64-unknown-linux-gnu.tar.gz` | `.AppImage` or `.deb` of the same name |

Every file is on the [GitHub release](https://github.com/SquashMerge/combine/releases), with `SHA256SUMS`. The Linux builds are made on Ubuntu 24.04 and need its glibc (2.39) or newer. The macOS app is signed ad hoc, not with an Apple Developer ID, and isn't notarized (see "Install the app").

On Linux the app has no dock badge and no image paste: Ctrl+V in a terminal always sends `^V`, as it does in a Linux terminal. Everything else is the same.

## Requirements

- **herdr-core 0.1** (`herdr-core`, also called `hc`) on every agent host. Combine talks to it through its socket and never starts it.
- **OpenSSH.** The app runs `/usr/bin/ssh`; each remote agent host runs an SSH server you can log in to with a key (macOS: System Settings, General, Sharing, Remote Login).
- **Linux app:** WebKitGTK 4.1. The `.deb` depends on it; the AppImage carries what it needs.

## 1. Install herdr-core

On every agent host, install herdr-core with its own installer:

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh | sh
```

It installs `~/.local/bin/herdr-core` (on macOS, a link to the binary inside `Herdr Core.app`), for macOS and Linux on x86_64 and arm64. It adds the short name `hc` beside it only when no `hc` exists already, since some systems ship another program by that name; this page uses the full path, which is always there. `HC_VERSION=0.1.23` picks a version; `herdr-core update` updates it later. Then start the core and check it:

```sh
~/.local/bin/herdr-core server start
~/.local/bin/herdr-core server status
```

On Linux, herdr-core runs the core as a systemd user service and turns on lingering, so it keeps running after you log out.

## 2. Install `combined` and `combine`

Pick the release and the host's platform, then download the tarball and the checksum list, check the tarball against its line in `SHA256SUMS`, and only then unpack it and install both binaries. This page installs them into `~/.local/bin`, beside herdr-core. The commands in parentheses run in a subshell with `set -e`, so a failed download, a missing checksum line or a mismatch stops everything after it and nothing is installed:

```sh
version=0.1.0
target=aarch64-apple-darwin   # or x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu
base=https://github.com/SquashMerge/combine/releases/download/v$version
(
  set -eu
  file=combined-$version-$target.tar.gz
  curl -fLO "$base/$file"
  curl -fLO "$base/SHA256SUMS"
  awk -v f="$file" '$2 == f' SHA256SUMS >"$file.sha256"
  test -s "$file.sha256"
  if command -v sha256sum >/dev/null; then sha256sum -c "$file.sha256"; else shasum -a 256 -c "$file.sha256"; fi
  tar -xzf "$file"
  mkdir -p ~/.local/bin ~/.local/share/doc/combined
  install -m 0755 "combined-$version-$target/combined" "combined-$version-$target/combine" ~/.local/bin/
  install -m 0644 "combined-$version-$target/LICENSE" "combined-$version-$target/THIRD-PARTY-NOTICES.txt" ~/.local/share/doc/combined/
  ~/.local/bin/combined --version
  ~/.local/bin/combine --version
)
```

Keep the subshell on its own: put it to the left of `&&` or `||`, or in an `if`, and the shell ignores `set -e` inside it, so the steps after a failure run anyway.

On macOS, a binary downloaded with a browser is quarantined; `curl` doesn't set the flag. If macOS refuses to run one, clear it: `xattr -d com.apple.quarantine ~/.local/bin/combined ~/.local/bin/combine`.

The tarball also holds the service file for the platform (`com.squashmerge.combined.plist` on macOS, `combined.service` on Linux), plus `LICENSE` and `THIRD-PARTY-NOTICES.txt` (Combine's license and the notices for the third-party code built into it), which the steps above keep in `~/.local/share/doc/combined/`.

## 3. Configure the daemon (optional)

`combined` reads `~/.config/combine/daemon.json` if it exists. With no file, every default applies, and the defaults fit a normal install. Every field is optional and every path must be absolute:

```json
{
  "version": 1,
  "herdr_core_socket": "/home/me/.local/state/herdr-core/default/default.sock"
}
```

| Field | Meaning | Default |
| --- | --- | --- |
| `herdr_core_socket` | herdr-core's socket | `HC_SOCKET`, else `$XDG_RUNTIME_DIR/herdr-core/<session>.sock` when `XDG_RUNTIME_DIR` is set, else `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>/<session>.sock`, with `<session>` from `HC_SESSION` or `default`; an empty variable counts as unset |
| `data_dir` | the daemon's data directory | `~/Library/Application Support/com.squashmerge.combined` (on Linux too, for now) |
| `socket` | the daemon's socket, at most 103 bytes | `<data_dir>/combined.sock` |

Set `herdr_core_socket` when herdr-core doesn't run in its default session, or when the service manager starts the daemon without the variables above. To find the socket of the default core, look for `default.sock` under `$XDG_RUNTIME_DIR/herdr-core/` (Linux) or `~/.local/state/herdr-core/default/` (macOS). [daemon.md](daemon.md) lists every rule and exit code.

## 4. Run the daemon as a service

The daemon should run whenever you are logged in, and start again when it stops. It exits 3 while herdr-core isn't running, and the service manager retries every 10 seconds. Combine never installs a service itself; you run these commands.

### macOS: launchd

The plist runs `/opt/homebrew/bin/combined serve`. Point it at the binary you installed and at your log file while you install it:

```sh
mkdir -p ~/Library/LaunchAgents ~/Library/Logs
sed -e "s#__HOME__#$HOME#g" -e "s#/opt/homebrew/bin/combined#$HOME/.local/bin/combined#" \
  "combined-$version-$target/com.squashmerge.combined.plist" \
  > ~/Library/LaunchAgents/com.squashmerge.combined.plist
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.squashmerge.combined.plist
launchctl print "gui/$(id -u)/com.squashmerge.combined" | head -20
tail ~/Library/Logs/combined.log
```

launchd starts the daemon with a minimal environment, so the herdr-core socket is the default unless `daemon.json` names one. To restart it after an upgrade: `launchctl kickstart -k gui/$(id -u)/com.squashmerge.combined`. To remove it: `launchctl bootout gui/$(id -u)/com.squashmerge.combined`, then delete the plist.

### Linux: systemd user service

The unit runs `~/.local/bin/combined serve` (`%h/.local/bin/combined`); edit `ExecStart` if you installed it elsewhere.

```sh
mkdir -p ~/.config/systemd/user
install -m 0644 "combined-$version-$target/combined.service" ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now combined.service
systemctl --user status combined.service
journalctl --user -u combined.service -n 20
```

A user service gets `XDG_RUNTIME_DIR`, so it finds the default core's socket the way herdr-core does. For the daemon to keep running after you log out, as herdr-core does, lingering must be on (herdr-core turns it on; check with `loginctl show-user "$USER" -p Linger`). To restart it after an upgrade: `systemctl --user restart combined.service`. To remove it: `systemctl --user disable --now combined.service`, then delete the unit.

## 5. Install the app

### macOS

Download the zip for your Mac (`aarch64` for Apple silicon, `x86_64` for Intel) and check it against `SHA256SUMS`. Only then is it unpacked, into a staging folder beside the destination, and only once `Combine.app` is there does it replace an installed copy; if the swap fails, the old copy is put back. As above, the subshell stops at the first failure:

```sh
version=0.1.0
arch=aarch64          # or x86_64
apps=/Applications    # or ~/Applications
base=https://github.com/SquashMerge/combine/releases/download/v$version
(
  set -eu
  file=Combine-$version-$arch-apple-darwin.app.zip
  curl -fLO "$base/$file"
  curl -fLO "$base/SHA256SUMS"
  awk -v f="$file" '$2 == f' SHA256SUMS >"$file.sha256"
  test -s "$file.sha256"
  shasum -a 256 -c "$file.sha256"
  mkdir -p "$apps"
  stage=$(mktemp -d "$apps/.Combine.XXXXXX")
  ditto -x -k "$file" "$stage"
  test -d "$stage/Combine.app"
  if [ -e "$apps/Combine.app" ]; then mv "$apps/Combine.app" "$stage/Combine.app.old"; fi
  if ! mv "$stage/Combine.app" "$apps/Combine.app"; then
    if [ -e "$stage/Combine.app.old" ]; then mv "$stage/Combine.app.old" "$apps/Combine.app"; fi
    exit 1
  fi
  rm -rf "$stage"
)
```

A failed unpack leaves the installed app as it was, with a `.Combine.*` staging folder you can delete.

`curl` sets no quarantine flag, so a copy installed this way opens like any other app.

**Downloaded with a browser:** the app is signed ad hoc, not with an Apple Developer ID, and isn't notarized, so macOS blocks the first launch of a quarantined copy: it says Apple could not verify that Combine is free of malware. Check the zip against `SHA256SUMS` first, then allow it once:

1. Open Combine, and close the warning.
2. In System Settings, Privacy & Security, find the note that Combine was blocked and click Open Anyway.
3. Confirm the prompt to open Combine.

After that the app opens normally. An update downloaded the same way asks once more. If Open Anyway doesn't appear, clear the flag yourself after checking the zip: `xattr -dr com.apple.quarantine /Applications/Combine.app`.

The app carries `LICENSE` and `THIRD-PARTY-NOTICES.txt` in `Combine.app/Contents/Resources/`.

### Linux

Pick the AppImage or the Debian package, check it against `SHA256SUMS`, and only then install it:

```sh
version=0.1.0
target=x86_64-unknown-linux-gnu   # or aarch64-unknown-linux-gnu
kind=deb                           # or AppImage
base=https://github.com/SquashMerge/combine/releases/download/v$version
(
  set -eu
  file=Combine-$version-$target.$kind
  curl -fLO "$base/$file"
  curl -fLO "$base/SHA256SUMS"
  awk -v f="$file" '$2 == f' SHA256SUMS >"$file.sha256"
  test -s "$file.sha256"
  sha256sum -c "$file.sha256"
  if [ "$kind" = deb ]; then
    sudo apt install "./$file"
  else
    mkdir -p ~/.local/bin
    install -m 0755 "$file" ~/.local/bin/Combine.AppImage
  fi
)
```

- **Debian or Ubuntu:** `apt` pulls in WebKitGTK. The app's command is `combine-app`.
- **AppImage:** run `~/.local/bin/Combine.AppImage`, or just `Combine.AppImage` once `~/.local/bin` is on your `PATH` (Ubuntu's default `~/.profile` adds it when the folder exists at login; otherwise add `export PATH="$HOME/.local/bin:$PATH"` to your shell's profile). It needs FUSE 2 (`libfuse2t64` on Ubuntu 24.04); without it, run it with `--appimage-extract-and-run`.

The Debian package and the AppImage carry `LICENSE` and `THIRD-PARTY-NOTICES.txt` in the app's folder under `/usr/lib/`.

## 6. Add hosts

The app reads its hosts from `hosts.json` in its data directory when it starts:

- macOS: `~/Library/Application Support/com.squashmerge.combine/hosts.json`
- Linux: `~/.local/share/com.squashmerge.combine/hosts.json`

Create the file by hand, then restart the app. The order of `hosts` is the order of the rail. Each entry has a unique `name` and exactly one of `socket` or `ssh`:

```json
{
  "version": 1,
  "hosts": [
    {
      "name": "laptop",
      "socket": "/Users/me/Library/Application Support/com.squashmerge.combined/combined.sock"
    },
    {
      "name": "homebox",
      "ssh": "homebox",
      "combined_path": "/home/me/.local/bin/combined"
    },
    {
      "name": "laptop over ssh",
      "ssh": "me@laptop.local",
      "combined_path": "/Users/me/.local/bin/combined"
    }
  ]
}
```

- **`socket`**: the daemon on this machine. Use the absolute path of its socket, `combined.sock` in the daemon's data directory (or the `socket` of its `daemon.json`), never herdr-core's socket.
- **`ssh`**: a daemon on another machine, as an SSH destination: a host name, `user@host`, or a `Host` alias from `~/.ssh/config`. The app runs `ssh -T -o BatchMode=yes <ssh> <combined_path> connect`.
- **`combined_path`**: the absolute path of `combined` on that host. SSH sessions without a terminal don't read your shell's `PATH`, so a bare name doesn't work. The default is `/opt/homebrew/bin/combined`; set it whenever you installed elsewhere, as this page does.

`BatchMode=yes` means the app can't answer prompts. Before you add an SSH host, log in once in a terminal (`ssh homebox`) to accept its host key after checking the fingerprint, and keep your key in the agent (`ssh-add`). [daemon.md](daemon.md), "Which ssh to use for the bridge", explains which SSH setup keeps typing latency low.

The app records each host's ID in `hosts.json` on first contact and refuses that entry if the host later reports another ID.

## 7. First-run check

On each agent host:

```sh
~/.local/bin/herdr-core server status         # herdr-core is running
~/.local/bin/combined --version               # combined 0.1.0 ...
ls -l "$HOME/Library/Application Support/com.squashmerge.combined/combined.sock"
```

The socket exists once the daemon has started. If it doesn't, read the daemon's log (`~/Library/Logs/combined.log`, or `journalctl --user -u combined.service`): exit 3 means it can't reach herdr-core, exit 2 a configuration problem.

From the client, check the SSH bridge to a remote host. This sends the protocol's `hello` for version 22 and prints the reply, which holds `welcome` with `protocol_version:22` and the host's ID:

```sh
printf '\000\000\000\047\001{"type":"hello","protocol_version":22}' \
  | ssh -T -o BatchMode=yes homebox /home/me/.local/bin/combined connect | xxd | head
```

Then start some agents in herdr-core on the host (`~/.local/bin/herdr-core run --bg claude`, for example), open the app, and the host's spaces and terminals appear in the rail. A host that can't be reached shows why under its name, with a Retry button.

To let agents build panels, register the MCP shim per project, never user-global: in the project's `.mcp.json`, an entry whose `command` is `combine` (or its absolute path, if `~/.local/bin` isn't on the agents' `PATH`) and whose `args` is `["mcp"]`; or `claude mcp add --scope project combine -- combine mcp`. SPEC.md, "Agent integration", describes the tools it serves.

## Upgrading

Replace `combined` and `combine` with the new release's, then restart the service (above). Replace `LICENSE` and `THIRD-PARTY-NOTICES.txt` in `~/.local/share/doc/combined/` too. The app and every daemon it connects to must speak the same protocol version: until Combine promises compatibility, upgrade the app and all daemons together. A mismatch shows `protocol version mismatch: client <c>, daemon <d>` under the host.

## Building from source

`tools/release/build <output dir>` builds the same artifacts as a release on the machine it runs on: on a Mac, both macOS architectures (`rustup target add aarch64-apple-darwin x86_64-apple-darwin`); on Linux, the machine's own. It needs the Rust and Node versions in `.github/workflows/verify.yml`, and on Linux Tauri's build packages:

```sh
sudo apt-get install build-essential file libayatana-appindicator3-dev librsvg2-dev libssl-dev \
  libwebkit2gtk-4.1-dev libxdo-dev pkg-config
```

The build checks each tarball, macOS app and Debian package for `LICENSE` and `THIRD-PARTY-NOTICES.txt` as committed, so run it from a git checkout. After a change to the frontend's runtime dependencies, regenerate the notices (`AGENTS.md`, "Third-party notices").
