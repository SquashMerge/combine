"""Has an agent's page checked by a finished Combine for Linux: the whole way through the app.

    check_page.py <daemon archive> on|off <app> [ARG...]

It unpacks the archive, starts its daemon and its herdr-core in a home folder of their own, and the
app on a screen of its own. Then it makes a page and calls `page_check` through `combine mcp`, as an
agent does. The page has to load. `on`: its process has WebKit's sandbox, so it has a mount namespace of
its own and sees nothing of the home folder. `off`: it has none, and the app lives all the same.

It takes nothing from the environment but PATH, so it never meets another Combine or herdr-core.
Needs: xvfb dbus git.
"""

import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

WITHIN = 180
PAGE = """<!doctype html><title>Checked</title><body>page<script>
localStorage.kept = "yes";
console.log("the page runs, and kept " + localStorage.kept);
</script>"""


def fail(why):
    raise SystemExit(f"check_page: {why}")


class Agent:
    """`combine mcp`, started in the project's folder as an agent has it."""

    def __init__(self, env, project):
        self.shim = subprocess.Popen(
            ["combine", "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env, cwd=project,
            start_new_session=True,
        )
        self.last = 0
        about = {"name": "check_page.py", "version": "1"}
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": about})
        self.send({"method": "notifications/initialized", "params": {}})

    def send(self, message):
        self.shim.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.shim.stdin.flush()

    def ask(self, method, params):
        self.last += 1
        self.send({"id": self.last, "method": method, "params": params})
        for line in self.shim.stdout:
            answer = json.loads(line)
            if answer.get("id") == self.last:
                return answer.get("result") or fail(answer)
        return fail("combine mcp ended")

    def tool(self, name, **arguments):
        """What a tool answers: whether it did it, and its text."""
        result = self.ask("tools/call", {"name": name, "arguments": arguments})
        return not result.get("isError"), result["content"][0]["text"]


def until_done(agent, app, name, **arguments):
    """Calls a tool until it does it: the daemon has to find the project, and the app the daemon."""
    end = time.monotonic() + WITHIN
    while True:
        done, text = agent.tool(name, **arguments)
        if done:
            return json.loads(text)
        if app.poll() is not None:
            fail(f"the app ended with {app.returncode}")
        if time.monotonic() > end:
            fail(f"{name}: {text}")
        time.sleep(1)


def end_all(program, how):
    """Ends a program with all it started."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(program.pid, how)


def page_processes():
    """The processes that draw a page or Combine's own, and whether each has files of its own."""
    ours = os.readlink("/proc/self/ns/mnt")
    found = []
    for entry in Path("/proc").iterdir():
        try:
            if not entry.name.isdigit() or not (entry / "comm").read_text().startswith("WebKitWebProc"):
                continue
            found.append((entry, os.readlink(entry / "ns/mnt") != ours))
        except OSError:
            # It ended meanwhile.
            continue
    return found


def check(work, archive, sandbox, app):
    home, run, programs, project = (work / name for name in ("h", "r", "p", "h/project"))
    for folder in (run, programs, project, home / ".config/combine", home / ".local/share/com.squashmerge.combine"):
        folder.mkdir(mode=0o700, parents=True)
    subprocess.run(["tar", "-xzf", archive, "-C", programs, "--strip-components=1"], check=True)
    env = {
        "HOME": str(home),
        "XDG_RUNTIME_DIR": str(run),
        "HC_SESSION": "check",
        "LANG": "C.UTF-8",
        "LIBGL_ALWAYS_SOFTWARE": "1",
        "PATH": f"{programs}:{programs / 'herdr-core'}:{os.environ['PATH']}",
    }
    core = {"version": 1, "herdr_core_socket": str(run / "herdr-core/check.sock")}
    (home / ".config/combine/daemon.json").write_text(json.dumps(core))
    socket = home / "Library/Application Support/com.squashmerge.combined/combined.sock"
    hosts = {"version": 1, "hosts": [{"name": "here", "socket": str(socket)}]}
    (home / ".local/share/com.squashmerge.combine/hosts.json").write_text(json.dumps(hosts))
    subprocess.run(["git", "init", "-q", project], check=True, env=env)
    log = (work / "log").open("wb")
    said = {"env": env, "stdin": subprocess.DEVNULL, "stdout": log, "stderr": log}
    subprocess.run(["herdr-core", "server", "start"], check=True, cwd=project, **said)
    started = []
    try:
        subprocess.run(["herdr-core", "run", "--bg", "sh"], check=True, cwd=project, **said)
        started.append(subprocess.Popen(["combined", "serve"], start_new_session=True, **said))
        app = subprocess.Popen(["xvfb-run", "-a", "dbus-run-session", "--", *app], start_new_session=True, **said)
        started.append(app)
        end = time.monotonic() + WITHIN
        while not socket.exists():
            if time.monotonic() > end:
                fail("the daemon didn't start")
            time.sleep(0.2)
        agent = Agent(env, project)
        started.append(agent.shim)
        until_done(agent, app, "list_panels")
        until_done(agent, app, "create_panel", renderer="web", id="checked", content=PAGE, hosts=[], placement="main")
        report = until_done(agent, app, "page_check", panel="checked")
        if report.get("loaded") is not True or "the page runs, and kept yes" not in json.dumps(report):
            fail(f"the page didn't load: {report}")
        # The agent's copy of the page is still there.
        found = page_processes()
        with_sandbox = [entry for entry, other in found if other]
        if sandbox != bool(with_sandbox):
            fail(f"the sandbox is {'on' if with_sandbox else 'off'}")
        for entry in with_sandbox:
            if not (entry / "root/usr").exists():
                fail("what the page's process sees can't be looked at")
            if (entry / "root" / str(home / ".config").lstrip("/")).exists():
                fail("the page's process sees the home folder")
        if len(found) < 2:
            fail("Combine's own page and the checked one have a process each")
        if app.poll() is not None:
            fail(f"the app ended with {app.returncode}")
    except BaseException:
        log.flush()
        sys.stderr.write((work / "log").read_text(errors="replace")[-8000:])
        raise
    finally:
        for program in reversed(started):
            end_all(program, signal.SIGTERM)
        for program in started:
            try:
                program.wait(30)
            except subprocess.TimeoutExpired:
                end_all(program, signal.SIGKILL)
        subprocess.run(["herdr-core", "server", "stop"], check=False, **said)
        log.close()


def main():
    if len(sys.argv) < 4 or sys.argv[2] not in ("on", "off"):
        raise SystemExit(__doc__)
    archive, sandbox, *app = sys.argv[1:]
    # Short, for the sockets' sake.
    work = Path(tempfile.mkdtemp(prefix="cp.", dir="/tmp"))
    try:
        check(work, os.path.realpath(archive), sandbox == "on", app)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"check_page: {app[0]} loads a page, sandbox {sandbox}")


main()
