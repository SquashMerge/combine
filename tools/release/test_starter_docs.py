"""Check the starter walkthroughs against the shipped commands and configuration."""

import json
import os
from pathlib import Path
import plistlib
import re
import shutil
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
        cli_install = section(install, "## 2. Install `combined` and `combine`")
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
            home = root / "home"
            home.mkdir()
            extracted = root / "extracted"
            extracted.mkdir()
            helper = extracted / "install-cli"
            shutil.copyfile(ROOT / "tools/release/install-cli", helper)
            expected = b"#!/bin/sh\nexit 42\n"
            for exe in ("combine", "combined"):
                path = extracted / exe
                path.write_bytes(expected)
                path.chmod(0o755)
            for name in FILES:
                shutil.copytree(ROOT / "plugins" / name, extracted / "combine-starters" / name)
            command = re.search(r"&& (sh \./install-cli)\)", cli_install)[1].split()
            env = isolated_env(home)
            subprocess.run(command, cwd=extracted, env=env, check=True, capture_output=True, timeout=10)
            prefix = home / ".local/bin"
            self.assertEqual((prefix / "combine").read_bytes(), expected)
            self.assertEqual((prefix / "combined").read_bytes(), expected)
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
        for name, auth in {
            "github": ("gh auth login",),
            "jira": ("acli jira auth login", "acli jira auth status", "gh auth login"),
            "linear": (),
        }.items():
            readme = text(f"plugins/{name}/README.md")
            command = f"combine plugin setup {name}"
            self.assertIn(command, readme.split("\n\n")[1])
            self.assertIn(command, starter)
            for line in auth:
                self.assertIn(f"`{line}`", readme)
                self.assertIn(f"`{line}`", starter)
        manifests = [
            json.loads(text(f"plugins/{name}/plugin.json"))
            for name in FILES
        ]
        binding_keys = {
            prop["x-combine-setting"]
            for manifest in manifests for panel in manifest["panels"].values()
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
            "systemctl --user daemon-reload", f'Environment="{bearer}=REPLACE_WITH_LINEAR_API_KEY"',
            "EnvironmentFile=%h/.config/combine/linear.env", "mode `0600`",
            f'`bearer_env: "{bearer}"`, the name only',
            "Don't put the key itself in either the host's `settings.json` or the space's `.workspace/settings.json`",
        ):
            self.assertIn(fragment, starter)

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
