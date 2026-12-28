"""WebKit's own sandbox for the page's processes (bubblewrap): off by default in this library; can we ask for it,
for pages only, and what is seen when the system doesn't allow it? One argument: the folder the app would be in."""
import subprocess
from lx import *


def look():
    """Each web process: whether it has a mount space of its own, and what it sees of the home folder."""
    r = []
    for l in subprocess.run(["ps", "axo", "pid,user,args"], capture_output=True, text=True).stdout.splitlines():
        if "WebKitWebProcess" in l and "bwrap" not in l:
            pid = l.split()[0]
            try:
                own = os.readlink(f"/proc/{pid}/ns/mnt") != os.readlink("/proc/self/ns/mnt")
                try:
                    home = sorted(os.listdir(f"/proc/{pid}/root/home/trial"))
                except OSError as e:
                    home = e.strerror
                net = os.readlink(f"/proc/{pid}/ns/net") != os.readlink("/proc/self/ns/net")
                r.append(dict(own_files=own, home=home, own_network=net))
            except OSError as e:
                r.append(e.strerror)
    return r


open("/home/trial/secret.txt", "w").write("x")
app = Page({"index.html": "the app"})
print("the app's page, no sandbox:", app.load(), look(), flush=True)
f, _ = compile_filter(rules(SITES))
t = time.time()
p = Page({"index.html": "<title>t</title>page"}, csp=policy(SITES), rule=f, sandbox=True, off=SWITCHES)
ok = p.load(secs=8)
print("a page with it:", ok, round(time.time() - t, 1), "s", p.events, look(), flush=True)
if ok:
    print("works in it:", p.js("return [await fetch('https://api.allowed.example/').then(r=>r.status), await fetch('https://no.out.example/').then(r=>r.status,String), localStorage.length]"), "app beside it:", app.js("return 1"))
print("spare time, no page: start of a page without:", end=" ")
t = time.time(); q = Page({"index.html": "x"}); q.load(); print(round(time.time() - t, 2), "s")
