#!/usr/bin/env python3
"""A throwaway stdio MCP client: launches one server the way an agent's config says,
initializes, lists tools and calls one read-style tool, timing each step.

Usage: python3 -I probe.py --cwd DIR [--tool NAME] [--args JSON] [--timeout S] -- CMD ARGS...
The server gets this process's environment minus nothing secret-bearing is added: the
config entries probed here have no env or headers. Output is JSON lines on stdout.
"""
import argparse
import json
import os
import select
import subprocess
import sys
import time


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cwd", required=True)
    ap.add_argument("--tool")
    ap.add_argument("--args", default="{}")
    ap.add_argument("--timeout", type=float, default=60.0)
    ap.add_argument("--show-tools", action="store_true")
    ap.add_argument("cmd", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    cmd = a.cmd[1:] if a.cmd and a.cmd[0] == "--" else a.cmd

    t0 = time.monotonic()
    proc = subprocess.Popen(cmd, cwd=a.cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True, bufsize=1)
    out = {"cmd": cmd, "cwd": a.cwd}

    def send(msg):
        proc.stdin.write(json.dumps(msg) + "\n")
        proc.stdin.flush()

    def recv(want, deadline):
        buf = ""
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
            out[name] = "no reply (exit=%s)" % proc.poll()
            return None
        if "error" in reply:
            out[name] = {"error": reply["error"]}
            return None
        return reply["result"]

    try:
        init = step("initialize", 1, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "combine-m3-probe", "version": "0"}}})
        if init is not None:
            out["server"] = init.get("serverInfo")
            out["protocolVersion"] = init.get("protocolVersion")
            send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            tools = step("tools_list", 2, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
            if tools is not None:
                names = [t["name"] for t in tools.get("tools", [])]
                out["tool_count"] = len(names)
                if a.show_tools:
                    out["tools"] = [{"name": t["name"],
                                     "readOnlyHint": (t.get("annotations") or {}).get("readOnlyHint")}
                                    for t in tools.get("tools", [])]
                if a.tool:
                    res = step("tool_call", 3, {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                                                "params": {"name": a.tool, "arguments": json.loads(a.args)}})
                    if res is not None:
                        text = "".join(c.get("text", "") for c in res.get("content", []) if c.get("type") == "text")
                        out["tool_isError"] = res.get("isError", False)
                        out["tool_result_bytes"] = len(text.encode())
                        out["tool_result_head"] = text[:200]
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
        err = proc.stderr.read()
        out["stderr_lines"] = len(err.splitlines())
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
