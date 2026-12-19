"""Give only the normal plugin installer a controlling terminal."""

import errno
import fcntl
import os
import pty
import select
import subprocess
import sys
import termios
import time


def controlling_terminal():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def install(binary, fixture, config, home):
    master, slave = pty.openpty()
    child = None
    shown = bytearray()
    answered = False
    deadline = time.monotonic() + 30
    try:
        try:
            child = subprocess.Popen(
                [binary, "plugin", "install", fixture, "--config", config],
                stdin=slave, stdout=slave, stderr=slave,
                env={"HOME": home}, preexec_fn=controlling_terminal,
            )
        finally:
            os.close(slave)
        # Stop with the test: an installer left behind would write into a root being removed.
        parent = os.getppid()
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError("installer did not exit")
            if os.getppid() != parent:
                raise RuntimeError("the test exited before the installer")
            if not select.select([master], [], [], min(left, 0.2))[0]:
                continue
            try:
                data = os.read(master, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break  # macOS can report EIO when the last slave closes.
            if not data:
                break
            shown.extend(data)
            if len(shown) > 65536:
                raise RuntimeError("installer output exceeded the test limit")
            if shown.endswith(b"Approve? [y/N] ") and not answered:
                if shown.splitlines()[0] != b"install m4-samples 1.0.0 for this host":
                    raise RuntimeError("unexpected install approval")
                os.write(master, b"y\n")
                answered = True
        # The terminal closed, so the installer is exiting. Reap it with a short grace even when
        # the reads used up the deadline: wait(timeout=0) would raise for a child not yet reaped.
        try:
            status = child.wait(timeout=max(5, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            raise TimeoutError("installer closed its terminal but did not exit") from None
        if not answered or status != 0:
            raise RuntimeError(f"installer exited {status}, answered={answered}")
    except Exception:
        sys.stderr.buffer.write(shown)
        raise
    finally:
        os.close(master)
        if child is not None and child.poll() is None:
            child.kill()
            child.wait()


if __name__ == "__main__":
    install(*sys.argv[1:])
