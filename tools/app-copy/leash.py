"""Runs a program that doesn't know of private copies, such as `combined`, for as long as its standard
input stays open.

    python3 -I -B leash.py PROGRAM [ARG...]

The supervisor holds the other end of that input, so it ends when the supervisor lets go or dies. Then
the program gets TERM, and KILL if that isn't enough. This one ends only after the program has, and
until then it holds the pipe the keeper waits on, which it was given open and doesn't pass on.
"""

import os
import select
import signal
import subprocess
import sys

GRACE = 5


def main(argv):
    # Only the end of its input ends it. A handler, since the program would inherit SIG_IGN.
    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: None)
    program = subprocess.Popen(argv, stdin=subprocess.DEVNULL)
    while program.poll() is None:
        if select.select([0], [], [], 0.05)[0] and os.read(0, 64) == b"":
            program.terminate()
            try:
                program.wait(GRACE)
            except subprocess.TimeoutExpired:
                program.kill()
                program.wait()
    return program.returncode if program.returncode >= 0 else 128 - program.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
