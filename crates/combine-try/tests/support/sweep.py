"""Takes away what stopped runs of tools/verify-try left.

    sweep.py ROOT [--detached]

ROOT has the helper, `combine-try`, and a folder for each test with the helper's own folder `try` in it. With
`--detached` it goes on alone, in a session of its own, until nothing is left that nobody uses.
"""

import pathlib
import shutil
import subprocess
import sys
import time

LONGEST = 900  # seconds: longer than any call of the helper


def sweep(root):
    """Whether nothing is left."""
    is_clean = True
    for test in root.iterdir():
        if not test.is_dir():
            continue
        done = subprocess.run([root / "combine-try", "sweep", "--folder", test / "try"], stdin=subprocess.DEVNULL)
        if done.returncode == 0:
            shutil.rmtree(test, ignore_errors=True)
        else:
            print("something is left in %s (%d)" % (test, done.returncode), flush=True)
            is_clean = False
    return is_clean


def main():
    root = pathlib.Path(sys.argv[1])
    if "--detached" in sys.argv[2:]:
        subprocess.Popen(
            [sys.executable, "-I", "-B", __file__, str(root), "--until-clean"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
        )
        return
    end = time.monotonic() + LONGEST
    while not sweep(root) and "--until-clean" in sys.argv[2:] and time.monotonic() < end:
        time.sleep(2)


main()
