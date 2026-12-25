"""Test-only terminal driver for the actual Linear setup command (no daemon or provider)."""

import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import shutil
import subprocess
import sys
import tempfile
import termios
import time


PROMPT = b"Approve? [y/N] "
CANARY = "not-a-linear-credential-test-canary"


def run_pty(argv, *, cwd, env, answer=b"y\n", mode="tty", before_answer=None):
    """Return (exit code, transcript); enforce exactly one prompt for tty, zero otherwise.

    Release tests can import this with the copied CLI, an unrelated cwd and an isolated
    environment. before_answer runs after the complete prompt but before input is sent.
    The transcript contains PTY bytes followed by unmodified, merged stdout/stderr.
    In 'pipe' mode stdin holds yes despite an attached controlling tty. In 'no-ctty'
    mode stdin is a terminal but the child has no controlling terminal.
    """
    if mode not in ("tty", "pipe", "no-ctty"):
        raise ValueError(f"unknown terminal mode {mode}")
    master = slave = reader = None
    process = None
    try:
        master, slave = pty.openpty()
        if mode == "pipe":
            reader, writer = os.pipe()
            try:
                os.write(writer, b"yes\n")
            finally:
                os.close(writer)

        def attach_terminal():
            fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

        has_ctty = mode != "no-ctty"
        process = subprocess.Popen(
            argv, cwd=cwd, env=env, stdin=reader if reader is not None else slave,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
            preexec_fn=attach_terminal if has_ctty else None,
            pass_fds=(slave,) if has_ctty else (),
        )
        os.close(slave)
        slave = None
        deadline = time.monotonic() + 10
        terminal = bytearray()
        output = bytearray()
        # A fast exit can close the PTY before its reader drains it. Keep ordinary
        # output on the pipe and drain it even after the PTY hangs up.
        streams = {master: terminal, process.stdout.fileno(): output}
        answered = False
        while streams:
            remaining = max(0, deadline - time.monotonic())
            if not remaining or not (ready := select.select(streams, [], [], remaining)[0]):
                raise AssertionError(
                    f"setup terminal timed out: tty={terminal[-4096:]!r}, output={output[-4096:]!r}"
                )
            for fd in ready:
                try:
                    chunk = os.read(fd, 65536)
                except OSError as error:
                    if fd != master or error.errno != errno.EIO:
                        raise
                    chunk = b""
                if not chunk:
                    del streams[fd]
                    continue
                streams[fd].extend(chunk)
                if len(terminal) + len(output) > 2 * 1024 * 1024:
                    raise AssertionError("setup terminal transcript is too large")
                if fd == master and mode == "tty" and not answered and PROMPT in terminal:
                    if before_answer is not None:
                        before_answer(bytes(terminal))
                    os.write(master, answer)
                    answered = True
        code = process.wait(timeout=max(0, deadline - time.monotonic()))
        expected = 1 if mode == "tty" else 0
        transcript = bytes(terminal + output)
        if terminal.count(PROMPT) != expected or PROMPT in output:
            raise AssertionError(f"expected {expected} setup prompts, got {transcript!r}")
        return code, transcript
    finally:
        try:
            if process is not None:
                process.stdout.close()
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)
        finally:
            for fd in (reader, slave, master):
                if fd is not None:
                    os.close(fd)


def isolated_env(home):
    """Supply no inherited discovery, configuration, daemon address or credential."""
    return {"HOME": str(home), "PATH": "/usr/bin:/bin", "LC_ALL": "C"}


def assert_linear_install(config, retained):
    """Check exact installed bytes, host-only install and all three effective grants."""
    trust = json.loads((config / "trust.json").read_bytes())
    records = trust["plugins"]
    assert len(records) == 1, trust
    record = records[0]
    lines = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                    for name, data in sorted(retained.items()))
    assert record["hash"] == hashlib.sha256(lines.encode("ascii")).hexdigest()
    assert record["scope"] == "host" and record["name"] == "linear" and record["release"] == "1.1.0", record
    assert not trust.get("manifests") and not trust.get("values"), trust
    installed = config / "plugins" / record["hash"]
    assert {entry.name: entry.read_bytes() for entry in installed.iterdir()} == retained

    expected = {
        "label": "linear", "transport": "http", "url": "https://mcp.linear.app/mcp",
        "bearer_env": "LINEAR_API_KEY", "timeout_ms": 8000, "ttl_ms": 0,
    }
    settings = json.loads((config / "settings.json").read_bytes())
    assert settings["mcp"]["servers"] == [expected], settings
    digest = hashlib.sha256(json.dumps(expected, separators=(",", ":"), sort_keys=True).encode("ascii")).hexdigest()
    assert settings["mcp"]["approvals"] == {"linear": {
        "hash": digest, "tools": ["get_issue", "list_comments", "list_issues"],
    }}, settings
    assert not settings.get("cli") and not settings.get("approvals"), settings


def contract(binary, linear):
    with tempfile.TemporaryDirectory(prefix="combine-setup-") as scratch:
        root = Path(scratch)
        home = root / "home"
        home.mkdir()
        bin_dir = root / "bin"
        bin_dir.mkdir()
        exe = Path(shutil.copy2(binary, bin_dir / "combine"))
        resources = bin_dir / "combine-starters" / "linear"
        shutil.copytree(linear, resources)
        retained = {entry.name: entry.read_bytes() for entry in resources.iterdir()}
        cwd = root / "cwd"
        cwd.mkdir()
        launcher = root / "launcher"
        launcher.symlink_to(exe)
        env = isolated_env(home) | {"LINEAR_API_KEY": CANARY}
        for name, mode, answer, expected in (
            ("decline", "tty", b"n\n", 1),
            ("pipe", "pipe", b"", 2),
            ("no-ctty", "no-ctty", b"", 2),
            ("accept", "tty", b"y\n", 0),
        ):
            config = root / name

            def during_prompt(output):
                assert not config.exists()
                assert b"timeout: 8000 ms" in output, output
                assert b"LINEAR_API_KEY" in output and CANARY.encode() not in output, output
                for tool in (b"get_issue", b"list_comments", b"list_issues"):
                    assert tool in output, output
                if name == "accept":
                    assert b"  files:" not in output and b"sources.json" not in output, output
                    (resources / "sources.json").write_bytes(retained["sources.json"].replace(b"8000", b"2250"))
                else:
                    assert b"  files:" in output and b"sources.json" in output, output

            argv = [str(launcher), "plugin", "setup", "linear", "--config", str(config / "daemon.json")]
            if name == "decline":
                argv.append("--show-files")
            code, output = run_pty(argv, cwd=cwd, env=env, mode=mode, answer=answer, before_answer=during_prompt)
            assert code == expected and CANARY.encode() not in output, (name, code, output)
            if name == "accept":
                assert_linear_install(config, retained)
                assert b"2250" in (resources / "sources.json").read_bytes()
            else:
                assert not config.exists(), (name, output)
                assert (b"declined" if mode == "tty" else b"none is attached") in output, output
        assert not list(home.iterdir())


if __name__ == "__main__":
    if len(sys.argv) != 4 or sys.argv[1] != "--contract":
        raise SystemExit("usage: starter_setup_pty.py --contract <combine> <linear directory>")
    contract(Path(sys.argv[2]), Path(sys.argv[3]))
