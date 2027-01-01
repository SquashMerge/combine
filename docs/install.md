# Installing Combine

Combine has three parts:

- **`combined`**, the daemon. It runs on every machine where your agents run (an *agent host*), as you, next to herdr-core.
- **`combine`**, the CLI on the same machines. It holds `combine mcp` (the agents' MCP shim), `combine approvals`, `combine plugin setup`, `combine plugin install`, `combine plugin uninstall` and `combine trust`. The app's **Plugins** screen also uses it, so keep it next to `combined`.
- **Combine**, the desktop app. It runs where you sit (a *client*) and reaches each agent host's daemon over SSH, or over a Unix socket on the same machine.

One machine can be both an agent host and a client.

**On a Mac, start with the app:** it can install the rest there, see [Set up this Mac from the app](#set-up-this-mac-from-the-app). Later it also [updates](#update-this-mac-from-the-app) and [removes](#remove-combine-with-the-app) it. For other machines, for Linux, and to do it by hand, follow steps 1 through 6 in order: install `combined`, `combine`, herdr-core and the daemon service on each agent host; then install the desktop app on your client, add your hosts to `hosts.json`, install the starter plugins you want and place your first panel.

`SPEC.md` is the design; [daemon.md](daemon.md) covers running the daemon from source on macOS; [guide.md](guide.md) covers everyday use once Combine is running.

## License

Combine is source-available under the [Business Source License 1.1](../LICENSE) (`BUSL-1.1`), so check that your use is covered before you install it. Production use is free if you are an individual, if you use Combine for non-commercial, educational or research purposes, or if you are an organization that, together with its affiliates, has no more than 5 employees and contractors, less than US$5,000,000 in annual gross revenue and less than US$50,000,000 in total outside funding raised. Anyone may evaluate it in production for up to 30 days. None of this covers offering Combine, or a product substantially derived from it, to third parties as a commercial hosted service or embedded product. Any other production use needs a commercial license: write to support@squashmerge.ai. Each version becomes available under the Apache License 2.0 three years after it was first publicly distributed. This is a summary; the text of the [LICENSE](../LICENSE) governs.

`install-cli` and the app's first start say this too, in short. `combine license` prints the text, and **About Combine** in the app shows it.

## Supported platforms

| Platform | Daemon and CLI | App |
| --- | --- | --- |
| macOS, Apple silicon (arm64) | `combined-<version>-aarch64-apple-darwin.tar.gz` | `Combine-<version>-aarch64-apple-darwin.app.zip` |
| macOS, Intel (x86_64) | `combined-<version>-x86_64-apple-darwin.tar.gz` | `Combine-<version>-x86_64-apple-darwin.app.zip` |
| Linux, x86_64 | `combined-<version>-x86_64-unknown-linux-gnu.tar.gz` | `.deb` or `.AppImage` of the same name |
| Linux, arm64 | `combined-<version>-aarch64-unknown-linux-gnu.tar.gz` | `.deb` or `.AppImage` of the same name |

Every file is on the [GitHub release](https://github.com/SquashMerge/combine/releases), alongside `SHA256SUMS`. The Linux builds are made on Ubuntu 24.04 and need its glibc (2.39) or newer. The macOS app is signed ad hoc (not with an Apple Developer ID) and isn't notarized; see [Install the app](#4-install-the-app).

On Linux, the app has no dock badge and no image paste: Ctrl+V in a terminal always sends `^V`, as it does in a Linux terminal. Its app shortcuts use Ctrl where macOS uses Cmd (Ctrl+K for the command palette), and links open in your browser through the system's `xdg-open` (see [Requirements](#requirements)). On a Linux agent host, the daemon can't launch stdio MCP servers for plugin loaders; HTTPS MCP servers work. See the [user guide](guide.md) for details.

## Requirements

- **[herdr-core](https://github.com/herdrdev/herdr-core) 0.1.23 or newer** (`herdr-core`, also called `hc`) on every agent host. Combine uses the one you have. If you have none, step 1 installs it.
- **OpenSSH.** The app runs `/usr/bin/ssh`; each remote agent host runs an SSH server you can log in to with a key (macOS: System Settings, General, Sharing, Remote Login).
- **git 2.38 or newer** (2.45 for a partial clone) on an agent host, for the Local changes panel, the changes in a project file, and lines of code below a permalink to one of the project's own commits. Combine looks for it in fixed places, not on your `PATH`: on macOS in the Command Line Tools, Xcode, `/opt/homebrew/bin` and `/usr/local/bin`, on Linux in `/usr/bin` and `/usr/local/bin`. Everything else works without it.
- **Linux app:** WebKitGTK 4.1 in version 2.42 or newer (the `.deb` asks for 2.50), and `xdg-open` from `xdg-utils` to open links in your browser. The `.deb` depends on both. The AppImage carries WebKitGTK but not `xdg-open`: it runs the host's, from `/usr/bin`, `/usr/local/bin` or `/run/current-system/sw/bin`, so install `xdg-utils` if it's missing (`sudo apt install xdg-utils` on Debian or Ubuntu). Without it, links don't open.

## Set up this Mac from the app

`Combine.app` brings along everything a Mac needs to run agents, for that Mac's processor.

1. [Install the app](#macos) and open it.
2. In the left rail, click **Set up this Mac**. It is also in the **Combine** menu and in the command palette (Cmd+K).
3. Combine looks at this Mac and lists what it would do. Nothing is changed until you click **Set up this Mac** below the list.
4. When it says that this Mac is ready, copy the command for each agent you use, run it in a terminal, and click **New space…**.

It installs `combined`, `combine` and the starter plugins in `~/.local/bin`, and herdr-core if this Mac has none. Then it adds the background service `~/Library/LaunchAgents/com.squashmerge.combined.plist`, starts it, and adds this Mac to the app's `hosts.json`. It doesn't change your shell files or your agents' settings, and it replaces nothing that is already there. The starter plugins can show GitHub, Jira and Linear beside your terminals once you [turn them on](guide.md#the-plugins-screen).

It doesn't install Claude Code, Codex or any other agent. Install the ones you use yourself, and sign in to them, as their own guides say.

**You can close the page** while it works. If you quit Combine, an installation that has begun goes on by itself, but this Mac may not be added to the app yet. Open Combine and **Set up this Mac** again, and you can finish the rest.

**Before you click,** Combine looks at this Mac. If it finds something it isn't sure about, it says so, offers no setup and changes nothing:

- **Combine is here already, in an older version:** then the window offers to [update it](#update-this-mac-from-the-app). If it is newer than the app, install the newer app.
- **An installation may still be running:** wait a few minutes, then click **Look again**. If it was interrupted, and surely isn't running any more (after a restart of the Mac it isn't), remove its lock with the command on the page.
- **The background service is switched off:** turn it on in **System Settings → General → Login Items & Extensions**, then click **Look again**.
- **A part of Combine is there already:** go on by hand from step 1.

**After you clicked,** it can still stop, for instance when the background service is switched off or doesn't answer. What was done until then stays: the programs, herdr-core and the service's file may be there already. The page shows which steps are done, which one failed, which never started, and which may still be running. Do what the page says, then click **Look again**: Combine offers to do what is left, or says what is in the way.

**To undo it,** whether it got to its end or not, see [Remove Combine from a Mac](#remove-combine-from-a-mac).

Then go on with [Open your first panel](#open-your-first-panel).

## 1. Install `combined` and `combine`

Pick the release version and your host's target. In a fresh download directory, use the block below to verify the tarball against `SHA256SUMS`, unpack it, and run its `install-cli` helper. The helper puts both binaries and their matching `combine-starters` directory in `~/.local/bin`, and [herdr-core](#herdr-core) too if the machine has none. It doesn't start the daemon or herdr-core, and it grants no approvals. The same steps replace a previous install; don't copy just the `combine` binary or merge the starter directories by hand. The app bundle alone doesn't install the host CLI.

```sh
version=0.3.0
target=aarch64-apple-darwin   # or x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu
base=https://github.com/SquashMerge/combine/releases/download/v$version
(
  set -eu
  file=combined-$version-$target.tar.gz
  curl -fLO "$base/$file"
  curl -fLO "$base/SHA256SUMS"
  awk -v f="$file" '$2 == f { print; n++ } END { exit (n != 1) }' SHA256SUMS >"$file.sha256"
  if command -v sha256sum >/dev/null; then sha256sum -c "$file.sha256"; else shasum -a 256 -c "$file.sha256"; fi
  test ! -e "combined-$version-$target" && test ! -L "combined-$version-$target" || exit 1
  tar -xzf "$file"
  (cd "combined-$version-$target" && sh ./install-cli)
  mkdir -p ~/.local/bin ~/.local/share/doc/combined
  install -m 0644 "combined-$version-$target/LICENSE" "combined-$version-$target/THIRD-PARTY-NOTICES.txt" ~/.local/share/doc/combined/
  ~/.local/bin/combined --version
  ~/.local/bin/combine --version
)
```

Keep the subshell on its own: if you place it to the left of `&&` or `||`, or inside an `if`, the shell ignores `set -e` and runs later steps even after a failure.

When it worked, `install-cli` prints `Installed combine, combined and starter plugins in <path>`, and the last two lines print `combined 0.3.0 (protocol 33)` and `combine 0.3.0 (protocol 33)`.

Put `$HOME/.local/bin` on your `PATH`, or invoke `$HOME/.local/bin/combine` directly. The helper allows only one install at a time in that directory. If an interrupted installer left an empty `.combine-install.lock` there, remove it with `rmdir` only after checking that no installer is running. The helper stages the copies before replacing the installed artifacts, but the two binaries and starter tree do not change as one transaction. If the helper reports an incomplete install, check the error and rerun `sh ./install-cli` from a freshly unpacked, verified archive. An interrupted install can also leave a `.combine-install.` folder with a random ending there; delete it once no installer is running. A CLI with missing or mismatched starter resources refuses setup.

On macOS, files downloaded with a browser are quarantined (`curl` does not set the flag). If macOS refuses to run a binary, clear the flag: `xattr -d com.apple.quarantine ~/.local/bin/combined ~/.local/bin/combine`.

The tarball also includes `LICENSE` and `THIRD-PARTY-NOTICES.txt` (Combine's license and third-party notices), which the script above installs into `~/.local/share/doc/combined/`, and the platform's service file (`com.squashmerge.combined.plist` on macOS, `combined.service` on Linux), which you install in [step 3](#3-run-the-daemon-as-a-service).

### herdr-core

After Combine's own files, `install-cli` looks for `herdr-core` on your `PATH`, in `~/.local/bin` and in Homebrew's folders:

- **None there:** it installs the bundled one, unchanged from herdr-core's own release, as herdr-core's own installer does. That is `~/.local/bin/herdr-core`, on macOS a link into the signed `Herdr Core.app` in `~/.local/share/herdr-core`, and `hc` if you have no other `hc`. From then on it is yours: `herdr-core update` updates it, and Combine never does.
- **0.1.23 or newer:** it is used as it is.
- **Older:** it is left alone, and `install-cli` prints the command that updates it. Run that yourself: the daemon doesn't start an older one.
- **Only the app, without its link in `~/.local/bin`** (macOS): it is left alone, and `install-cli` prints the command that links it.

The daemon starts herdr-core when it isn't running, and never stops, restarts or updates it. See [daemon.md](daemon.md#starting-herdr-core), also for how to keep it stopped.

### Starter plugins

The easiest way is from the app, after [step 5](#5-add-hosts): click **Plugins…** in the rail, choose the host, click **Review** next to a starter and confirm. Or, on each host that will run the panels, run the commands you need in your own terminal:

```sh
combine plugin setup github
combine plugin setup jira
combine plugin setup linear
```

- **GitHub:** installs the GitHub issue, pull request and Actions panels; review the `gh` source definitions for lists and details.
- **Jira:** installs the Jira issue list and detail panels; review the `acli` definitions for Jira and the `gh` definition for looking up a selected GitHub pull request.
- **Linear:** installs the Linear issue list and detail panels; review the HTTPS MCP server and its exact `list_issues`, `get_issue` and `list_comments` tool grants.

Each command shows the bundled release, panels, sources and pending grants, then asks once before installing or updating anything. Add `--show-files` to review individual files. When it worked, setup prints a summary such as `Plugin installed/updated; source settings updated: <name> <release> (plugin hash <hash>)` (or `Up to date: <name> <release> (plugin hash <hash>)` if already current). The first part says what changed, so it can also report only the plugin or only the source settings. Setup doesn't sign in to providers, place panels, or approve their execution manifests or space settings. See [the provider walkthroughs](guide.md#starter-plugins) for prerequisites (including signing in to `gh` or `acli`, or setting the Linear API key on the daemon) and first use.

**Manual install (alternative):** `combine plugin setup` is only for the three shipped starters at host scope. To install a third-party plugin, install a plugin for one project only (`--project <path>`), or manage host allowlist entries by hand, install the plugin folder with `combine plugin install <dir>` and approve sources with `combine approvals` or `combine approvals mcp`. See [plugins.md](plugins.md) and each starter's `README.md` under `plugins/`.

**After upgrading Combine**, use the same archive installer, then click **Review update** on the Plugins screen for the starters you use, or rerun setup for them. An intact, identical install with unchanged source definitions reports **Up to date** without a prompt or writes. Setup doesn't restore an unchanged revoked grant; follow its manual approval instructions if you want the grant back. If setup reports that it installed the plugin but couldn't update the source settings, fix the reported error and rerun to review the remaining changes. If the installed plugin store is damaged, follow the command's repair instructions rather than treating it as up to date.

Setup changes the host install only. A project install of the matching major wins over it. A pin in `.workspace/plugins.lock.json` applies to the selected install's release **and** hash (`lockfile_mismatch`); if your space uses the updated host install, update its pin manually using the release and hash setup prints. Same-major panel references still work, but the changed execution manifest of a panel using the updated host install needs its normal approval. If no install matches a saved panel's major (`plugin_wrong_major`), install a matching release or place the panel again at the new major.

## 2. Configure the daemon (optional)

`combined` reads `~/.config/combine/daemon.json` if it exists. With no file, every default applies and fits a normal install — skip this step if you don't need custom paths. If you create it, `"version": 1` is required. Every other field is optional, and every path must be absolute:

```json
{
  "version": 1,
  "herdr_core_socket": "/home/me/.local/state/herdr-core/default/default.sock"
}
```

| Field | Meaning | Default |
| --- | --- | --- |
| `herdr_core_socket` | herdr-core's socket | `HC_SOCKET`, else `$XDG_RUNTIME_DIR/herdr-core/<session>.sock` when `XDG_RUNTIME_DIR` is set (on Linux `/run/user/<uid>` stands in for it if that folder exists), else `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>/<session>.sock`, with `<session>` from `HC_SESSION` or `default`; an empty variable counts as unset |
| `data_dir` | the daemon's data directory | `~/Library/Application Support/com.squashmerge.combined` (on Linux too, for now) |
| `socket` | the daemon's socket, at most 103 bytes | `<data_dir>/combined.sock` |

Set `herdr_core_socket` if herdr-core runs in a non-default session, or if your service manager starts `combined` without the environment variables above. The default core's socket is `default.sock` under `$XDG_RUNTIME_DIR/herdr-core/` (Linux) or `~/.local/state/herdr-core/default/` (macOS). See [daemon.md](daemon.md) for every field rule and exit code.

## 3. Run the daemon as a service

The daemon should run whenever you are logged in, and start again when it stops. It starts herdr-core if that isn't running. When it can't, it exits 3 and the service manager retries every 10 seconds. If you [set this Mac up from the app](#set-up-this-mac-from-the-app), the service is there already. Otherwise Combine installs none; you run these commands.

### macOS: launchd

The plist runs `/opt/homebrew/bin/combined serve`. For a new service, point it at the binary you installed and at your log file. Create the plist privately and don't overwrite an existing one, which may already contain service credentials:

```sh
mkdir -p ~/Library/LaunchAgents ~/Library/Logs
(
  set -euC
  umask 077
  sed -e "s#__HOME__#$HOME#g" -e "s#/opt/homebrew/bin/combined#$HOME/.local/bin/combined#" \
    "combined-$version-$target/com.squashmerge.combined.plist" \
    > ~/Library/LaunchAgents/com.squashmerge.combined.plist
)
```

After creating the plist, load the service:

```sh
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/com.squashmerge.combined.plist
launchctl print "gui/$(id -u)/com.squashmerge.combined" | head -20
tail ~/Library/Logs/combined.log
```

When it worked, `launchctl print` shows `state = running`, `~/Library/Logs/combined.log` has no exit 2 or exit 3 errors, and the daemon's socket exists. The default is `~/Library/Application Support/com.squashmerge.combined/combined.sock`; if `daemon.json` sets `socket`, check that path, or `<data_dir>/combined.sock` if it sets only `data_dir`.

launchd starts the daemon with a minimal environment, so it uses the default herdr-core socket unless `daemon.json` names another one.

- **Restart after an upgrade:** `launchctl kill SIGTERM gui/$(id -u)/com.squashmerge.combined`. The daemon saves what is pending and ends, and launchd starts the new one within about 10 seconds.
- **Remove the service:** `launchctl bootout gui/$(id -u)/com.squashmerge.combined`, then delete the plist. To remove all of Combine, see [Remove Combine from a Mac](#remove-combine-from-a-mac).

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

When it worked, `systemctl --user status` shows `active (running)`, the journal has no exit 2 or exit 3 errors, and the daemon's socket exists. The default is `~/Library/Application Support/com.squashmerge.combined/combined.sock`; if `daemon.json` sets `socket`, check that path, or `<data_dir>/combined.sock` if it sets only `data_dir`.

A systemd user service receives `XDG_RUNTIME_DIR`, so it finds the default core's socket the same way herdr-core does. For the daemon to keep running after you log out (as herdr-core does), lingering must be on; herdr-core enables it automatically, and you can check with `loginctl show-user "$USER" -p Linger`.

- **Restart after an upgrade:** `systemctl --user restart combined.service`
- **Remove the service:** `systemctl --user disable --now combined.service`, then delete the unit.

## 4. Install the app

### macOS

Download the zip for your Mac (`aarch64` for Apple silicon, `x86_64` for Intel) and verify it against `SHA256SUMS`. The script unpacks into a staging folder beside the destination and swaps `Combine.app` into place only after verifying it exists; if the move fails, it restores the previous copy. As above, the subshell stops at the first failure:

```sh
version=0.3.0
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

**If you downloaded with a browser:** the app is signed ad hoc (not with an Apple Developer ID) and isn't notarized, so macOS blocks the first launch of a quarantined copy with a warning that Apple could not verify it is free of malware. Check the zip against `SHA256SUMS` first, then allow it once:

1. Open Combine, then close the warning.
2. Open **System Settings → Privacy & Security**, find the note that Combine was blocked, and click **Open Anyway**.
3. Confirm the prompt to open Combine.

After that, Combine opens normally. An update downloaded with a browser asks once more. If **Open Anyway** doesn't appear, clear the quarantine flag after checking the zip: `xattr -dr com.apple.quarantine /Applications/Combine.app`.

The app carries `LICENSE` and `THIRD-PARTY-NOTICES.txt` in `Combine.app/Contents/Resources/`.

### Linux

On Debian or Ubuntu take the Debian package, elsewhere the AppImage. The package uses your system's WebKitGTK, which gets its security fixes from your system. The AppImage carries its own WebKitGTK, which gets security fixes only with Combine's releases. It has no AppArmor profile, so on Ubuntu 23.10 and later its web pages go without WebKit's sandbox. Check the file against `SHA256SUMS`, and only then install it:

```sh
version=0.3.0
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

- **Debian or Ubuntu:** `apt` pulls in WebKitGTK and `xdg-utils`. It also takes `bubblewrap` and `xdg-dbus-proxy`, which the app can do without; WebKit's sandbox for web pages is made with them. On Ubuntu 23.10 and later the package installs an AppArmor profile for `/usr/bin/combine-app`, without which Ubuntu refuses that sandbox, and takes it away again when it is removed. An update replaces the profile; your own changes to it go into `/etc/apparmor.d/local/combine-app`. Launch the app with `combine-app`.
- **AppImage:** run `~/.local/bin/Combine.AppImage`, or `Combine.AppImage` once `~/.local/bin` is on your `PATH` (Ubuntu's default `~/.profile` adds it when the folder exists at login; otherwise add `export PATH="$HOME/.local/bin:$PATH"` to your shell's profile). It needs FUSE 2 (`libfuse2t64` on Ubuntu 24.04); without FUSE 2, pass `--appimage-extract-and-run`. It opens links with the host's `xdg-open`, so install `xdg-utils` if it's missing (`sudo apt install xdg-utils` on Debian or Ubuntu). It takes light or dark from the desktop when it starts, so start it again after you switch.

The Debian package and the AppImage carry `LICENSE` and `THIRD-PARTY-NOTICES.txt` in the app's folder under `/usr/lib/`.

When the app install worked, opening Combine shows its window with `Combine isn’t connected to a machine yet.` and the path of `hosts.json` in the left rail until you complete step 5.

## 5. Add hosts

The app reads its hosts from `hosts.json` in its data directory when it starts:

- macOS: `~/Library/Application Support/com.squashmerge.combine/hosts.json`
- Linux: `~/.local/share/com.squashmerge.combine/hosts.json` by default; if `XDG_DATA_HOME` is set to an absolute path, the app reads `$XDG_DATA_HOME/com.squashmerge.combine/hosts.json` instead

For the Mac you sit at, [the app's setup](#set-up-this-mac-from-the-app) writes the entry. Otherwise create the file by hand, then restart the app. The order of `hosts` is the order of the rail. Each entry has a unique `name` and exactly one of `socket` or `ssh`:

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
- **`ssh`**: a daemon on another machine, as an SSH destination: a host name, `user@host`, or a `Host` alias from `~/.ssh/config`. The app runs `ssh -T -o BatchMode=yes -o ClearAllForwardings=yes <ssh> <combined_path> connect`, so ports that your `~/.ssh/config` forwards for that host stay free.
- **`combined_path`**: the absolute path of `combined` on that host. SSH sessions without a terminal don't read your shell's `PATH`, so a bare name doesn't work. The default is `/opt/homebrew/bin/combined`; set it whenever you installed elsewhere, as this page does.

`BatchMode=yes` means the app cannot answer interactive prompts. Before adding an SSH host, log in once in a terminal (`ssh homebox`) to verify its fingerprint and accept its host key, and keep your key loaded in `ssh-agent` (`ssh-add`). See [daemon.md](daemon.md), "Which ssh to use for the bridge", for SSH setups that keep typing latency low.

On first contact, the app records each host's ID in `hosts.json` and refuses that entry if the host later reports a different ID.

When it worked, restarting Combine lists each configured host in the rail with `Connected` under its name. If a host fails, the rail shows the reason under its name along with a **Retry** button. A dropped connection shows a countdown and reconnects by itself.

## 6. First-run check

On each agent host:

```sh
herdr-core server status                       # core is running
~/.local/bin/combined --version               # combined 0.3.0 (protocol 33)
ls -l "$HOME/Library/Application Support/com.squashmerge.combined/combined.sock"
```

That is the default socket path; use your own if `daemon.json` sets `socket` or `data_dir` (see step 2). When it worked, the file is a Unix socket with permissions `srw-------`. If it is missing, read the daemon's log (`~/Library/Logs/combined.log`, or `journalctl --user -u combined.service`): exit 3 means it can't reach or start herdr-core, exit 2 a configuration or lock problem.

From the client, check the SSH bridge to a remote host. This sends the protocol's `hello` and prints the reply. Combine 0.3.0 speaks protocol 33:

```sh
printf '\000\000\000\047\001{"type":"hello","protocol_version":33}' \
  | ssh -T -o BatchMode=yes homebox /home/me/.local/bin/combined connect | xxd | head
```

When it worked, the reply contains `"type":"welcome"`, `"protocol_version":33` and `"host_id"`. A `hello` for any other version gets `version_mismatch` before the daemon closes.

### Open your first panel

1. In Combine, pick a space in the rail. If your host has no spaces yet, click **New space…** in the rail to create one in an existing project folder (or start an agent on the host with `~/.local/bin/herdr-core run --bg claude`).
2. Click `+` on a tile (or split the tile first), choose **Plugin**, and pick a panel from a [starter](#starter-plugins) you installed (for example **Issues** under `github`), or **Built-in → Events** if you skipped starters. If no plugin is installed yet, set up a starter first (the picker's **Open Plugins** button takes you to the Plugins screen).
3. If the panel needs space settings (such as Jira's site and project, or Linear's workspace and team), fill them in and save them for the space when prompted.
4. When it worked: if the panel reads space settings you haven't approved yet, it shows **Needs your approval** with a **Review and approve** button; once approved, it loads and shows **Current** with your data.

### Register the MCP server

To let agents build panels and use the Tracker, register `combine mcp` with them on each agent host. Once for all your projects is the simplest:

- **Claude Code:** `claude mcp add --scope user combine -- combine mcp`
- **Codex:** `codex mcp add combine -- combine mcp`, then add this line under `[mcp_servers.combine]` in `~/.codex/config.toml`, so that Combine learns which terminal the agent is in (not with a shared `codex app-server`, where Combine goes by the project folder):

  ```toml
  env_vars = ["HC_TERMINAL_ID", "HC_TERMINAL_SOCKET"]
  ```

- **OpenCode:** `opencode mcp add --global combine -- combine mcp`
- **Antigravity:** `agy mcp add combine combine mcp`

For one project only, run `claude mcp add --scope project combine -- combine mcp` in it for Claude Code, or add the server to that project's `.mcp.json`:

```json
{
  "mcpServers": {
    "combine": {
      "command": "combine",
      "args": ["mcp"]
    }
  }
}
```

Restart agents that are running. An agent that is in none of your spaces, neither by its terminal nor by its folder, shows the `combine` server as failed. That is expected there, and does no harm.

If `~/.local/bin` isn't on your agents' `PATH`, use the absolute path of `combine` as the command.

When it worked, an agent started in one of your spaces sees Combine's MCP tools (such as `show_diagram` and `create_panel`). See [guide.md](guide.md) for everyday use, [plugins.md](plugins.md) for writing plugins, and `SPEC.md`, "Agent integration", for the full MCP specification.

## Upgrading

The app and every daemon it connects to must speak the same protocol version. Until Combine promises cross-version compatibility, upgrade the app and all daemons together when a release changes the protocol version. A host that doesn't fit isn't connected, and the rail says that its Combine is older or newer than the app. Versions up to 0.3.0 show `protocol version mismatch: client <c>, daemon <d>` instead, where `client` is the app; a newer one has these numbers in **About Combine**.

### Update this Mac from the app

An app newer than 0.3.0 can update the Combine on its own Mac, also one you installed by hand with the paths of this page.

1. Quit Combine, [install the new app](#4-install-the-app) and open it.
2. In the rail, click **Update this Mac…** below this Mac's name. If it isn't there, choose **Set up this Mac…** in the **Combine** menu.
3. Combine shows both versions and what it would do. Nothing is changed until you click **Update this Mac**.
4. When it says that this Mac is updated, restart the agents that were running: they get Combine's tools back then. Starter plugins may have updates of their own, under **Plugins…**.

It replaces `combined`, `combine` and the starter plugins, and restarts the background service. herdr-core, your terminals and agents, your data and the settings stay as they are. It doesn't go back to an older version.

If Combine finds something it isn't sure about, it says so and changes nothing. If an update stops halfway, open the same window again: it offers **Finish the update**, or says what is in the way.

Update your other machines by hand.

### By hand

Rerun the tarball install from [step 1](#1-install-combined-and-combine) (which updates `combined`, `combine`, `combine-starters`, `LICENSE` and `THIRD-PARTY-NOTICES.txt`, and leaves herdr-core as it is), restart the service (see [Run the daemon as a service](#3-run-the-daemon-as-a-service)), install the app again from [step 4](#4-install-the-app), and update the starter plugins you use, from the Plugins screen or with `combine plugin setup <provider>`.

### From 0.2 to 0.3

0.2.0 and 0.2.1 speak protocol 29 and 0.3.0 speaks protocol 33, so they don't connect to each other. Upgrade the app and the daemon on every host in one go. Your terminals and agents keep running meanwhile, and nothing needs approving again: the starter plugins are the same releases as in 0.2.

0.3.0 also closes a gap in web page panels: a page could reach a site it doesn't name, or a program on your own computer, if a site it does name redirected its WebSocket there. Web pages have no WebSocket any more, so one that used it has to load its data another way. [App URLs](guide.md#your-running-app-as-a-tab) keep it. If you come from 0.2.0, you also get 0.2.1's fix for links that a page's own script clicked.

1. **On each agent host,** install `combined` and `combine` 0.3.0 together ([step 1](#1-install-combined-and-combine)) and restart the service. herdr-core stays as it is. If `install-cli` says that yours is older than 0.1.23, run the command it prints: this daemon starts herdr-core when it isn't running, but not an older one.
2. **On every client,** quit Combine, install the 0.3.0 app ([step 4](#4-install-the-app)) and open it. On Linux, the `.deb` now needs WebKitGTK 2.50 or newer.
3. **Reconnect the agents.** `combine mcp` ends when the daemon restarts and doesn't reconnect by itself. In an agent that was running, restart its `combine` MCP server, or the agent.

**While versions are mixed,** the host shows why it doesn't connect. The 0.3.0 app shows `protocol version mismatch: client 33, daemon 29` for a host that still runs 0.2: upgrade it, then click **Retry** under its name. A 0.2 app shows `client 29, daemon 33` for a host you have upgraded: upgrade that app. An app that is still running stays the old version until you quit it.

**Set up this Mac** in the 0.3.0 app doesn't upgrade. On a Mac that runs 0.2, follow the steps above. A newer app [can do it](#update-this-mac-from-the-app).

**Going back to 0.2** isn't supported. 0.2 refuses a plugin that brings its own page or asks for a longer run (`time_limit_secs`), and a settings file in which a CLI source has a `timeout_ms` over 8000.

### From 0.1.0 to 0.3

Go straight to 0.3.0.

0.1.0 speaks protocol 23 and 0.3.0 speaks protocol 33, so they don't connect to each other. Upgrade the app and the daemon on every host in one go. Your terminals and agents keep running meanwhile.

1. **On each agent host,** install `combined` and `combine` 0.3.0 together ([step 1](#1-install-combined-and-combine)) and restart the service. An older `combine` or `combined` refuses some of the files the newer one writes. herdr-core stays as it is. If `install-cli` says that yours is older than 0.1.23, run the command it prints: this daemon starts herdr-core when it isn't running, but not an older one.
2. **On your client,** quit Combine, install the 0.3.0 app ([step 4](#4-install-the-app)) and open it. On Linux, the `.deb` now needs WebKitGTK 2.50 or newer. A host that still runs 0.1.0 shows `protocol version mismatch: client 33, daemon 23`: upgrade it, then click **Retry** under its name. The 0.1.0 app shows `client 23, daemon 33` for a host you have upgraded.
3. **Let the new daemon see your panels before you update a plugin.** Approving a plugin's panels together works only for panels that this run of the daemon has found approved with the old plugin. After its restart the daemon reads the panels of the spaces in the rail by itself, which can take a moment. Open the spaces whose panels matter to you and check that they show their data. Don't run `combine plugin setup` before the restart, and don't restart the daemon again before step 5 is done: either way the panels ask one by one.
4. **Update the starter plugins.** Click **Plugins…**, choose the host and click **Review update** on each starter. GitHub goes from 2.2.1 to 2.5.0, Jira from 2.1.1 to 2.2.0 and Linear from 1.0.1 to 1.1.0. GitHub's review names four new sources that read from GitHub: `github-pr-files`, `github-pr-review`, `github-branch-pr` and `github-file`. The sources you approved before stay approved. If the review offers **Also approve the N panels you already use**, tick it to do step 5 for those panels at once. If a project pins the starter, copy the plugin hash under **Show files** before you confirm: step 5 needs it.
5. **Approve the panels again.** An update makes a plugin's panels ask for your approval.
   - If a project pins the starter in `.workspace/plugins.lock.json` and uses the host's install, first put in the new release and the plugin hash you copied from its review. Until then its panels stop with `lockfile_mismatch` and can't be approved.
   - If **Approve panels** is on the plugin's row, it approves the panels it names together.
   - Any other panel, and the detail popups and **Reviews** in Local changes, ask when you open them: click **Review and approve** there.
6. **Reconnect the agents.** `combine mcp` ends when the daemon restarts and doesn't reconnect by itself. In an agent that was running, restart its `combine` MCP server, or the agent.

**Going back to 0.1.0** isn't supported. 0.1.0 can't read some files once a newer Combine has used its new features:

- **On the host:** the layout of a space with more than one layout tab or a named one, and `~/.config/combine/trust.json` with the approval of a web page or of a detail popup for every space.
- **On your client:** the app's `hosts/<host-id>.json`, once a space of that host has had a second layout tab. The 0.1.0 app then uses its defaults for that host, such as the order of spaces, and saves nothing for it.

## Remove Combine from a Mac

This undoes [Set up this Mac](#set-up-this-mac-from-the-app), also one that didn't get to its end, and an installation by hand with the paths of this page.

**herdr-core stays, with the terminals and agents that run in it.** They are yours and don't need Combine: `~/.local/bin/herdr-core ls` in a terminal lists them. Leave its programs `herdr-core` and `hc` in `~/.local/bin`, and its folders `herdr-core` in `~/.local/share`, `~/.local/state` and `~/.config`, as they are. Your projects stay as they are too, with what is in their `.workspace` folders. If you also want to remove herdr-core, follow [its own documentation](https://github.com/herdrdev/herdr-core); that ends every terminal it runs.

### Remove Combine with the app

An app newer than 0.3.0 does it for you:

1. Choose **Set up this Mac…** in the **Combine** menu and click **Remove from this Mac…**.
2. Combine lists what goes and what stays. Nothing is changed until you click **Remove Combine from this Mac**.
3. At the end it says what is left for you to do: your agents' settings, the line in `~/.zprofile`, [your data](#delete-your-data-too) and the app itself. You can also quit Combine there, or set this Mac up again.

It takes this Mac out of the app's list, stops the background service, and deletes its file, the programs, the starter plugins and the note that tells phone apps where Combine is. All your data stays. Once the window shows that it is stopping the background service, it goes on when you quit Combine. If you quit before that, it may end there, with this Mac out of the list and Combine still installed. Open the same window again afterwards: it shows what is left.

If Combine on another computer connects to this Mac, delete the entry in that computer's `hosts.json` too.

The parts below do the same by hand. Go through them in this order.

### Stop Combine

If a setup, an update or a removal is still running, wait until it has ended: a setup and an update go on when you quit Combine, and so does a removal once the window shows that it is stopping the background service. A setup would put files back. While it runs there is a folder `~/.local/bin/.combine-install.lock`. If that folder stays and surely nothing is installing Combine any more (after a restart of the Mac nothing is), remove it with `rmdir ~/.local/bin/.combine-install.lock`.

Quit Combine (Cmd+Q). Then open **Terminal** and stop the background service:

```sh
launchctl bootout "gui/$(id -u)/com.squashmerge.combined"
launchctl print "gui/$(id -u)/com.squashmerge.combined"
```

It is stopped when the second command says `Could not find service`. If it still prints the service, wait a few seconds and run the second command again. If the first one says `No such process`, the service wasn't running.

### Delete the service and the programs

If you added keys or other settings to the service's file yourself, copy them first.

```sh
rm ~/Library/LaunchAgents/com.squashmerge.combined.plist
rm ~/.local/bin/combined ~/.local/bin/combine
rm -r ~/.local/bin/combine-starters
rm -f ~/Library/Application\ Support/com.squashmerge.combine/setup-unfinished.json
rm -f ~/Library/Application\ Support/com.squashmerge.combine/update-unfinished.json
rm -f ~/.config/combine/client.json
```

After a setup that didn't get to its end, some of these aren't there: `rm` then says `No such file or directory`, and you can go on.

An installation that was interrupted can leave more: folders in `~/.local/bin` whose name is `.combine-install.` with a random ending, and files in `~/Library/LaunchAgents` and in `~/Library/Application Support/com.squashmerge.combine` whose name begins with `.combine-setup.` and ends in `.tmp`. `ls -A` shows them. Delete each by its full name.

If you installed by hand, also delete the folder `~/.local/share/doc/combined`.

Now either [keep the app](#keep-the-app-without-this-mac), or move `Combine.app` to the Trash. It is in the folder where you put it, usually **Applications**.

### Keep the app, without this Mac

Do this if you use Combine for other machines, or want to set this Mac up again. Do it also if you move the app to the Trash but keep its folder `com.squashmerge.combine` ([below](#delete-your-data-too)): a later setup can't use an old entry of this Mac once the daemon's data is gone.

While Combine is closed, open `~/Library/Application Support/com.squashmerge.combine/hosts.json` in a text editor and delete each entry of this Mac, from its `{` to its `}`:

- the one whose `socket` is that of the daemon you removed. That is `~/Library/Application Support/com.squashmerge.combined/combined.sock`, written out in full, unless `~/.config/combine/daemon.json` sets another `socket`, or a `data_dir`, which then holds `combined.sock`;
- one with `ssh` that leads to this Mac, if you added it that way too.

Keep all others.

**Mind the commas:** there must be one between two entries, and none after the last. Otherwise Combine can't read the file, and shows none of your machines until it is put right. If no other machine is left, delete the file instead:

```sh
rm ~/Library/Application\ Support/com.squashmerge.combine/hosts.json
```

With no machine left, the rail offers **Set up this Mac** again. Otherwise it is in the **Combine** menu.

If Combine on another computer connects to this Mac, delete the entry in that computer's `hosts.json` too.

### Delete your data too

This is a separate choice, and **it can't be undone**. If you may use Combine on this Mac again, keep these folders: it goes on with them. (With a `daemon.json` in `~/.config/combine`, install by hand again: **Set up this Mac** leaves such a Mac alone.) If you aren't sure, copy them somewhere else first.

| Path | Holds |
| --- | --- |
| `~/Library/Application Support/com.squashmerge.combined` | the Tracker, requests and comments on panels, panels and layouts that aren't in a project's folder, and this Mac's ID |
| `~/.config/combine` | the daemon's settings, the sources and approvals, the installed plugins, and any file you put there yourself, such as a key |
| `~/Library/Application Support/com.squashmerge.combine` | the app's list of machines (**also the other ones**), its settings, and the tabs and order of your spaces |
| `~/Library/Caches/com.squashmerge.combine` and `~/Library/WebKit/com.squashmerge.combine` | the app's temporary files, and what web pages and app URLs in it saved, such as sign-ins |
| `~/Library/Logs/combined.log` | the service's log |

**If `~/.config/combine/daemon.json` sets a `data_dir`,** the daemon's data is in that folder instead of the first one of the table, and the commands below don't delete it. Note its path before you delete `~/.config/combine`. A `socket` it sets is a file you can delete too.

Leave out the lines for what you want to keep; if you keep the app, leave out its three folders:

```sh
rm -r ~/Library/Application\ Support/com.squashmerge.combined
rm -r ~/.config/combine
rm ~/Library/Logs/combined.log
rm -r ~/Library/Application\ Support/com.squashmerge.combine
rm -r ~/Library/Caches/com.squashmerge.combine
rm -r ~/Library/WebKit/com.squashmerge.combine
```

### Undo what you added yourself

The setup doesn't change your agents' settings or your shell files. If you did, as its last page suggests:

- **Claude Code:** `claude mcp remove --scope user combine`
- **Codex:** `codex mcp remove combine`
- **OpenCode:** delete the entry `combine` under `mcp` in `~/.config/opencode/opencode.json`.
- **Antigravity:** `agy mcp remove combine`
- **Projects:** delete the entry `combine` in each `.mcp.json` where you added it.
- **`~/.zprofile`:** the line that puts `~/.local/bin` on your `PATH`. Keep it if you use `herdr-core`, `hc` or other programs from that folder.

Each of these takes effect when an agent or a terminal starts the next time. Agents that are running can finish their work; only Combine's tools no longer answer them.

## Building from source

`tools/release/build <output dir>` builds the same artifacts as a release on the machine it runs on: on a Mac, both macOS architectures (`rustup target add aarch64-apple-darwin x86_64-apple-darwin`); on Linux, the machine's own. It needs the Rust and Node versions in `.github/workflows/verify.yml`, and on Linux Tauri's build packages, with WebKitGTK 2.42 or newer:

```sh
sudo apt-get install build-essential file libayatana-appindicator3-dev librsvg2-dev libssl-dev \
  libwebkit2gtk-4.1-dev libxdo-dev pkg-config
```

It downloads herdr-core's release for each target from the address in `tools/release/herdr-core.pin` and refuses any file that isn't the pinned one.

The build checks each tarball, unpacked signed macOS app and Debian package for `LICENSE`, `THIRD-PARTY-NOTICES.txt` and the starter files as committed, so run it from a clean git checkout. The AppImage uses the same Tauri resource map as the Debian package; the build doesn't inspect the AppImage. After a change to runtime dependencies, regenerate the notices (`AGENTS.md`, "Third-party notices").
