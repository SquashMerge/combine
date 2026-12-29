"""Check the starter walkthroughs against the shipped commands and configuration."""

import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import subprocess
import tempfile
import unittest

from starter_inventory import FILES, ROOT
from starter_setup_pty import isolated_env


def text(path):
    return (ROOT / path).read_text(encoding="utf-8")


def section(document, heading):
    return document.split(f"\n{heading}\n", 1)[1].split("\n## ", 1)[0]


def fenced_json(document):
    return [json.loads(body) for body in re.findall(r"```json\n(.*?)\n[ \t]*```", document, re.S)]


def installer_fixture(root):
    home = root / "home"
    home.mkdir()
    extracted = root / "extracted"
    extracted.mkdir()
    shutil.copyfile(ROOT / "tools/release/install-cli", extracted / "install-cli")
    for exe in ("combine", "combined"):
        path = extracted / exe
        path.write_bytes(b"#!/bin/sh\nexit 42\n")
        path.chmod(0o755)
    for name in FILES:
        shutil.copytree(ROOT / "plugins" / name, extracted / "combine-starters" / name)
    shutil.copyfile(ROOT / "tools/release/herdr-core.pin", extracted / "herdr-core.pin")
    # A herdr-core that is installed already: test_install_core.py has the other cases.
    tools = root / "tools"
    tools.mkdir()
    core = tools / "herdr-core"
    core.write_bytes(b"#!/bin/sh\necho hc 999.0.0\n")
    core.chmod(0o755)
    env = isolated_env(home)
    return extracted, home / ".local/bin", env | {"PATH": f"{tools}:{env['PATH']}"}


def first_shell_block(document):
    return document.split("```sh\n", 1)[1].split("\n```", 1)[0]


def cli_help():
    host = next(line.split()[1] for line in subprocess.check_output(
        ["rustc", "-vV"], text=True, cwd=ROOT,
    ).splitlines() if line.startswith("host: "))
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    exe = (ROOT / target / host / "release/combine").absolute()
    with tempfile.TemporaryDirectory(prefix="combine-docs-") as scratch:
        result = subprocess.run(
            [exe, "--help"], env=isolated_env(scratch), cwd=scratch,
            capture_output=True, text=True, check=True, timeout=10,
        )
    return result.stdout


class StarterDocsTest(unittest.TestCase):
    def test_install_uses_packaged_helper_and_cli_prefix(self):
        install = text("docs/install.md")
        cli_install = section(install, "## 1. Install `combined` and `combine`")
        self.assertIn(
            '(cd "combined-$version-$target" && sh ./install-cli)', cli_install,
        )
        self.assertIn("`$HOME/.local/bin` on your `PATH`", cli_install)
        self.assertIn("`$HOME/.local/bin/combine` directly", cli_install)
        self.assertIn("app bundle alone doesn't install the host CLI", cli_install)
        for name in FILES:
            self.assertIn(f"\ncombine plugin setup {name}\n", cli_install)
        for fragment in ("--show-files", "Up to date", "revoked grant", "lockfile_mismatch", "plugin_wrong_major"):
            self.assertIn(fragment, cli_install)
            if fragment.startswith("plugin_") or fragment == "lockfile_mismatch":
                self.assertIn(fragment, text("SPEC.md"))

        # Run the documented helper invocation against a scratch prefix, not the user's install.
        with tempfile.TemporaryDirectory(prefix="combine-install-docs-") as scratch:
            root = Path(scratch)
            extracted, prefix, env = installer_fixture(root)
            command = re.search(r"&& (sh \./install-cli)\)", cli_install)[1].split()
            done = subprocess.run(command, cwd=extracted, env=env, check=True, capture_output=True, text=True, timeout=10)
            lines = done.stdout.splitlines()
            self.assertIn("Business Source License 1.1 (BUSL-1.1), which limits free production use", lines[0])
            self.assertIn("/LICENSE, or run: ", lines[1])
            self.assertTrue(lines[1].endswith("/.local/bin/combine license"), lines[1])
            for exe in ("combine", "combined"):
                self.assertEqual((prefix / exe).read_bytes(), (extracted / exe).read_bytes())
            outside = root / "outside"
            outside.write_bytes(b"do not touch")
            (prefix / "combine").unlink()
            (prefix / "combine").symlink_to(outside)
            refusal = subprocess.run(command, cwd=extracted, env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(refusal.returncode, 1, refusal)
            self.assertIn("combine is not a regular file", refusal.stderr)
            self.assertEqual(outside.read_bytes(), b"do not touch")
            self.assertEqual((prefix / "combine").readlink(), outside)
            self.assertEqual({p.name for p in prefix.iterdir()}, {"combine", "combined", "combine-starters"})

    def test_the_build_names_its_commit(self):
        build = text("tools/release/build")
        block = re.search(r"\nCOMBINE_COMMIT=.*?\nexport COMBINE_COMMIT\n", build, re.S)
        self.assertLess(block.end(), min(build.index("cargo build --release"), build.index("tauri build --target")))
        self.assertIn('option_env!("COMBINE_COMMIT")', text("app/src-tauri/src/commands/about.rs"))
        with tempfile.TemporaryDirectory(prefix="combine-commit-") as scratch:
            env = isolated_env(scratch)

            def run(*command):
                return subprocess.run(
                    command, cwd=scratch, env=env, check=True, capture_output=True, text=True, timeout=10,
                ).stdout.strip()

            run("git", "init", "-q")
            file = Path(scratch) / "file"
            file.write_text("one")
            run("git", "add", "file")
            run("git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false",
                "-c", "maintenance.auto=false", "commit", "-qm", "one")
            head = run("git", "rev-parse", "HEAD")
            named = ("/bin/sh", "-euc", block[0] + "printenv COMBINE_COMMIT")
            self.assertEqual(run(*named), head)
            file.write_text("two")
            self.assertEqual(run(*named), f"{head} (modified)")

    def test_install_refuses_held_prefix_lock(self):
        with tempfile.TemporaryDirectory(prefix="combine-install-locked-") as scratch:
            extracted, prefix, env = installer_fixture(Path(scratch))
            lock = prefix / ".combine-install.lock"
            lock.mkdir(parents=True)
            holder = lock / "foreign"
            holder.write_bytes(b"other installer")
            old_tree = prefix / "combine-starters"
            old_tree.mkdir()
            old_file = old_tree / "keep"
            old_file.write_bytes(b"previous release")
            (prefix / "combine").write_bytes(b"old CLI")
            unrelated = prefix / "unrelated"
            unrelated.write_bytes(b"not managed by install-cli")

            result = subprocess.run(
                ["/bin/sh", "./install-cli"], cwd=extracted, env=env, capture_output=True, text=True, timeout=10,
            )
            self.assertEqual((prefix / "combine").read_bytes(), b"old CLI")
            self.assertEqual(set(old_tree.iterdir()), {old_file})
            self.assertEqual(old_file.read_bytes(), b"previous release")
            self.assertEqual(holder.read_bytes(), b"other installer")
            self.assertEqual(unrelated.read_bytes(), b"not managed by install-cli")
            self.assertEqual(result.returncode, 1, result)
            self.assertIn("cannot acquire", result.stderr)
            self.assertNotIn("Installed", result.stdout)
            self.assertEqual({p.name for p in prefix.iterdir()}, {lock.name, old_tree.name, "combine", unrelated.name})

    def test_install_refuses_late_directory_without_nesting(self):
        with tempfile.TemporaryDirectory(prefix="combine-install-conflict-") as scratch:
            root = Path(scratch)
            extracted, prefix, env = installer_fixture(root)
            # Insert a wrong-type leaf after the last path check, at the move itself.
            move = root / "mv"
            move.write_text(
                '#!/bin/sh\n'
                'set -eu\n'
                'if [ "$1" = -f ] && [ "${2##*/}" = combine ]; then\n'
                '  mkdir "$HOME/.local/bin/combine"\n'
                '  printf "%s" foreign >"$HOME/.local/bin/combine/sentinel"\n'
                'fi\n'
                'exec /bin/mv "$@"\n',
                encoding="ascii",
            )
            move.chmod(0o755)
            result = subprocess.run(
                ["/bin/sh", "./install-cli"], cwd=extracted, env=env | {"PATH": f"{root}:{env['PATH']}"},
                capture_output=True, text=True, timeout=10,
            )
            occupied = prefix / "combine"
            self.assertEqual({p.name for p in occupied.iterdir()}, {"sentinel"})
            self.assertEqual((occupied / "sentinel").read_text(encoding="ascii"), "foreign")
            self.assertEqual(result.returncode, 1, result)
            self.assertNotIn("Installed", result.stdout)
            stages = list(prefix.glob(".combine-install.*"))
            self.assertEqual(len(stages), 1)
            self.assertIn(f"install incomplete; staging retained at {stages[0].resolve()}", result.stderr)
            self.assertEqual((stages[0] / "combine").read_bytes(), (extracted / "combine").read_bytes())
            self.assertEqual((prefix / "combined").read_bytes(), (extracted / "combined").read_bytes())

    def test_documented_options_and_manual_commands_are_in_release_help(self):
        help_text = cli_help()
        self.assertIn(
            "combine plugin setup <github|jira|linear> [--config <daemon.json>] [--show-files]",
            help_text,
        )
        for command in (
            "combine plugin install <dir>",
            "combine approvals approve <label>",
            "combine approvals mcp approve <label>",
            "combine approvals mcp approve-tool <label> <tool>",
            "combine trust list",
            "combine trust approve <manifest hash>",
        ):
            self.assertIn(command, help_text)

    def test_guide_matches_provider_and_service_contracts(self):
        guide = text("docs/guide.md")
        starter = section(guide, "### Starter plugins")
        install = text("docs/install.md")
        spec = text("SPEC.md")
        manifests = {}
        for provider, auth in {
            "GitHub": ("gh auth login",),
            "Jira": ("acli jira auth login", "acli jira auth status", "gh auth login"),
            "Linear": (),
        }.items():
            name = provider.lower()
            readme = text(f"plugins/{name}/README.md")
            command = f"combine plugin setup {name}"
            walkthrough = section(starter, f"#### {provider}").split("\n#### ", 1)[0]
            self.assertIn(command, readme.split("\n\n")[1])
            self.assertIn(command, walkthrough)
            for line in auth:
                self.assertIn(f"`{line}`", readme)
                self.assertIn(f"`{line}`", walkthrough)
            manifest = manifests[name] = json.loads(text(f"plugins/{name}/plugin.json"))
            place = re.search(r"^\d+\. Place (.+)$", walkthrough, re.M)
            self.assertIsNotNone(place, provider)
            self.assertCountEqual(
                re.findall(r"\*\*([^*]+)\*\*", place[1]),
                [panel["title"] for panel in manifest["panels"].values()],
                provider,
            )
        binding_keys = {
            prop["x-combine-setting"]
            for manifest in manifests.values() for panel in manifest["panels"].values()
            for prop in panel.get("params", {}).get("properties", {}).values()
            if "x-combine-setting" in prop
        }
        keys = {"github.repo", "jira.site", "jira.project", "linear.workspace", "linear.team"}
        self.assertLessEqual(keys, binding_keys)
        for key in keys:
            self.assertIn(f"`{key}`", starter)
        settings = {key: value for doc in fenced_json(starter) for key, value in doc["settings"].items()}
        for host, issue in re.findall(r"https://([a-z.]+\.atlassian\.net)/browse/([A-Z]+-[0-9]+)", starter):
            self.assertEqual(settings["jira.site"], host)
            self.assertEqual(settings["jira.project"], issue.split("-")[0])
            break
        else:
            self.fail("Jira walkthrough lacks an issue URL")
        url = re.search(r"https://linear\.app/([^/]+)/issue/([A-Z]+)-[0-9]+/", starter)
        self.assertIsNotNone(url)
        self.assertEqual((settings["linear.workspace"], settings["linear.team"]), url.groups())
        for fragment in ("title, branch", "`relates` link", "Review and approve", "already approved"):
            self.assertIn(fragment, starter)
            self.assertIn(fragment, spec)

        plist = ROOT / "crates/combined/launchd/com.squashmerge.combined.plist"
        with plist.open("rb") as handle:
            label = plistlib.load(handle)["Label"]
        self.assertEqual(plist.name, f"{label}.plist")
        self.assertIn(f"~/Library/LaunchAgents/{plist.name}", install)
        self.assertIn(f'plist="$HOME/Library/LaunchAgents/{plist.name}"', starter)
        unit = "combined.service"
        self.assertIn("ExecStart=%h/.local/bin/combined serve", text(f"crates/combined/systemd/{unit}"))
        self.assertIn(f"systemctl --user enable --now {unit}", install)
        server = json.loads(text("plugins/linear/sources.json"))["mcp"][0]["server"]
        bearer = server["bearer_env"]
        for fragment in (
            "<key>EnvironmentVariables</key>", f"<key>{bearer}</key>",
            'launchctl bootout "gui/$(id -u)" "$plist"', 'launchctl bootstrap "gui/$(id -u)" "$plist"',
            f"systemctl --user edit {unit}", f"systemctl --user restart {unit}",
            "systemctl --user daemon-reload",
            f'`bearer_env: "{bearer}"`, the name only',
            "Don't put the key itself in either the host's `settings.json` or the space's `.workspace/settings.json`",
        ):
            self.assertIn(fragment, starter)

    def test_linear_service_file_preparation_precedes_key_entry(self):
        guide = section(text("docs/guide.md"), "#### Linear API key on the daemon")
        launchd, systemd = guide.split("**Linux (systemd user service).**")
        mac_prep = first_shell_block(launchd)
        self.assertLess(launchd.index('chmod 0600 "$plist"'), launchd.index("Once `chmod` succeeds, edit"))
        self.assertLess(launchd.index("Once `chmod` succeeds, edit"), launchd.index("REPLACE_WITH_LINEAR_API_KEY"))
        linux_prep = first_shell_block(systemd)
        self.assertLess(systemd.index('chmod 0600 "$file"'), systemd.index("Once preparation succeeds, edit"))
        self.assertLess(systemd.index("Once preparation succeeds, edit"), systemd.index("REPLACE_WITH_LINEAR_API_KEY"))
        self.assertIn("mode `0600` while writing", guide)
        self.assertIn("doesn't leave backup, swap or history copies", guide)
        drop_in, = re.findall(r"```ini\n(.*?)\n```", systemd, re.S)
        self.assertEqual(drop_in, "[Service]\nEnvironmentFile=%h/.config/combine/linear.env")
        self.assertNotIn("Environment=", systemd)

        install = text("docs/install.md").split("\n### macOS: launchd\n", 1)[1]
        create_plist = first_shell_block(install)
        with tempfile.TemporaryDirectory(prefix="combine-service-docs-") as scratch:
            root = Path(scratch)
            home = root / "home"
            home.mkdir()
            env = isolated_env(home)

            def prepare(script):
                self.assertNotRegex(script, r"\b(?:launchctl|systemctl|LINEAR_API_KEY)\b")
                return subprocess.run(
                    ["/bin/sh", "-c", "umask 022\n" + script], env=env, cwd=root,
                    capture_output=True, text=True, timeout=10,
                )

            plist_name = "com.squashmerge.combined.plist"
            archive = root / "combined-0.2.1-test"
            archive.mkdir()
            (archive / plist_name).write_bytes((ROOT / "crates/combined/launchd" / plist_name).read_bytes())
            self.assertEqual(prepare("version=0.2.1 target=test\n" + create_plist).returncode, 0)
            plist = home / "Library/LaunchAgents" / plist_name
            self.assertEqual(stat.S_IMODE(plist.stat().st_mode), 0o600)
            original = plist.read_bytes()
            self.assertNotEqual(prepare("version=0.2.1 target=test\n" + create_plist).returncode, 0)
            self.assertEqual(plist.read_bytes(), original)
            plist.chmod(0o644)  # An existing plist installed before the private-file instructions.
            self.assertEqual(prepare(mac_prep).returncode, 0)
            self.assertEqual(stat.S_IMODE(plist.stat().st_mode), 0o600)
            self.assertEqual(plist.read_bytes(), original)

            env_file = home / ".config/combine/linear.env"
            self.assertEqual(prepare(linux_prep).returncode, 0)
            self.assertEqual(stat.S_IMODE(env_file.stat().st_mode), 0o600)
            self.assertEqual(env_file.read_bytes(), b"")
            env_file.write_bytes(b"# keep this comment\n")
            self.assertEqual(prepare(linux_prep).returncode, 0)
            self.assertEqual(env_file.read_bytes(), b"# keep this comment\n")

    def test_third_party_setup_is_manual(self):
        document = text("docs/plugins.md")
        sidecar_doc = section(document, "## Declaring sources in `sources.json`")
        manifest = fenced_json(section(document, "## `plugin.json`"))[0]
        sidecar, = fenced_json(sidecar_doc)
        self.assertEqual(set(sidecar), {"version", "cli", "mcp"})
        self.assertEqual(sidecar["version"], 1)
        self.assertEqual([entry["label"] for entry in sidecar["cli"]], manifest["capabilities"]["cli"])
        self.assertEqual(
            [f'{entry["server"]["label"]}/{tool}' for entry in sidecar["mcp"] for tool in entry["tools"]],
            manifest["capabilities"]["mcp"],
        )
        self.assertTrue(all(entry["program"] in ("gh", "acli") for entry in sidecar["cli"]))
        for entry in sidecar["mcp"]:
            server = entry["server"]
            self.assertEqual(set(server), {"label", "transport", "url", "bearer_env", "timeout_ms", "ttl_ms"})
            self.assertEqual(server["transport"], "http")
            self.assertTrue(server["url"].startswith("https://"))
        self.assertIn("hashes and stores the sidecar as an ordinary file", sidecar_doc)
        self.assertIn("doesn't interpret it or grant access", sidecar_doc)
        self.assertIn("only for the three shipped starters, not for an arbitrary plugin", sidecar_doc)
        for command in (
            "combine approvals approve <label>", "combine approvals mcp approve <label>",
            "combine approvals mcp approve-tool <label> <tool>", "combine trust approve <manifest hash>",
        ):
            self.assertIn(f"`{command}`", document)
        self.assertIn("space-setting values", document)


if __name__ == "__main__":
    unittest.main()
