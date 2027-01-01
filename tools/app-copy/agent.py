"""Stands in for an agent in a terminal of a private copy. Never a real one: it only repeats what it gets.

    /usr/bin/python3 -I -B agent.py ROOT screen|agent|agent-asks|diagram|records|web-page

`screen` prints a known screen and waits. `agent` does that too, reports its state to herdr-core as
Antigravity does, since Combine types only into an agent it knows, and answers each line with
`got: <line>`. The lines `working`, `blocked` and `idle` set the state instead, and `ask <text>` puts a
question into Combine's Tracker, through this copy's own `combine mcp`. `agent-asks` begins with one.
`diagram`, `records` and `web-page` begin with such a panel, made as an agent makes one. The first and
the last are in the first tile of the space. The page names no site, so Combine opens it without asking.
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
PAGE = """<!doctype html><title>Stand-in page</title>
<style>body { margin: 0; background: rgb(220 30 30); color: white; font: 20px sans-serif }</style>
<button onclick="said.textContent = 'pressed'">Press</button><input aria-label=Field><p id=said>not pressed</p>
"""
# What each makes: the arguments of `create_panel`, and whether it wants a tile.
PANELS = {
    "diagram": ({"renderer": "mermaid", "title": "Stand-in diagram", "content": "flowchart TD\n  A[Begin] --> B[End]"}, True),
    "records": ({
        "renderer": "records", "title": "Stand-in records", "columns": [{"id": "what", "label": "What", "type": "text"}],
        "records": {
            "type": "combine/row@1", "as_of": "2026-12-01T09:00:00.000Z", "errors": [],
            "records": [{"key": key, "cells": {"what": "row " + key}} for key in ("one", "two")],
        },
    }, False),
    "web-page": ({"renderer": "web", "title": "Stand-in page", "content": PAGE}, True),
}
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


def until_done(call, did, didnt):
    """Until Combine knows this terminal and its space."""
    end = time.monotonic() + LISTED
    while True:
        done, said = call()
        if done or time.monotonic() >= end:
            print(did if done else didnt + said, flush=True)
            return
        time.sleep(0.5)


def ask(root, question):
    until_done(lambda: tool(root, "tracker_add", {
        "title": question, "detail": "Pick **red** or blue.", "status": "waiting_on_operator", "key": "stand-in-%d" % time.time_ns(),
    }), "asked: " + question, "it couldn't ask: ")


def make(root, what):
    arguments, wants_tile = PANELS[what]

    def call():
        # The same key each time, so that a second try makes no second one. All stand-ins are in one space,
        # where a key that another has used would only give that one's panel back.
        more = {"idempotency_key": "stand-in-" + what}
        if wants_tile:
            done, said = tool(root, "list_tiles", {})
            tiles = [tile["tile"] for tab in json.loads(said)["tabs"] for tile in tab["tiles"]] if done else []
            if not tiles:
                return False, "there is no tile: " + said
            more["placement"] = tiles[0]
        return tool(root, "create_panel", {**arguments, **more})

    until_done(call, "made: " + what, "it couldn't make it: ")


def main(root, what):
    print("\n".join(SCREEN), flush=True)
    if what == "screen":
        while True:
            time.sleep(60)
    report("idle")
    if what == "agent-asks":
        ask(root, QUESTION)
    elif what in PANELS:
        make(root, what)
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
