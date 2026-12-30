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
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

WITHIN = 180
# An answer of `combine mcp`. The daemon gives a page check 60 s.
ANSWER_WITHIN = 90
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
        # With its program gone the wait below ends.
        late = threading.Timer(ANSWER_WITHIN, self.shim.kill)
        late.start()
        try:
            self.send({"id": self.last, "method": method, "params": params})
            for line in self.shim.stdout:
                answer = json.loads(line)
                if answer.get("id") == self.last:
                    return answer.get("result") or fail(answer)
        finally:
            late.cancel()
        return fail(f"combine mcp ended, or gave no answer to {method} in {ANSWER_WITHIN} s")

    def tool(self, name, **arguments):
        """What a tool answers: whether it did it, and its text."""
        result = self.ask("tools/call", {"name": name, "arguments": arguments})
        return not result.get("isError"), result["content"][0]["text"]


def until_done(agent, app, name, before=lambda: None, **arguments):
    """Calls a tool until it does it: the daemon has to find the project, and the app the daemon.
    `before` is called ahead of each try."""
    end = time.monotonic() + WITHIN
    while True:
        before()
        done, text = agent.tool(name, **arguments)
        if done:
            return json.loads(text)
        print(f"check_page: {name}, asked again: {text}", file=sys.stderr, flush=True)
        if app.poll() is not None:
            fail(f"the app ended with {app.returncode}")
        if time.monotonic() > end:
            fail(f"{name}: {text}")
        time.sleep(1)


def end_all(program, how):
    """Ends a program with all it started."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(program.pid, how)


class Core:
    """The herdr-core of this check. It is asked and stopped over its socket, since hc's own commands
    start a core when none answers."""

    def __init__(self, env, project, said):
        self.socket, self.home = Path(env["XDG_RUNTIME_DIR"]) / "herdr-core/check.sock", env["HOME"]
        if self.socket.exists():
            fail("a herdr-core is there already")
        subprocess.run(["herdr-core", "server", "start"], check=True, cwd=project, **said)
        with self.line() as line:
            if not line:
                fail("the herdr-core didn't start")
            self.id, self.pid = self.status(line)

    @contextlib.contextmanager
    def line(self):
        """A connection to it, or None when it takes none for 30 s: what holds its terminals starts it again
        when it dies."""
        end = time.monotonic() + 30
        while True:
            with socket.socket(socket.AF_UNIX) as line:
                line.settimeout(60)
                try:
                    line.connect(str(self.socket))
                except OSError:
                    if time.monotonic() > end:
                        yield None
                        return
                else:
                    with line.makefile("rw") as both:
                        yield both
                    return
            time.sleep(0.2)

    @staticmethod
    def ask(line, method):
        line.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}}) + "\n")
        line.flush()
        answer = json.loads(line.readline() or "{}")
        if "result" not in answer:
            fail(f"the herdr-core doesn't answer {method}: {answer}")
        return answer["result"]

    def status(self, line):
        """Its id and process. That one has this check's home folder, which the default core never has."""
        status = self.ask(line, "server.status")
        core, pid = status["core"]["id"], status["pid"]
        if not core or f"HOME={self.home}".encode() not in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0"):
            fail("the herdr-core that answers isn't this check's")
        return core, pid

    def stop(self):
        with self.line() as line:
            if line:
                core, self.pid = self.status(line)
                if core != self.id:
                    fail("another herdr-core answers than the one started")
                self.ask(line, "server.stop")
            else:
                print("check_page: the herdr-core takes no connection", file=sys.stderr)
        end = time.monotonic() + 30
        # One that ended by itself leaves its socket, and what holds its terminals may start it again.
        while self.socket.exists() or is_alive(self.pid):
            if time.monotonic() > end:
                fail("the herdr-core didn't stop")
            time.sleep(0.2)


def stat(pid):
    """A process's name, state and parent."""
    # A name can have spaces and brackets.
    name, rest = Path(f"/proc/{pid}/stat").read_text().split("(", 1)[1].rsplit(")", 1)
    state, parent = rest.split()[:2]
    return name, state, int(parent)


def is_alive(pid):
    try:
        return stat(pid)[1] != "Z"
    except OSError:
        return False


def page_processes(app):
    """The processes below the app that draw a page or Combine's own."""
    all_of_them = {}
    for entry in Path("/proc").iterdir():
        # One may end meanwhile.
        with contextlib.suppress(OSError):
            if entry.name.isdigit():
                all_of_them[int(entry.name)] = stat(entry.name)

    def is_below(pid):
        while pid in all_of_them:
            pid = all_of_them[pid][2]
            if pid == app.pid:
                return True
        return False

    return {pid for pid, (name, _, _) in all_of_them.items() if name.startswith("WebKitWebProc") and is_below(pid)}


def look_at(pid, sandbox, home):
    """Whether a page's process has the sandbox, or none."""
    has = os.readlink(f"/proc/{pid}/ns/mnt") != os.readlink("/proc/self/ns/mnt")
    if has != sandbox:
        fail(f"the sandbox is {'on' if has else 'off'}")
    if has:
        root = Path(f"/proc/{pid}/root")
        if not (root / "usr").exists():
            fail("what the page's process sees can't be looked at")
        if (root / str(home / ".config").lstrip("/")).exists():
            fail("the page's process sees the home folder")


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
    daemon = {"version": 1, "herdr_core_socket": str(run / "herdr-core/check.sock")}
    (home / ".config/combine/daemon.json").write_text(json.dumps(daemon))
    door = home / "Library/Application Support/com.squashmerge.combined/combined.sock"
    hosts = {"version": 1, "hosts": [{"name": "here", "socket": str(door)}]}
    (home / ".local/share/com.squashmerge.combine/hosts.json").write_text(json.dumps(hosts))
    subprocess.run(["git", "init", "-q", project], check=True, env=env)
    log = (work / "log").open("wb")
    said = {"env": env, "stdin": subprocess.DEVNULL, "stdout": log, "stderr": log}
    started, core = [], None
    try:
        core = Core(env, project, said)
        subprocess.run(["herdr-core", "run", "--bg", "sh"], check=True, cwd=project, **said)
        started.append(subprocess.Popen(["combined", "serve"], start_new_session=True, **said))
        app = subprocess.Popen(["xvfb-run", "-a", "dbus-run-session", "--", *app], start_new_session=True, **said)
        started.append(app)
        end = time.monotonic() + WITHIN
        while not door.exists():
            if time.monotonic() > end:
                fail("the daemon didn't start")
            time.sleep(0.2)
        agent = Agent(env, project)
        started.append(agent.shim)
        until_done(agent, app, "list_panels")
        until_done(agent, app, "create_panel", renderer="web", id="checked", content=PAGE, hosts=[], placement="main")
        # The copy that is checked gets a process of its own, so it is new since the call. It is still there after.
        # Combine's own page has to be there before, or it would be new too.
        while not page_processes(app):
            if time.monotonic() > end:
                fail("Combine's own page has no process below the app")
            time.sleep(0.2)
        before = set()

        def look():
            before.clear()
            before.update(page_processes(app))

        report = until_done(agent, app, "page_check", before=look, panel="checked")
        if report.get("loaded") is not True or "the page runs, and kept yes" not in json.dumps(report):
            fail(f"the page didn't load: {report}")
        copies = page_processes(app) - before
        if not copies:
            fail("the checked page has no process of its own")
        for pid in copies:
            look_at(pid, sandbox, home)
        if app.poll() is not None:
            fail(f"the app ended with {app.returncode}")
    except BaseException as why:
        # The core's end below can fail too, and only the last reason would be told.
        print(why, file=sys.stderr)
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
        log.close()
        if core:
            core.stop()


def main():
    if len(sys.argv) < 4 or sys.argv[2] not in ("on", "off"):
        raise SystemExit(__doc__)
    archive, sandbox, *app = sys.argv[1:]
    # Short, for the sockets' sake.
    work = Path(tempfile.mkdtemp(prefix="cp.", dir="/tmp"))
    # If it fails, the folder stays: its herdr-core may still run.
    check(work, os.path.realpath(archive), sandbox == "on", app)
    shutil.rmtree(work, ignore_errors=True)
    print(f"check_page: {app[0]} loads a page, sandbox {sandbox}")


main()
