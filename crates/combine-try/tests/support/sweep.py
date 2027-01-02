"""Takes away what stopped runs of tools/verify-try left.

    sweep.py ROOT [--after PID]

ROOT has the helper, `combine-try`, `app.PID` of each run, and a folder for each test with the helper's own folder
`try` in it. With `--after` it goes into the background, in a session of its own, waits until the process is gone
and goes on until nothing is left that nobody uses.
"""

import os
import pathlib
import shutil
import subprocess
import sys
import time

LONGEST = 900  # seconds: longer than any call of the helper


def is_there(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def sweep(root):
    """Whether nothing is left."""
    is_clean = True
    for test in root.iterdir():
        if not test.is_dir() or (test.name.startswith("app.") and is_there(int(test.name[4:]))):
            continue
        code = 0
        if (test / "try").exists():
            code = subprocess.run([root / "combine-try", "sweep", "--folder", test / "try"], stdin=subprocess.DEVNULL).returncode
        if code == 0:
            shutil.rmtree(test, ignore_errors=True)
        else:
            print("something is left in %s (%d)" % (test, code), flush=True)
            is_clean = False
    return is_clean


def main():
    root = pathlib.Path(sys.argv[1])
    if sys.argv[2:3] == ["--after"]:
        subprocess.Popen(
            [sys.executable, "-I", "-B", __file__, str(root), "--watch", sys.argv[3]],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True, cwd="/",
        )
        return
    watches = sys.argv[2:3] == ["--watch"]
    while watches and is_there(int(sys.argv[3])):
        time.sleep(1)
    end = time.monotonic() + LONGEST
    while not sweep(root) and watches and time.monotonic() < end:
        time.sleep(2)


main()
