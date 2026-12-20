"""Run a command under a deadline: within.py SECONDS COMMAND [ARGS...].

run-with-core.sh runs its `hc` calls through this, inside the lane's own `env -i` allowlist, so
a core that accepts the socket but never answers can't hold the launcher's cleanup. The
command's environment, stdin and stdout pass through unchanged. On the deadline the command,
this script's own child, gets SIGKILL and is reaped, and the exit status is 124.
"""

import subprocess
import sys


def main():
    limit = float(sys.argv[1])
    try:
        return subprocess.run(sys.argv[2:], timeout=limit).returncode
    except subprocess.TimeoutExpired:
        print(f"within.py: {sys.argv[2]} gave no answer in {limit:g} s", file=sys.stderr)
        return 124


if __name__ == "__main__":
    sys.exit(main())
