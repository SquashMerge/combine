"""Give only the normal plugin installer a controlling terminal.

install-pty.py CLI FIXTURE CONFIG HOME TEST_PID LOCK

TEST_PID is the test that started this helper, passed in rather than read here, so a helper
whose test has already exited (and which launchd has adopted) can't take launchd for it. LOCK is
the lane's install.lock, which run-with-core.sh made: the helper takes it before it starts the
installer, and the installer inherits it, so the launcher's cleanup can wait until both are
gone. The helper starts nothing once its test is gone, and stops the installer if the test goes.
"""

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


def install(binary, fixture, config, home, test_pid, lock):
    test_pid = int(test_pid)

    def test_alive():
        return os.getppid() == test_pid

    # Never created here: a lock file that is gone means the root is being removed.
    lifeline = os.open(lock, os.O_RDWR)
    try:
        fcntl.flock(lifeline, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise RuntimeError("the launcher is cleaning up") from None
    if not test_alive():
        raise RuntimeError("the test exited before the installer started")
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
                pass_fds=(lifeline,),
            )
        finally:
            os.close(slave)
        # Stop with the test: an installer left behind would write into a root being removed.
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError("installer did not exit")
            if not test_alive():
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
                if not test_alive():
                    raise RuntimeError("the test exited before the approval")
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
        os.close(lifeline)


if __name__ == "__main__":
    install(*sys.argv[1:])
