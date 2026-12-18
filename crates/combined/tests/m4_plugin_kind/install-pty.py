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
        while True:
            left = deadline - time.monotonic()
            if left <= 0 or not select.select([master], [], [], left)[0]:
                raise TimeoutError("installer did not exit")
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
        status = child.wait(timeout=max(0, deadline - time.monotonic()))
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
