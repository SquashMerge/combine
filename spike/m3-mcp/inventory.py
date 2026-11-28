#!/usr/bin/env python3
"""Lists the MCP server definitions agent configs hold for one project, read-only.

Prints the source, server name, transport, the executable's basename and its argument
count, or a URL reduced to its origin (scheme://host[:port]). Arguments, URL userinfo,
path and query, and the values under env, headers, environment and oauth are never
printed: they can hold credentials. Only the presence of the secret-bearing keys is shown.

The names, transports and executable basenames that are printed are display metadata
copied from the configs. They are not checked, so this is no guarantee that an arbitrary
config string is free of secrets; review the output before sharing it.
Usage: python3 -I inventory.py <project-dir>
"""
import json
import os
import sys
from urllib.parse import urlsplit

HOME = os.path.expanduser("~")
SECRET_KEYS = ("env", "headers", "environment", "oauth")


def reduce_url(url):
    try:
        u = urlsplit(url)
        host = u.hostname or ""
        port = f":{u.port}" if u.port else ""
        return f"{u.scheme}://{host}{port}"
    except ValueError:
        return "<unparseable url>"


def describe(name, spec, source):
    if not isinstance(spec, dict):
        return
    kind = spec.get("type") or spec.get("transport")
    cmd = spec.get("command")
    url = spec.get("url")
    argv = cmd if isinstance(cmd, list) else ([cmd] if cmd else []) + list(spec.get("args") or [])
    if not kind:
        kind = "stdio" if argv else ("http" if url else "?")
    kind = {"local": "stdio (opencode local)", "remote": "http (opencode remote)"}.get(kind, kind)
    secret = sorted(k for k in spec if k in SECRET_KEYS)
    if argv:
        where = f"{os.path.basename(str(argv[0]))} (+{len(argv) - 1} args)"
    elif url:
        where = reduce_url(str(url))
    else:
        where = ""
    print(f"{source}\t{name}\t{kind}\t{where}\tsecret-bearing keys: {secret or '-'}")


def load(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def main(project):
    project = os.path.abspath(project)
    p = load(os.path.join(project, ".mcp.json")) or {}
    for n, s in (p.get("mcpServers") or {}).items():
        describe(n, s, "project .mcp.json")
    c = load(os.path.join(HOME, ".claude.json")) or {}
    for n, s in (c.get("mcpServers") or {}).items():
        describe(n, s, "claude user scope (~/.claude.json)")
    others = 0
    for proj, pc in (c.get("projects") or {}).items():
        servers = (pc or {}).get("mcpServers") or {}
        if os.path.abspath(proj) == project:
            for n, s in servers.items():
                describe(n, s, "claude local scope (~/.claude.json projects)")
        elif servers:
            others += 1
    print(f"(claude local-scope servers exist for {others} other projects; not listed)")
    for path in (
        os.path.join(project, "opencode.json"),
        os.path.join(HOME, ".config/opencode/opencode.json"),
        os.path.join(HOME, ".config/opencode/config.json"),
    ):
        o = load(path) or {}
        for n, s in (o.get("mcp") or {}).items():
            describe(n, s, "opencode " + path.replace(HOME, "~"))


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else os.getcwd())
