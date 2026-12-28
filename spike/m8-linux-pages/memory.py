"""What each page with a store of its own costs in processes and memory (PSS)."""
import subprocess
from lx import *


def look():
    n, kb = {}, 0
    for l in subprocess.run(["ps", "axo", "pid,ppid,args"], capture_output=True, text=True).stdout.splitlines():
        f = l.split()
        if f[1] == str(os.getpid()) and "/WebKit" in l:
            k = f[2].rsplit("/", 1)[1]
            n[k] = n.get(k, 0) + 1
            kb += int(re.search(r"^Pss:\s+(\d+)", open(f"/proc/{f[0]}/smaps_rollup").read(), re.M).group(1))
    return n, kb // 1024


import re
pages = []
for i in range(5):
    p = Page({"index.html": "<body>page"}, store=f"/tmp/mem-{i}", off=SWITCHES); p.load(); pages.append(p); rest(1)
    print(i + 1, "pages:", *look(), "MB", flush=True)
