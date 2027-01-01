"""python3 -I -B tools/setup-mac/test_state.py: a made-up home and core, and nothing of this Mac's own."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import socket
import tempfile
import threading
import unittest

spec = importlib.util.spec_from_file_location("state", Path(__file__).with_name("state.py"))
state = importlib.util.module_from_spec(spec)
spec.loader.exec_module(state)


class State(unittest.TestCase):
    def setUp(self):
        # Short, for the socket's path.
        self.home = Path(tempfile.mkdtemp(prefix="cst.", dir="/tmp"))
        self.addCleanup(shutil.rmtree, self.home)
        for path in (f"{state.DAEMON}/host.json", f"{state.DAEMON}/ids.json", f"{state.CLIENT}/hosts.json",
                     f"{state.CLIENT}/hosts/1.json", ".config/combine/own.key", "first/notes.txt",
                     ".local/share/herdr-core/hc", ".zprofile", ".local/bin/combined",
                     f"Library/LaunchAgents/{state.LABEL}.plist"):
            self.write(path, path)
        for name in ("hc", "herdr-core"):
            (self.home / ".local/bin" / name).symlink_to("../share/herdr-core/hc")
        self.terminals = [{"address": "t1", "pid": os.getpid()}]
        path = self.home / ".local/state/herdr-core/default"
        path.mkdir(parents=True)
        core = socket.socket(socket.AF_UNIX)
        core.bind(str(path / "default.sock"))
        core.listen()
        self.addCleanup(core.close)
        threading.Thread(target=self.serve, args=(core,), daemon=True).start()
        state.service = lambda: "process 7"

    def serve(self, core):
        while True:
            try:
                asked = core.accept()[0]
            except OSError:
                return
            with asked, asked.makefile("rw") as lines:
                lines.readline()
                lines.readline()
                lines.write('{"id":0}\n' + json.dumps({"id": 1, "result": {"terminals": self.terminals}}) + "\n")

    def write(self, path, text):
        (self.home / path).parent.mkdir(parents=True, exist_ok=True)
        (self.home / path).write_text(text)

    def read(self, what="kept"):
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            state.main(what, self.home, "hc:t1")
        return printed.getvalue()

    def test_what_must_stay_is_seen_when_it_changes(self):
        before = self.read()
        self.assertIn("  first/notes.txt\n", before)
        self.assertIn("  terminal t1\n", before)
        for path in (f"{state.DAEMON}/host.json", f"{state.CLIENT}/hosts/1.json", "first/notes.txt", ".zprofile"):
            self.write(path, "changed")
            self.assertNotEqual(self.read(), before, path)
            self.write(path, path)
            self.assertEqual(self.read(), before, path)
        notice = f"{state.CLIENT}/license-notice.json"
        for path in ("first/more.txt", notice):
            self.write(path, "")
            self.assertNotEqual(self.read(), before, path)
            (self.home / path).unlink()
            self.assertEqual(self.read(), before, path)

    def test_what_an_update_and_a_removal_change_is_only_in_all(self):
        kept, whole = self.read(), self.read("all")
        for path in (".local/bin/combined", f"Library/LaunchAgents/{state.LABEL}.plist",
                     f"{state.CLIENT}/hosts.json", f"{state.DAEMON}/ids.json"):
            self.write(path, "changed")
            self.assertEqual(self.read(), kept, path)
            self.assertNotEqual(self.read("all"), whole, path)
            self.write(path, path)
        self.write(state.NOTE, "{}")
        self.assertEqual(self.read(), kept)
        self.assertNotEqual(self.read("all"), whole)
        (self.home / state.NOTE).unlink()
        state.service = lambda: "process 8"
        self.assertNotEqual(self.read("all"), whole)
        self.assertEqual(self.read(), kept)

    def test_what_is_missing_or_cannot_be_read_ends_it(self):
        secret = self.home / "first/notes.txt"
        secret.chmod(0)
        with self.assertRaises(PermissionError):
            self.read()
        secret.unlink()
        with self.assertRaisesRegex(SystemExit, "nothing is in first"):
            self.read()
        (self.home / "first").rmdir()
        with self.assertRaises(FileNotFoundError):
            self.read()

    def test_the_terminal_must_be_there(self):
        self.terminals = [{"address": "t2", "pid": os.getpid()}]
        with self.assertRaisesRegex(SystemExit, "no terminal hc:t1"):
            self.read()
        (self.home / ".local/state/herdr-core/default/default.sock").unlink()
        with self.assertRaises(FileNotFoundError):
            self.read()


if __name__ == "__main__":
    unittest.main()
