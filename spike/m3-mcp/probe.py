#!/usr/bin/env python3
"""A throwaway stdio MCP client for the M3 experiment, limited to reviewed servers and calls.

It launches one allowlisted server, initializes, lists tools and, if asked, makes one
allowlisted read call, timing each step. Anything not in SERVERS or CALLS is refused,
whatever the server's annotations say.

The servers are pinned to absolute paths checked on the mini on 2026-11-28
(~/.cargo/bin/trellis, /opt/homebrew/bin/combine), not resolved through PATH; the probe
assumes those installations are the trusted ones. The child gets a minimal environment:
a fixed system PATH and HOME.

Server output is untrusted. Stdout is read as bytes; a frame must be newline-terminated
and at most MAX_FRAME bytes before it is decoded, or the step ends as "frame too large"
or "truncated". Every printed value is a timing, a count, a fixed label from this script,
or a server value whose type was checked and which then matched a known set:
- tool names: a str in the server's expected list, printed as matched (others counted);
- readOnlyHint: a bool, else "absent" or "invalid";
- protocolVersion: a str in KNOWN_VERSIONS, else "unknown";
- content item type: a str in CONTENT_TYPES, else "other";
- error codes: an int in ERROR_CODES, printed by name, else "other";
- isError: a bool, else "invalid".
No arguments, URLs, server strings, error messages or result text are printed.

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
# JSON-RPC 2.0's codes, and MCP's resource-not-found code.
ERROR_CODES = {
    -32700: "parse_error",
    -32600: "invalid_request",
    -32601: "method_not_found",
    -32602: "invalid_params",
    -32603: "internal_error",
    -32002: "resource_not_found",
}
MAX_FRAME = 4 * 1024 * 1024
MAX_CONTENT_ITEMS = 16


class FrameError(Exception):
    pass


def is_int(v):
    return isinstance(v, int) and not isinstance(v, bool)


def child_env():
    return {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": HOME}


class Frames:
    """Newline-delimited frames from a binary pipe, each at most MAX_FRAME bytes."""

    def __init__(self, fd):
        self.fd = fd
        self.buf = b""

    def next(self, deadline):
        while True:
            nl = self.buf.find(b"\n")
            if nl != -1:
                if nl > MAX_FRAME:
                    raise FrameError("frame too large")
                frame, self.buf = self.buf[:nl], self.buf[nl + 1:]
                return frame
            if len(self.buf) > MAX_FRAME:
                raise FrameError("frame too large")
            left = deadline - time.monotonic()
            if left <= 0:
                return None
            r, _, _ = select.select([self.fd], [], [], left)
            if not r:
                return None
            chunk = os.read(self.fd, 65536)
            if not chunk:
                if self.buf:
                    raise FrameError("truncated")
                return None
            self.buf += chunk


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
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    frames = Frames(proc.stdout.fileno())

    def send(msg):
        proc.stdin.write(json.dumps(msg).encode() + b"\n")
        proc.stdin.flush()

    def recv(want, deadline):
        while True:
            frame = frames.next(deadline)
            if frame is None:
                return None
            try:
                m = json.loads(frame)
            except ValueError:
                continue
            if isinstance(m, dict) and m.get("id") == want:
                return m

    def step(name, msg_id, msg):
        start = time.monotonic()
        send(msg)
        try:
            reply = recv(msg_id, start + a.timeout)
        except FrameError as e:
            out[name + "_ms"] = round((time.monotonic() - start) * 1000)
            out[name] = "frame too large" if str(e) == "frame too large" else "truncated"
            return None
        out[name + "_ms"] = round((time.monotonic() - start) * 1000)
        if reply is None:
            out[name] = "no reply"
            return None
        if "error" in reply:
            err = reply.get("error")
            code = err.get("code") if isinstance(err, dict) else None
            out[name] = {"error": ERROR_CODES.get(code, "other") if is_int(code) else "other"}
            return None
        result = reply.get("result")
        return result if isinstance(result, dict) else {}

    try:
        init = step("initialize", 1, {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "combine-m3-probe", "version": "0"}}})
        if init is not None:
            v = init.get("protocolVersion")
            out["protocolVersion"] = v if isinstance(v, str) and v in KNOWN_VERSIONS else "unknown"
            send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            tools = step("tools_list", 2, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
            if tools is not None:
                listed = tools.get("tools")
                listed = listed if isinstance(listed, list) else []
                expected = EXPECTED_TOOLS[a.server]
                matched, others = {}, 0
                for t in listed:
                    name = t.get("name") if isinstance(t, dict) else None
                    if isinstance(name, str) and name in expected and name not in matched:
                        ann = t.get("annotations")
                        ro = ann.get("readOnlyHint") if isinstance(ann, dict) else None
                        if isinstance(ro, bool):
                            matched[name] = ro
                        else:
                            matched[name] = "absent" if ro is None else "invalid"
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
                        content = res.get("content")
                        content = content if isinstance(content, list) else []
                        items = []
                        for c in content[:MAX_CONTENT_ITEMS]:
                            ctype = c.get("type") if isinstance(c, dict) else None
                            items.append({
                                "type": ctype if isinstance(ctype, str) and ctype in CONTENT_TYPES else "other",
                                "bytes": len(json.dumps(c).encode()),
                            })
                        out["content"] = items
                        out["content_items"] = len(content)
                        sc = res.get("structuredContent")
                        out["structuredContent_key_count"] = len(sc) if isinstance(sc, dict) else "absent"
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
