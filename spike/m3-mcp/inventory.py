#!/usr/bin/env python3
"""Lists the MCP server definitions agent configs hold for one project, read-only.

Prints the source, server name, transport and command or URL only. Values under env,
headers, environment and oauth are never printed: only whether such keys exist.
Usage: python3 -I inventory.py <project-dir>
"""
import json
import os
import sys

HOME = os.path.expanduser("~")
SECRET_KEYS = ("env", "headers", "environment", "oauth")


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
    where = " ".join(argv) if argv else (url or "")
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
