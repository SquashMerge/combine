#!/usr/bin/env python3
"""Lists the MCP server definitions agent configs hold for one project, read-only.

Every printed value is a fixed label from this script, a count, or a config value whose
type was checked and which matched a known set or shape:
- the source: a fixed label (opencode's names one of three fixed config paths);
- the server name and the executable's basename: printed only when they are short plain
  identifiers (letters, digits, "_", "-", "."; at most 64 characters), else "<other>";
- the transport: one of a fixed set, else "other";
- a URL: its origin only, with the scheme in {http, https}, a host of letters, digits,
  "." and "-", and an integer port, else "<other url>";
- the argument count, and which of env, headers, environment and oauth are present.
Argument values, URL userinfo, paths and queries, and the values under those keys are never
printed: they can hold credentials. A plain identifier can still be a secret in principle,
so this is display metadata, not a guarantee; review the output before sharing it.
Usage: python3 -I inventory.py <project-dir>
"""
import json
import os
import re
import sys
from urllib.parse import urlsplit

HOME = os.path.expanduser("~")
SECRET_KEYS = ("env", "headers", "environment", "oauth")
TRANSPORTS = {"stdio": "stdio", "http": "http", "sse": "sse", "streamable-http": "http",
              "local": "stdio (opencode local)", "remote": "http (opencode remote)"}
PLAIN = re.compile(r"^[A-Za-z0-9_.-]{1,64}$")
HOST = re.compile(r"^[A-Za-z0-9.-]{1,253}$")


def plain(v):
    return v if isinstance(v, str) and PLAIN.match(v) else "<other>"


def origin(url):
    if not isinstance(url, str):
        return "<other url>"
    try:
        u = urlsplit(url)
        port = u.port
    except ValueError:
        return "<other url>"
    host = u.hostname
    if u.scheme not in ("http", "https") or not isinstance(host, str) or not HOST.match(host):
        return "<other url>"
    return f"{u.scheme}://{host}" + (f":{port}" if isinstance(port, int) else "")


def describe(name, spec, source):
    if not isinstance(spec, dict):
        return
    cmd = spec.get("command")
    args = spec.get("args")
    if isinstance(cmd, list):
        argv = cmd
    elif isinstance(cmd, str):
        argv = [cmd] + (args if isinstance(args, list) else [])
    else:
        argv = []
    url = spec.get("url")
    kind = spec.get("type") if spec.get("type") is not None else spec.get("transport")
    if kind is None:
        transport = "stdio" if argv else ("http" if url is not None else "other")
    else:
        transport = TRANSPORTS.get(kind, "other") if isinstance(kind, str) else "other"
    secret = [k for k in SECRET_KEYS if k in spec]
    if argv:
        exe = os.path.basename(argv[0]) if isinstance(argv[0], str) else None
        where = f"{plain(exe)} (+{len(argv) - 1} args)"
    elif url is not None:
        where = origin(url)
    else:
        where = "-"
    print(f"{source}\t{plain(name)}\t{transport}\t{where}\tsecret-bearing keys: {secret or '-'}")


def load(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def servers(obj, key):
    s = obj.get(key) if isinstance(obj, dict) else None
    return s.items() if isinstance(s, dict) else []


def main(project):
    project = os.path.abspath(project)
    for n, s in servers(load(os.path.join(project, ".mcp.json")), "mcpServers"):
        describe(n, s, "project .mcp.json")
    c = load(os.path.join(HOME, ".claude.json"))
    for n, s in servers(c, "mcpServers"):
        describe(n, s, "claude user scope (~/.claude.json)")
    others = 0
    projects = c.get("projects") if isinstance(c, dict) else None
    for proj, pc in (projects.items() if isinstance(projects, dict) else []):
        entries = list(servers(pc, "mcpServers"))
        if isinstance(proj, str) and os.path.abspath(proj) == project:
            for n, s in entries:
                describe(n, s, "claude local scope (~/.claude.json projects)")
        elif entries:
            others += 1
    print(f"(claude local-scope servers exist for {others} other projects; not listed)")
    for path, label in (
        (os.path.join(project, "opencode.json"), "opencode (project opencode.json)"),
        (os.path.join(HOME, ".config/opencode/opencode.json"), "opencode (~/.config/opencode/opencode.json)"),
        (os.path.join(HOME, ".config/opencode/config.json"), "opencode (~/.config/opencode/config.json)"),
    ):
        for n, s in servers(load(path), "mcp"):
            describe(n, s, label)


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else os.getcwd())
