#!/usr/bin/env python3
"""The driver of stream-bench: starts a daemon of its own on the core it is given, installs a made-up
plugin, watches its panels as the app does, and measures. Run it through `stream-bench`."""
import argparse
import json
import os
import pty
import select
import signal
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "latency"))
import echo_latency as wire  # noqa: E402

LOADER = """
export default async function load(ctx) {
  ctx.cli.stream(LABEL);
  return [];
}
export function onLines(ctx, lines) {
  return CHART ? lines.flatMap((line) => JSON.parse(line.text)) : JSON.parse(lines[lines.length - 1].text);
}
"""
KINDS = ("chart", "table", "full-chart", "full-table")
SPACES = {
    "usual": ["chart", "table", "chart", "table"],
    "full": ["full-chart", "full-table"] * 8,
}
MAX_CPU = 5.0
MAX_BYTES_S = 40_000
ONE_FRAME = 65_536
# A stream runs on this long after its panel's last client is gone.
GRACE_S = 12


def write(path, value):
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    with open(path, "w") as f:
        f.write(value if isinstance(value, str) else json.dumps(value))
    os.chmod(path, 0o600)


def prepare(args):
    root = args.root
    config = os.path.join(root, "daemon", "daemon.json")
    write(config, {"version": 1, "backend": "herdr-core", "herdr_core_socket": args.core_socket,
                   "data_dir": os.path.join(root, "data"), "socket": os.path.join(root, "daemon", "wire.sock")})
    write(os.path.join(root, "daemon", "settings.json"), {"version": 1, "cli": [
        {"label": "bench-" + kind, "mode": "stream", "program": sys.executable,
         "args": ["-I", os.path.join(HERE, "source.py"), kind]} for kind in KINDS]})
    plugin = os.path.join(root, "bench")
    panels = {}
    for kind in KINDS:
        chart = kind.endswith("chart")
        panels[kind] = {"title": kind, "produces": "combine/series@1" if chart else "combine/row@1",
                        "loader": kind + ".js", "refresh": {"interval_secs": 3600}}
        if chart:
            panels[kind].update({"x_axis": "time", "y_axis": {"min": 0, "max": 100}})
        else:
            panels[kind]["columns"] = [{"id": "name", "label": "Program", "type": "text"},
                                       {"id": "cpu", "label": "CPU", "type": "number"},
                                       {"id": "memory", "label": "Memory", "type": "number"},
                                       {"id": "note", "label": "Note", "type": "text"}]
        write(os.path.join(plugin, kind + ".js"),
              LOADER.replace("LABEL", json.dumps("bench-" + kind)).replace("CHART", "true" if chart else "false"))
    write(os.path.join(plugin, "plugin.json"),
          {"version": 1, "name": "bench", "release": "1.0.0",
           "capabilities": {"cli": ["bench-" + kind for kind in KINDS]}, "panels": panels})
    confirmed([args.combine, "plugin", "install", plugin, "--config", config])
    for kind in KINDS:
        confirmed([args.combine, "approvals", "approve", "bench-" + kind, "--config", config])
    return config


def confirmed(argv):
    """Runs a command that asks on a terminal and answers yes: it is the bench's own plugin and
    configuration, under its own root."""
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(argv[0], argv)
    shown, answered, deadline = b"", False, time.monotonic() + 60
    while time.monotonic() < deadline:
        if not select.select([fd], [], [], 0.5)[0]:
            if not answered and shown:
                os.write(fd, b"y\n")
                answered = True
            continue
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            break
        if not chunk:
            break
        shown += chunk
    _, status = os.waitpid(pid, 0)
    os.close(fd)
    if status != 0:
        raise SystemExit("stream-bench: %s failed:\n" % " ".join(argv[1:3]) + shown.decode(errors="replace"))


class Bridge(wire.Bridge):
    """Counts the frames that carry a panel's data, for each echo that waits behind them."""
    updates = 0
    large = 0
    spaces = ()
    panels = ()

    def read_message(self, deadline):
        message = super().read_message(deadline)
        if message["type"] == "terminals":
            self.spaces = message["spaces"]
        elif message["type"] == "panels":
            self.panels = message["panels"]
        if message["type"] in ("panel_result_append", "panel_result_replace"):
            self.updates += 1
            if len(json.dumps(message, separators=(",", ":"))) > ONE_FRAME // 2:
                self.large += 1
        return message


class Client:
    def __init__(self, args, config, space):
        options = argparse.Namespace(io_timeout_s=30.0, connect_timeout_s=30.0, settle_ms=300, timeout_ms=5000, terminal=None,
                                     label=("role", space), cols=None, rows=None, history=0)
        self.bridge = Bridge([args.combined, "connect", "--config", config])
        self.session = wire.Session(self.bridge, options, lambda text: None)
        self.session.handshake()
        self.session.pick_terminal()
        # By the name the daemon gives it: /tmp is a link.
        self.space = next(space["id"] for space in self.bridge.spaces
                          if self.session.terminal["id"] in space["terminals"])
        self.session.attach()
        self.session.take_input()
        self.session.settle()

    def ask(self, kind, **fields):
        request = self.session.request_id()
        self.session.send({"type": kind, "request": request, "space": self.space, **fields})
        return self.session.wait_for(kind, lambda m: m.get("request") == request, 30.0, fatal=False)

    def open_panels(self, kinds):
        """Creates the space's panels as the app does, and approves each."""
        self.ask("watch_layout")
        for kind in kinds:
            made = self.ask("create_and_place", plugin="bench@1/" + kind, params={}, title=None, tile=None)
            if made["type"] != "panel_created":
                raise SystemExit("stream-bench: no panel: %s" % made)
            panel, deadline = made["panel"], time.monotonic() + 30
            while True:
                answer = self.ask("get_execution_manifest", panel=panel)
                if answer["type"] == "execution_manifest":
                    break
                if time.monotonic() > deadline:
                    raise SystemExit("stream-bench: no manifest for %s: %s" % (panel, answer))
                time.sleep(0.1)
            if not answer["approved"]:
                done = self.ask("approve_panel", panel=panel, manifest_hash=answer["manifest_hash"])
                if done["type"] != "panel_approved":
                    raise SystemExit("stream-bench: %s wasn't approved: %s" % (panel, done))

    def settle_streams(self, count):
        """Until every stream has sent."""
        heard, deadline = set(), time.monotonic() + 60
        while len(heard) < count:
            try:
                message = self.bridge.read_message(deadline)
            except wire.Timeout:
                raise SystemExit("stream-bench: only %s of %d panels sent anything:\n%s" % (
                    sorted(heard), count, "\n".join(json.dumps(panel)[:600] for panel in self.bridge.panels)))
            self.session.note(message)
            self.session.ack()
            if message["type"] in ("panel_result_append", "panel_result_replace"):
                heard.add(message["panel"])

    def read_for(self, seconds):
        self.session.idle(seconds)
        self.session.ack()

    def echoes(self, samples):
        """The times of single keystrokes, and how many large updates each waited behind."""
        times, behind = [], []
        for index in range(samples + 10):
            before = self.bridge.large
            took = self.session.sample(wire.ALPHABET[index % len(wire.ALPHABET)])
            if took is None:
                raise SystemExit("stream-bench: a keystroke got no echo")
            if index >= 10:
                times.append(took / 1e6)
                behind.append(self.bridge.large - before)
            self.session.ack()
            self.session.idle(0.05)
        return sorted(times), sorted(behind)

    def close(self):
        self.session.ack()
        self.session.detach()
        self.bridge.close()


def cpu_seconds(pid):
    """The CPU time of the daemon's own process, to a hundredth of a second."""
    text = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True, check=True).stdout.strip()
    total = 0.0
    for part in text.replace("-", ":").split(":"):
        total = total * 60 + float(part)
    return total


def p(values, share):
    return values[min(len(values) - 1, int(len(values) * share))]


def main():
    parser = argparse.ArgumentParser()
    for name in ("root", "core-socket", "combined", "combine"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--seconds", type=float, required=True)
    parser.add_argument("--samples", type=int, required=True)
    args = parser.parse_args()
    args.root = os.path.realpath(args.root)
    config = prepare(args)
    log = open(os.path.join(args.root, "daemon", "serve.log"), "wb")
    env = {"PATH": "/usr/bin:/bin", "HOME": os.environ["HOME"], "TMPDIR": os.environ["TMPDIR"]}
    daemon = subprocess.Popen([args.combined, "serve", "--config", config], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    results = {}
    try:
        socket = os.path.join(args.root, "daemon", "wire.sock")
        deadline = time.monotonic() + 30
        while not os.path.exists(socket):
            if daemon.poll() is not None or time.monotonic() > deadline:
                raise SystemExit("stream-bench: the daemon didn't start:\n" + open(log.name).read()[-2000:])
            time.sleep(0.1)
        for space in ("idle", "usual", "full"):
            panels = SPACES.get(space, [])
            client = Client(args, config, space)
            if panels:
                client.open_panels(panels)
                client.settle_streams(len(panels))
                client.read_for(5)
            cpu, seen, updates, began = cpu_seconds(daemon.pid), client.bridge.bytes_in, client.bridge.updates, time.monotonic()
            client.read_for(args.seconds)
            took = time.monotonic() - began
            result = {
                "panels": len(panels), "updates_s": (client.bridge.updates - updates) / took,
                "cpu_percent": 100 * (cpu_seconds(daemon.pid) - cpu) / took, "bytes_s": (client.bridge.bytes_in - seen) / took,
            }
            times, behind = client.echoes(args.samples)
            result.update({"echo_ms": {"p50": p(times, 0.5), "p95": p(times, 0.95), "max": times[-1]},
                           "large_updates_before_an_echo": {"p95": p(behind, 0.95), "max": behind[-1]}})
            results[space] = result
            client.close()
            print(space, json.dumps(result), flush=True)
            if panels and space != "full":
                time.sleep(GRACE_S)
    except BaseException:
        sys.stderr.write(open(log.name, errors="replace").read()[-2000:])
        raise
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=20)
        except subprocess.TimeoutExpired:
            daemon.kill()
            daemon.wait()
    checks = {
        "4 usual panels: the daemon takes under %g %% of a core" % MAX_CPU: results["usual"]["cpu_percent"] < MAX_CPU,
        "4 usual panels: under %d bytes/s" % MAX_BYTES_S: results["usual"]["bytes_s"] < MAX_BYTES_S,
        "16 full panels: 95 %% of echoes wait behind one large update at most": results["full"]["large_updates_before_an_echo"]["p95"] <= 1,
    }
    for name, passed in checks.items():
        print("%s: %s" % ("pass" if passed else "FAIL", name.replace("%%", "%")))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
