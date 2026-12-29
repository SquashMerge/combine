"""Stands in for an agent, in a terminal that Combine shows: python3 /desk/agent.py page | check ID | act ID | <tool> [JSON]

`page` makes the checklist's page as a panel, `check` and `act` check it and use it. Anything else is
the name of a tool of `combine mcp`, with its arguments.
"""
import json
import subprocess
import sys

shim = subprocess.Popen(["combine", "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
last = 0


def send(method, params, answered=True):
    global last
    message = {"jsonrpc": "2.0", "method": method, "params": params}
    if answered:
        last += 1
        message["id"] = last
    shim.stdin.write(json.dumps(message) + "\n")
    shim.stdin.flush()
    while answered:
        line = shim.stdout.readline()
        if not line:
            sys.exit("combine mcp ended")
        answer = json.loads(line)
        if answer.get("id") == last:
            return answer.get("result") or sys.exit(json.dumps(answer))


def tool(name, **arguments):
    """Calls a tool and prints what it says, a picture only by its size."""
    result = send("tools/call", {"name": name, "arguments": arguments})
    for part in result["content"]:
        print(part.get("text") or f"[{part['type']}, {len(part.get('data', ''))} characters]", flush=True)
    return result


send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "agent.py", "version": "1"}})
send("notifications/initialized", {}, answered=False)
do, rest = sys.argv[1] if len(sys.argv) > 1 else "list_panels", sys.argv[2:]
if do == "page":
    page = open("/desk/page/index.html").read()
    tool("create_panel", renderer="web", title="Checklist page", content=page, hosts=["api.allowed.example"], placement=rest[0] if rest else "main")
elif do == "check":
    tool("page_check", panel=rest[0])
elif do == "act":
    steps = [{"do": "type", "on": "Type here", "text": "from the agent", "clear": True}, {"do": "click", "on": "Save"}, {"do": "wait", "text": "Saved from the agent"}]
    tool("page_check", panel=rest[0])
    tool("page_act", panel=rest[0], target="test", steps=steps)
else:
    tool(do, **json.loads(rest[0] if rest else "{}"))
shim.stdin.close()
