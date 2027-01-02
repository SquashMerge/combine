"""Takes away what stopped runs of tools/verify-try left.

    sweep.py ROOT [--after PID]

ROOT has the helper, `combine-try`, `app.PID` of each run, and a folder for each test with the helper's own folder
`try` in it. With `--after` it goes into the background, in a session of its own, waits until the process is gone
and goes on until nothing is left that nobody uses. Without, it exits with 1 when something is left. What a run
still uses, known by the process number its names begin with, is left alone and doesn't count.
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
    except PermissionError:
        pass
    return True


def is_used(name):
    """`app.PID` is a script's, `PID-...` a test's: also before the helper has made its folder there."""
    pid = name[4:] if name.startswith("app.") else name.partition("-")[0]
    return pid.isdigit() and is_there(int(pid))


def sweep(root):
    """Whether nothing is left."""
    is_clean = True
    for test in root.iterdir():
        if not test.is_dir() or is_used(test.name):
            continue
        why = None
        if (test / "try").exists():
            code = subprocess.run([root / "combine-try", "sweep", "--folder", test / "try"], stdin=subprocess.DEVNULL).returncode
            why = "sweep says %d" % code if code else None
        if why is None:
            try:
                shutil.rmtree(test)
            except FileNotFoundError:
                pass  # Another sweep is at it. What is left then is seen below.
            except OSError as error:
                why = str(error)
        if test.exists():
            print("something is left in %s: %s" % (test, why or "it is being removed"), flush=True)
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
    while not (is_clean := sweep(root)) and watches and time.monotonic() < end:
        time.sleep(2)
    sys.exit(not is_clean)


main()
