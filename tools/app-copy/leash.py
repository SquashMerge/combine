"""Runs a program that doesn't know of private copies, such as `combined`, for as long as its standard
input stays open.

    python3 -I -B leash.py ALIVE PROGRAM [ARG...]

The supervisor holds the other end of that input, so it ends when the supervisor lets go or dies. Then
the program gets TERM, and KILL if that isn't enough. This one ends only after the program has.

ALIVE is the number of the open pipe that the keeper waits on. The program gets it too, without knowing
of it. So the keeper sees that the program still runs when somebody killed only this one. What the
program starts has it as well, and counts as part of the copy.
"""

import os
import select
import signal
import subprocess
import sys

GRACE = 5


def main(alive, *argv):
    # Only the end of its input ends it. A handler, since the program would inherit SIG_IGN.
    for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: None)
    program = subprocess.Popen(argv, stdin=subprocess.DEVNULL, pass_fds=(int(alive),))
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
    sys.exit(main(*sys.argv[1:]))
