#!/usr/bin/env python3
"""A throwaway stdio MCP client for the M3 experiment, limited to reviewed servers and calls.

It launches one allowlisted server, initializes, lists tools and, if asked, makes one
allowlisted read call, timing each step. Anything not in SERVERS or CALLS is refused,
whatever the server's annotations say.

The servers are pinned to absolute paths checked on the mini on 2026-11-28
(~/.cargo/bin/trellis, /opt/homebrew/bin/combine), not resolved through PATH; the probe
assumes those installations are the trusted ones. The child gets a minimal environment:
a fixed system PATH and HOME.

Server output is untrusted. Only counts, timings and fixed names are printed: tool names
are compared against the expected list (matched names plus a count of the rest),
readOnlyHint only when it is a real boolean, the protocol version only when it is one the
probe knows, content types only from MCP's fixed set, structuredContent as a key count,
and a JSON-RPC error code only when it is an integer. No arguments, URLs, server strings,
error messages or result text are printed.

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

HOME = os.path.expanduser("~")
COMBINE_SOCKET = os.path.join(HOME, "Library/Application Support/com.squashmerge.combined/combined.sock")

# Reviewed launch definitions, pinned to absolute paths.
SERVERS = {
    "trellis": [os.path.join(HOME, ".cargo/bin/trellis"), "mcp"],
    "combine": ["/opt/homebrew/bin/combine", "mcp", "--socket", COMBINE_SOCKET],
}

# The tools each server is expected to list.
EXPECTED_TOOLS = {
    "trellis": [
        "trellis_workspace_describe", "trellis_find_symbols", "trellis_search_symbols",
        "trellis_declaration", "trellis_outgoing_calls", "trellis_incoming_calls",
        "trellis_read_source", "trellis_call_graph", "trellis_references",
        "trellis_rules_check", "trellis_rules_explain", "trellis_show", "trellis_endpoints",
    ],
    "combine": [
        "create_panel", "update_panel", "show_diagram", "panel_status", "list_panels",
        "remove_panel",
    ],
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

KNOWN_VERSIONS = {"2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"}
CONTENT_TYPES = {"text", "image", "audio", "resource", "resource_link"}
MAX_LINE = 4 * 1024 * 1024


def child_env():
    return {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": HOME}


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
            line = proc.stdout.readline(MAX_LINE)
            if not line:
                return None
            try:
                m = json.loads(line)
            except ValueError:
                continue
            if isinstance(m, dict) and m.get("id") == want:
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
            err = reply.get("error")
            code = err.get("code") if isinstance(err, dict) else None
            out[name] = {"error_code": code if isinstance(code, int) and not isinstance(code, bool) else "invalid"}
            return None
        result = reply.get("result")
        return result if isinstance(result, dict) else {}

    try:
        init = step("initialize", 1, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "combine-m3-probe", "version": "0"}}})
        if init is not None:
            v = init.get("protocolVersion")
            out["protocolVersion"] = v if v in KNOWN_VERSIONS else "unknown"
            send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            tools = step("tools_list", 2, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
            if tools is not None:
                listed = tools.get("tools") if isinstance(tools.get("tools"), list) else []
                expected = EXPECTED_TOOLS[a.server]
                matched, others = {}, 0
                for t in listed:
                    name = t.get("name") if isinstance(t, dict) else None
                    if name in expected and name not in matched:
                        ann = t.get("annotations") if isinstance(t.get("annotations"), dict) else {}
                        ro = ann.get("readOnlyHint")
                        matched[name] = ro if isinstance(ro, bool) else ("absent" if ro is None else "invalid")
                    else:
                        others += 1
                out["tools_matched"] = {n: matched[n] for n in expected if n in matched}
                out["tools_expected_missing"] = sum(1 for n in expected if n not in matched)
                out["tools_other_count"] = others
                if a.call:
                    tool, args = CALLS[(a.server, a.call)]
                    res = step("tool_call", 3, {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                                                "params": {"name": tool, "arguments": args}})
                    if res is not None:
                        out["tool"] = tool
                        is_err = res.get("isError", False)
                        out["tool_isError"] = is_err if isinstance(is_err, bool) else "invalid"
                        content = res.get("content") if isinstance(res.get("content"), list) else []
                        out["content"] = [
                            {"type": c.get("type") if isinstance(c, dict) and c.get("type") in CONTENT_TYPES else "other",
                             "bytes": len(json.dumps(c).encode())}
                            for c in content[:16]
                        ]
                        out["content_items"] = len(content)
                        sc = res.get("structuredContent")
                        out["structuredContent_key_count"] = len(sc) if isinstance(sc, dict) else None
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
