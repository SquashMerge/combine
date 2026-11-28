#!/usr/bin/env python3
"""A throwaway stdio MCP client for the M3 experiment, limited to reviewed servers and calls.

It launches one allowlisted server, initializes, lists tools and, if asked, makes one
allowlisted read call, timing each step. Anything not in SERVERS or CALLS is refused,
whatever the server's annotations say. The child gets a minimal environment (PATH and
HOME only). Output is bounded metadata: timings, the negotiated protocol version, tool
names and annotation flags, result content types and sizes, structuredContent's top-level
keys, and JSON-RPC error codes. No arguments, URLs, server strings, error messages or
result text are printed.

Usage:
  python3 -I probe.py --server trellis --cwd <repo> [--call workspace_describe|search_symbols]
  python3 -I probe.py --server combine --cwd <project> [--call list_panels|panel_status]
"""
import argparse
import json
import os
import select
import subprocess
import time

COMBINE_SOCKET = os.path.expanduser(
    "~/Library/Application Support/com.squashmerge.combined/combined.sock"
)

# Reviewed launch definitions: the commands the agents' configs name, nothing else.
SERVERS = {
    "trellis": ["trellis", "mcp"],
    "combine": ["/opt/homebrew/bin/combine", "mcp", "--socket", COMBINE_SOCKET],
}

# Reviewed read calls: (server, call name) -> (tool, exact arguments).
CALLS = {
    ("trellis", "workspace_describe"): ("trellis_workspace_describe", {"schemaVersion": 1}),
    ("trellis", "search_symbols"): (
        "trellis_search_symbols",
        {"schemaVersion": 1, "query": "PanelStore"},
    ),
    ("combine", "list_panels"): ("list_panels", {}),
    ("combine", "panel_status"): ("panel_status", {"panel": "panel-1048577"}),
}

ANNOTATION_FLAGS = ("readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint")


def child_env():
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": os.path.expanduser("~")}
    return env


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--server", required=True, choices=sorted(SERVERS))
    ap.add_argument("--cwd", required=True)
    ap.add_argument("--call", choices=sorted({c for (_, c) in CALLS}))
    ap.add_argument("--timeout", type=float, default=60.0)
    a = ap.parse_args()
    if a.call and (a.server, a.call) not in CALLS:
        ap.error(f"call {a.call!r} is not reviewed for server {a.server!r}")

    out = {"server": a.server}
    t0 = time.monotonic()
    proc = subprocess.Popen(
        SERVERS[a.server], cwd=a.cwd, env=child_env(), stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1,
    )

    def send(msg):
        proc.stdin.write(json.dumps(msg) + "\n")
        proc.stdin.flush()

    def recv(want, deadline):
        while time.monotonic() < deadline:
            r, _, _ = select.select([proc.stdout], [], [], max(0.0, deadline - time.monotonic()))
            if not r:
                break
            line = proc.stdout.readline()
            if not line:
                return None
            try:
                m = json.loads(line)
            except ValueError:
                continue
            if m.get("id") == want:
                return m
        return None

    def step(name, msg_id, msg):
        start = time.monotonic()
        send(msg)
        reply = recv(msg_id, start + a.timeout)
        out[name + "_ms"] = round((time.monotonic() - start) * 1000)
        if reply is None:
            out[name] = "no reply"
            return None
        if "error" in reply:
            out[name] = {"error_code": (reply.get("error") or {}).get("code")}
            return None
        return reply.get("result") or {}

    try:
        init = step("initialize", 1, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "combine-m3-probe", "version": "0"}}})
        if init is not None:
            out["protocolVersion"] = init.get("protocolVersion")
            send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            tools = step("tools_list", 2, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
            if tools is not None:
                out["tools"] = [
                    {"name": t.get("name"),
                     "flags": {f: (t.get("annotations") or {}).get(f) for f in ANNOTATION_FLAGS
                               if (t.get("annotations") or {}).get(f) is not None}}
                    for t in tools.get("tools", [])
                ]
                if a.call:
                    tool, args = CALLS[(a.server, a.call)]
                    res = step("tool_call", 3, {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                                                "params": {"name": tool, "arguments": args}})
                    if res is not None:
                        out["tool"] = tool
                        out["tool_isError"] = bool(res.get("isError", False))
                        out["content"] = [
                            {"type": c.get("type"), "bytes": len(json.dumps(c).encode())}
                            for c in res.get("content", [])
                        ]
                        sc = res.get("structuredContent")
                        out["structuredContent_keys"] = sorted(sc) if isinstance(sc, dict) else None
    finally:
        out["total_ms"] = round((time.monotonic() - t0) * 1000)
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
            out["exit_after_stdin_close"] = proc.returncode
        except subprocess.TimeoutExpired:
            proc.terminate()
            proc.wait(timeout=5)
            out["exit_after_stdin_close"] = "did not exit in 5 s; terminated"
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
