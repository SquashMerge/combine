"""Point 2: pages beside Tauri's own view in one real Tauri window (view/), on X11 or, through wl.sh, on Wayland.
The program is told what to do by lines; what is seen comes from pictures of the screen and a real mouse and keyboard."""
import json, os, queue, re, subprocess, sys, threading, time

WL = "WAYLAND_DISPLAY" in os.environ
SITES = ["api.allowed.example"]
out = {}


def show(k, v):
    out[k] = v
    print(k, "=", json.dumps(v)[:1500], flush=True)


class App:
    def __init__(self, program="/rust/target/debug/view-trial", **env):
        self.p = subprocess.Popen([program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open("/tmp/view.err", "w"), text=True, env=dict(os.environ, **env))
        self.q, self.events = queue.Queue(), []
        threading.Thread(target=lambda: [self.q.put(l) for l in self.p.stdout] and None or self.q.put(None), daemon=True).start()
        self.wait(lambda m: m.get("event") == "ready", 20)

    def wait(self, want, secs=8):
        end = time.time() + secs
        while time.time() < end:
            try:
                l = self.q.get(timeout=max(0.01, end - time.time()))
            except queue.Empty:
                break
            if l is None:
                return {"error": "the program ended", "err": open("/tmp/view.err").read()[-400:]}
            if not l.startswith("{"):
                continue
            m = json.loads(l)
            if want(m):
                return m
            self.events.append(m)
        return {"error": "no answer"}

    def do(self, op, **k):
        self.p.stdin.write(json.dumps(dict(k, do=op)) + "\n")
        self.p.stdin.flush()
        return self.wait(lambda m: m.get("done") == op, k.get("secs", 8))

    def js(self, id, body, **k):
        r = self.do("js", id=id, body=body, **k)
        return r.get("value") if "error" not in r else "ERROR " + r["error"]


def sh(*a):
    return subprocess.run([str(x) for x in a], capture_output=True, text=True).stdout


def origin():
    """Where the window's content is on the screen."""
    if WL:
        def leaf(n):
            return [n] if n.get("pid") == a.p.pid else [m for k in n.get("nodes", []) + n.get("floating_nodes", []) for m in leaf(k)]
        n = leaf(json.loads(sh("swaymsg", "-t", "get_tree")))[0]
        return n["rect"]["x"] + n["window_rect"]["x"] + n["geometry"]["x"], n["rect"]["y"] + n["window_rect"]["y"] + n["geometry"]["y"]
    g = sh("xwininfo", "-name", "View trial")
    return tuple(int(re.search(rf"Absolute upper-left {c}:\s+(-?\d+)", g).group(1)) for c in "XY")


def screen(*at):
    if WL:
        sh("grim", "/tmp/s.png")
    else:
        sh("import", "-window", "root", "/tmp/s.png")
    r = []
    for x, y in at:
        r.append("#" + subprocess.run(["convert", "/tmp/s.png", "-crop", f"1x1+{OX + x}+{OY + y}", "-depth", "8", "rgb:-"], capture_output=True).stdout[:3].hex())
    return r


def press(x, y):
    dx = dy = 0
    if WL:   # the compositor's own window on the X screen
        dx, dy = map(int, re.search(r"wlroots.*?\+(-?\d+)\+(-?\d+)\n", sh("xwininfo", "-root", "-tree")).groups())
    sh("xdotool", "mousemove", OX + x + dx, OY + y + dy, "click", 1)
    time.sleep(0.4)


def typed(t):
    sh("xdotool", "type", "--delay", 40, t)
    time.sleep(0.4)


html = lambda c, more="": f"<!doctype html><title>{c}</title><style>body{{margin:0;background:{c}}}</style><input id=i style='position:absolute;left:20px;top:20px'><script>window.log=[];for(const k of ['mousedown','keydown'])addEventListener(k,e=>log.push([k,e.isTrusted]),true);{more}</script>"
policy = "default-src 'none'; script-src combine-page://k555 'unsafe-inline' 'unsafe-eval' https://api.allowed.example; style-src 'unsafe-inline'; connect-src combine-page://k555 https://api.allowed.example"
no = lambda f: {"trigger": {"url-filter": f}, "action": {"type": "block"}}
yes = lambda f: {"trigger": {"url-filter": f}, "action": {"type": "ignore-previous-rules"}}
rules = json.dumps([no(".*"), yes("^combine-page://k555/"), yes("^data:"), yes("^blob:"), yes("^about:"), yes("^https://api\\.allowed\\.example/")])
held = dict(csp=policy, rules=rules, sandbox="sandbox" in sys.argv)

a = App()
show("first events", a.events)
time.sleep(1.5)
OX, OY = origin()
show("window at", [OX, OY])
time.sleep(1)
show("the app's page alone; seen through its hole", screen((100, 400), (500, 300)))
show("open", a.do("open", id="one", rect=[300, 100, 500, 400], html=html("#22aa66"), **held))
show("loaded", a.wait(lambda m: m.get("event") == "loaded"))
time.sleep(0.5)
show("views", a.do("state"))
IN, EDGE_OUT = (500, 300), (298, 300)
show("page on top: in it, its corners' own pixels, one pixel outside each side", screen(IN, (300, 100), (799, 499), (299, 300), (800, 300), (500, 99), (500, 500)))

# It can't reach the app's page.
ESCAPE = """const r={tauri:typeof window.__TAURI__,internals:typeof window.__TAURI_INTERNALS__,ipc:typeof window.ipc,handlers:typeof window.webkit?.messageHandlers?.ipc};
const t=(u,o)=>fetch(u,o).then(r=>r.status,String);
r.scheme=await t('ipc://localhost/secret',{method:'POST',body:'{}'});r.http=await t('http://ipc.localhost/secret',{method:'POST',body:'{}'});r.app=await t('tauri://localhost/index.html');r.opener=String(window.opener);r.parent=parent===window;
try{webkit.messageHandlers.ipc.postMessage('{"cmd":"secret","callback":1,"error":2,"payload":{}}')}catch(e){r.post=String(e)}return r"""
show("the page tries the app's command", a.js("one", ESCAPE))
show("the app's page calls it", a.js("app", "return await window.__TAURI__.core.invoke('secret')"))
show("without policy and filter", (a.do("open", id="bare", rect=[0, 500, 100, 100], html=html("#aa0000")), a.wait(lambda m: m.get("event") == "loaded"), a.js("bare", ESCAPE))[-1])
a.do("close", id="bare")
show("calls that came", [e for e in a.events if e.get("event") == "SECRET CALLED"])

# Placing, sizing, order.
a.do("place", id="one", rect=[350, 150, 300, 200]); time.sleep(0.4)
show("moved and smaller: in it, where it was", screen((360, 160), (640, 340), (310, 110), (700, 450)))
show("views then", a.do("state")["views"]["one"])
show("its own size", a.js("one", "return [innerWidth,innerHeight,visualViewport.width]"))
a.do("place", id="one", rect=[300, 100, 500, 400], under=True); time.sleep(0.4)
a.js("app", "menu.style.display='block';return 1"); time.sleep(0.4)
show("under, the app's menu over it: page, menu, canvas", screen((350, 150), (450, 250), (100, 400)))
press(450, 250); press(320, 480)
show("presses on the menu and in the hole went to", dict(app=a.js("app", "return log.length"), page=a.js("one", "return log.length")))
a.js("app", "menu.style.display='none';return 1")
a.do("place", id="one", rect=[300, 100, 500, 400]); time.sleep(0.4)
press(450, 250)
show("on top again, a press there went to", dict(app=a.js("app", "return log.length"), page=a.js("one", "return log.length")))
t = []
for i in range(20):
    b = time.time(); a.do("place", id="one", rect=[300 + i, 100, 500, 400 - i], under=i % 2 == 1); t.append(round((time.time() - b) * 1000, 1))
show("20 moves with order changes, ms each", [min(t), max(t)])
a.do("place", id="one", rect=[300, 100, 500, 400])

# The keyboard.
press(100, 32); typed("app")
show("typed in the app's field", a.js("app", "return t.value"))
a.js("one", "setInterval(()=>i.focus(),50);return 1")
a.do("open", id="two", rect=[0, 500, 200, 100], html=html("#aa2266", "setInterval(()=>i.focus(),50)"), **held); a.wait(lambda m: m.get("event") == "loaded")
typed("more")
show("pages call focus(), a page opens: typed", dict(app=a.js("app", "return t.value"), one=a.js("one", "return i.value"), two=a.js("two", "return i.value")))
press(330, 130); typed("page")
show("pressed the page, typed", dict(app=a.js("app", "return t.value"), one=a.js("one", "return i.value")))
a.do("focus", id="app"); time.sleep(0.2); typed("x")
show("the app takes the keyboard back", dict(app=a.js("app", "return t.value"), one=a.js("one", "return i.value")))

# Two pages, hiding, the window's size.
show("two pages", screen((100, 550), IN))
a.do("show", id="two", visible=False); time.sleep(0.3)
show("one hidden", [screen((100, 550)), a.js("two", "return document.visibilityState")])
a.do("show", id="two", visible=True)
over = {}
for side, r, at in (("left", [-50, 500, 200, 100], (100, 510)), ("right", [900, 500, 200, 100], (950, 510)), ("bottom", [0, 650, 200, 100], (100, 670)), ("top", [0, -50, 200, 100], (100, 30)), ("bottom, cut to the window", [0, 650, 200, 50], (100, 660))):
    a.do("place", id="two", rect=r); time.sleep(0.6); over[side] = screen(at)[0]
show("half outside the window; the page is #aa2266", over)
a.do("place", id="two", rect=[0, 500, 200, 100])
a.do("resize", rect=[0, 0, 700, 500]); time.sleep(0.8)
s = a.do("state")
show("window made smaller than the pages ask for", [s["window"], s["views"]["app"], s["views"]["one"], a.js("app", "return [innerWidth,innerHeight]")])
a.do("resize", rect=[0, 0, 1000, 700]); time.sleep(0.8)
show("and back", [a.do("state")["window"], a.js("app", "return [innerWidth,innerHeight]"), a.js("one", "return innerWidth")])
show("picture of a page under the app's", (a.do("place", id="one", rect=[300, 100, 500, 400], under=True), a.do("picture", id="one", path="/tmp/one.png"))[-1])
a.do("close", id="one"); time.sleep(0.4)
show("closed: the hole", screen(IN))
show("allowed site, unnamed site", a.js("two", "return [await fetch('https://api.allowed.example/').then(r=>r.status,String),await fetch('https://no.out.example/').then(r=>r.status,String)]"))
a.p.stdin.write('{"do":"quit"}\n'); a.p.stdin.flush()
json.dump(out, open("/spike/results/view-%s.json" % ("wayland" if WL else "x11"), "w"), indent=1)
