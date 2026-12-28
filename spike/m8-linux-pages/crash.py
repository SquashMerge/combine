"""Point 6, alone: what the engine says when a page's process is killed, and when a page loops."""
import signal, subprocess
from lx import *


def kids():
    return {int(l.split()[0]) for l in subprocess.run(["ps", "axo", "pid,ppid,args"], capture_output=True, text=True).stdout.splitlines() if "/WebKitWebProcess" in l and l.split()[1] == str(os.getpid())}


p = Page({"index.html": "<body>page"}, off=SWITCHES)
p.load(); rest(1)
print("processes for one page:", len(kids()), flush=True)
for k in kids():
    os.kill(k, signal.SIGKILL)
until(lambda: p.crashed, 6)
print("killed:", p.crashed, p.events[-2:], "loads again:", (setattr(p, "crashed", None), p.load())[1], flush=True)
rest(1)
n = len(p.events)
p.view.evaluate_javascript("for(;;);", -1, None, None, None, None)
rest(0.5)
t = time.time()
subprocess.run(["xdotool", "search", "--name", "crash.py", "windowactivate", "--sync", "mousemove", "--window", "%1", "100", "100", "click", "1", "key", "a"], capture_output=True)
for what, f in (("a real press and key", lambda: 0), ("asked to load an address", lambda: p.view.load_uri(ORIGIN + "/other.html"))):
    f()
    ok = until(lambda: ("responsive", False) in p.events[n:], 14)
    print(what, "- told as not responding:", ok, round(time.time() - t, 1), "s", p.view.get_is_web_process_responsive(), p.events[n:], flush=True)
print("ping:", p.js("return 1", 5, world="combine.agent"))
