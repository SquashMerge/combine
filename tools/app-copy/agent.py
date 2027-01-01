"""Stands in for an agent in a terminal of a private copy. Never a real one: it only repeats what it gets.

    /usr/bin/python3 -I -B agent.py ROOT screen|agent|agent-asks

`screen` prints a known screen and waits. `agent` does that too, reports its state to herdr-core as
Antigravity does, since Combine types only into an agent it knows, and answers each line with
`got: <line>`. The lines `working`, `blocked` and `idle` set the state instead, and `ask <text>` puts a
question into Combine's Tracker, through this copy's own `combine mcp`. `agent-asks` begins with one.
"""

import json
import subprocess
import sys
import time

QUESTION = "Which colour should the button have?"
SCREEN = (
    "\x1b[1;36mStand-in\x1b[0m  \x1b[32m■\x1b[33m■\x1b[31m■\x1b[0m  ünïcödé ✓ 漢字",
    "\x1b[7m inverse \x1b[0m \x1b[4munderlined\x1b[0m \x1b[1mbold\x1b[0m \x1b[48;5;24m blue ground \x1b[0m",
)
STATES = {"working": "working", "blocked": "blocked:kind=question", "idle": "idle"}
LISTED = 30  # seconds until Combine knows this terminal


def report(state):
    sys.stdout.write("\x1b]7501;state=%s:app=antigravity\x07" % STATES[state])
    sys.stdout.flush()


def tool(root, name, arguments):
    """What a tool of the copy's own `combine mcp` answers: whether it did it, and its text."""
    hello = {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "stand-in", "version": "0"}}
    talk = (
        {"id": 1, "method": "initialize", "params": hello},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}},
    )
    with subprocess.Popen(
        [root + "/combine", "mcp", "--socket", root + "/daemon/wire.sock"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
    ) as server:
        for call in talk:
            server.stdin.write(json.dumps({"jsonrpc": "2.0", **call}) + "\n")
        server.stdin.flush()
        for line in server.stdout:
            said = json.loads(line)
            if said.get("id") == 2:
                server.stdin.close()
                done = said.get("result") or {"isError": True, "content": [{"text": str(said.get("error"))}]}
                return not done.get("isError"), done["content"][0]["text"]
    return False, "combine mcp ended"


def ask(root, question):
    end = time.monotonic() + LISTED
    while True:
        done, said = tool(root, "tracker_add", {
            "title": question, "detail": "Pick **red** or blue.", "status": "waiting_on_operator", "key": "stand-in-%d" % time.time_ns(),
        })
        if done or time.monotonic() >= end:
            print("asked: " + question if done else "it couldn't ask: " + said, flush=True)
            return
        time.sleep(0.5)


def main(root, what):
    print("\n".join(SCREEN), flush=True)
    if what == "screen":
        while True:
            time.sleep(60)
    report("idle")
    if what == "agent-asks":
        ask(root, QUESTION)
    for line in map(str.strip, sys.stdin):
        if line in STATES:
            report(line)
            continue
        # Each prompt is a turn, as an agent's is.
        report("working")
        if line.startswith("ask "):
            ask(root, line[len("ask "):])
        elif line:
            print("got: " + line, flush=True)
        report("idle")


if __name__ == "__main__":
    main(*sys.argv[1:])
