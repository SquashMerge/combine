"""What the reviews of the plan asked and only a run can say. One argument a part: scheme, clipboard, app, bridge, refuse, probe, more, last.
Needs no network: every site is a server of this program on loopback."""
import http.server, subprocess, threading
from lx import *

PART = sys.argv[1]
out = {"version": VERSION, "backend": type(Gdk.Display.get_default()).__name__ if Gdk.Display.get_default() else None}
T, C, S = Gdk.EventType, Gdk.ModifierType.CONTROL_MASK, Gdk.ModifierType.SHIFT_MASK


def show(k, v):
    out[k] = v
    print(k, "=", json.dumps(v)[:3000], flush=True)


def sh(*a, **k):
    return subprocess.run(a, capture_output=True, text=True, **k).stdout


def ev(v, kind, a=0, b=0, **k):
    w, e = v.get_window(), Gdk.Event.new(kind)
    f = {T.MOTION_NOTIFY: e.motion, T.BUTTON_PRESS: e.button, T.BUTTON_RELEASE: e.button, T.KEY_PRESS: e.key, T.KEY_RELEASE: e.key}[kind]
    f.window, f.send_event, f.time = w, True, Gdk.CURRENT_TIME
    seat = Gdk.Display.get_default().get_default_seat()
    if kind in (T.KEY_PRESS, T.KEY_RELEASE):
        e.set_device(seat.get_keyboard())
    else:
        o = w.get_origin()[1:]
        f.x, f.y, f.x_root, f.y_root = a, b, o[0] + a, o[1] + b
        e.set_device(seat.get_pointer())
    for n, x in k.items():
        setattr(f, n, x)
    v.event(e)
    rest(0.05)


def key(v, val, state=0):
    ok, ks = Gdk.Keymap.get_for_display(Gdk.Display.get_default()).get_entries_for_keyval(val)
    for t in (T.KEY_PRESS, T.KEY_RELEASE):
        ev(v, t, keyval=val, hardware_keycode=ks[0].keycode if ok else 0, group=0, state=Gdk.ModifierType(state))
    rest(0.15)


def click(v, a, b, button=1):
    ev(v, T.MOTION_NOTIFY, a, b)
    ev(v, T.BUTTON_PRESS, a, b, button=button)
    ev(v, T.BUTTON_RELEASE, a, b, button=button)
    rest(0.2)


def scheme():
    names = [W.Settings.get_all_features().get(i).get_identifier() for i in range(W.Settings.get_all_features().get_length())]
    show("features by name", [n for n in names if any(w in n.lower() for w in ("dark", "scheme", "appearance", "interfacestyle", "theme"))])
    show("settings by name", [q.name for q in W.Settings.list_properties() + W.WebView.list_properties() if any(w in q.name for w in ("dark", "scheme", "appearance", "theme"))])
    BODY = "<!doctype html><style>#m{color:rgb(1,1,1)}@media(prefers-color-scheme:dark){#m{color:rgb(2,2,2)}}#l{color:light-dark(rgb(1,1,1),rgb(2,2,2))}</style><i id=m></i><i id=l></i><input id=i>"
    a, b = Page({"index.html": BODY}), Page({"index.html": BODY})
    a.load(), b.load()
    ask = "const c=e=>getComputedStyle(e).color;return {media:matchMedia('(prefers-color-scheme: dark)').matches,css:c(m),lightdark:c(l),canvas:getComputedStyle(i).backgroundColor}"
    both = lambda: [a.js(ask), b.js(ask)]
    g = Gtk.Settings.get_default()
    show("at the start", [g.get_property("gtk-application-prefer-dark-theme"), g.get_property("gtk-theme-name"), both()])
    g.set_property("gtk-application-prefer-dark-theme", True); rest(0.5)
    show("the program asks GTK for dark: two pages with contexts of their own", both())
    a.js("const s=new CSSStyleSheet();s.replaceSync(':where(:root){color-scheme:light}');document.adoptedStyleSheets=[s];return 1")
    b.js("const s=new CSSStyleSheet();s.replaceSync(':where(:root){color-scheme:dark}');document.adoptedStyleSheets=[s];return 1")
    show("then a sheet with color-scheme light in one, dark in the other", both())
    g.set_property("gtk-application-prefer-dark-theme", False); rest(0.5)
    show("GTK light again, the sheets stay", both())
    # A user's style sheet, and a sheet for one view that the page can't undo.
    c = Page({"index.html": BODY})
    c.content.add_style_sheet(W.UserStyleSheet.new(":root{color-scheme:dark}", W.UserContentInjectedFrames.ALL_FRAMES, W.UserStyleLevel.USER, None, None))
    c.load()
    show("a user's sheet with color-scheme dark", c.js(ask))


FIELD = """<!doctype html><title>t</title><style>body{margin:0}#t{position:absolute;left:0;top:0;width:300px;height:80px}#b{position:absolute;left:0;top:100px;width:100px;height:40px}</style>
<textarea id=t>secret page text</textarea><button id=b>b</button><script>window.saw=[];
for(const k of ['paste','copy','cut','beforeinput'])addEventListener(k,e=>saw.push([k,e.inputType,e.clipboardData?.getData('text/plain')??e.dataTransfer?.getData('text/plain')??null]),true)</script>"""
# Combine's script in a world of its own, in every frame, before the page's own.
SHIELD = "globalThis.on=true;globalThis.hits=[];for(const k of ['paste','copy','cut','beforeinput'])addEventListener(k,e=>{if(on&&(k!='beforeinput'||/^insertFromPaste|^deleteByCut|^insertFromDrop/.test(e.inputType))){hits.push([k,e.isTrusted]);e.preventDefault();e.stopImmediatePropagation()}},true)"


def clipboard():
    wl = "Wayland" in out["backend"]

    def fill(which, text):
        if wl:
            p = subprocess.Popen(["wl-copy"] + (["-p"] if which == "primary" else []) + [text], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        else:
            p = subprocess.Popen(["xclip", "-selection", which], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True)
            p.stdin.write(text); p.stdin.close()
        rest(0.4)

    def holds(which):
        cmd = ["wl-paste", "-n"] + (["-p"] if which == "primary" else []) if wl else ["xclip", "-o", "-selection", which]
        q = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        until(lambda: q.poll() is not None, 3)
        if q.poll() is None:
            q.kill()
            return "no answer"
        return q.stdout.read()
    p = Page({"index.html": FIELD}, size=(500, 300))
    p.content.add_script(W.UserScript.new_for_world(SHIELD, W.UserContentInjectedFrames.ALL_FRAMES, W.UserScriptInjectionTime.START, "combine.agent", None, None))
    p.load(); rest(0.5)
    K = Gdk
    ways = {
        "Control+v": lambda: key(p.view, K.KEY_v, C), "Control+Shift+v": lambda: key(p.view, K.KEY_V, C | S), "Shift+Insert": lambda: key(p.view, K.KEY_Insert, S),
        "Control+c": lambda: key(p.view, K.KEY_c, C), "Control+Insert": lambda: key(p.view, K.KEY_Insert, C),
        "Control+x": lambda: key(p.view, K.KEY_x, C), "Shift+Delete": lambda: key(p.view, K.KEY_Delete, S),
        "middle click": lambda: click(p.view, 100, 40, 2),
        "click, page calls execCommand paste": lambda: (p.js("b.onclick=()=>{t.focus();window.r=document.execCommand('paste')};return 1"), click(p.view, 50, 120)),
        "click, page calls execCommand copy": lambda: (p.js("b.onclick=()=>{t.focus();t.select();window.r=document.execCommand('copy')};return 1"), click(p.view, 50, 120)),
        "click, page calls readText": lambda: (p.js("b.onclick=()=>{navigator.clipboard.readText().then(x=>window.r=x,e=>window.r=String(e))};return 1"), click(p.view, 50, 120), rest(0.5)),
        "click, page calls writeText": lambda: (p.js("b.onclick=()=>{navigator.clipboard.writeText('written').then(x=>window.r='done',e=>window.r=String(e))};return 1"), click(p.view, 50, 120), rest(0.5)),
        "Control+a (selects)": lambda: key(p.view, K.KEY_a, C),
        "editing command Paste": lambda: (p.view.execute_editing_command("Paste"), rest(0.3)),
    }
    for shield in (False, True):
        for name, way in ways.items():
            p.js("return on=" + ("true" if shield else "false"), world="combine.agent")
            p.js("hits.length=0;return 1", world="combine.agent")
            fill("clipboard", "MARKER"); fill("primary", "MIDDLE")
            p.js("t.value='secret page text';t.focus();t.setSelectionRange(0,6);window.r=null;saw.length=0;return 1"); rest(0.2)
            n = len(p.events)
            way(); rest(0.3)
            r = p.js("return [t.value,saw,r]")
            show(("shield: " if shield else "bare: ") + name, dict(field=r[0], page_heard=r[1], script=r[2], hits=p.js("return hits", world="combine.agent"), clipboard=holds("clipboard"), primary=holds("primary"),
                 asked=[e for e in p.events[n:] if e[0] == "permission"]))
    # A frame the page writes itself: is the shield in it?
    p.js("const f=document.createElement('iframe');document.body.append(f);return 1"); rest(0.5)
    show("the shield in a frame made by script (asked through its paste)", p.js("const w=document.querySelector('iframe').contentWindow;const e=new w.Event('paste',{cancelable:true,bubbles:true});w.dispatchEvent(e);return e.defaultPrevented"))
    # What the user does himself goes on: the shield is off.
    p.js("return on=false", world="combine.agent")
    # An unused key: does it come back to the window, made and real?
    back = []
    p.window.connect("key-press-event", lambda _, e: back.append(("before", Gdk.keyval_name(e.keyval), bool(e.send_event))) or False)
    p.window.connect_after("key-press-event", lambda _, e: back.append(("after", Gdk.keyval_name(e.keyval), bool(e.send_event))) or False)
    for name, js in (("page does nothing", "b.focus();window.onkeydown=null;return 1"), ("page takes it", "window.onkeydown=e=>e.preventDefault();return 1")):
        p.js(js)
        for made in (True, False):
            back.clear()
            if made:
                key(p.view, K.KEY_Escape)
            elif not wl:
                p.window.present(); p.view.grab_focus(); rest(0.3)
                subprocess.run(["xdotool", "key", "Escape"])
            rest(0.5)
            show(f"Escape, {name}, {'made' if made else 'real'}: what the window hears", list(back))


LOG = []


class Server(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        port = self.server.server_address[1]
        LOG.append((port, self.path, self.headers.get("Cookie")))
        if self.path.startswith("/to?"):
            self.send_response(302); self.send_header("Location", urllib.request.unquote(self.path[4:])); self.send_header("Content-Length", "0"); self.end_headers(); return
        if self.path == "/hang":
            time.sleep(20); return
        kind, body = "text/html", f"<!doctype html><title>{port}{self.path}</title><body>{port}{self.path}"
        if self.path == "/sw.js":
            kind, body = "text/javascript", "self.addEventListener('fetch',e=>{if(e.request.url.endsWith('/from-sw'))e.respondWith(new Response('sw'))});self.addEventListener('activate',e=>e.waitUntil(clients.claim()))"
        if self.path == "/file":
            kind, body = "application/octet-stream", "x"
        body = body.encode()
        self.send_response(200); self.send_header("Content-Type", kind); self.send_header("Content-Length", str(len(body)))
        self.send_header("Access-Control-Allow-Origin", "*")
        if self.path == "/file":
            self.send_header("Content-Disposition", "attachment; filename=x.bin")
        self.end_headers(); self.wfile.write(body)
    do_POST = do_GET

    def log_message(self, *a):
        pass


def serve(port):
    class V6(http.server.ThreadingHTTPServer):
        address_family = __import__("socket").AF_INET6
        daemon_threads = True
    for cls, at in ((http.server.ThreadingHTTPServer, "127.0.0.1"), (V6, "::1")):
        s = cls((at, port), Server); s.daemon_threads = True
        threading.Thread(target=s.serve_forever, daemon=True).start()


APP, OTHER = "http://localhost:3000", "http://localhost:4000"
# Only the top document is held to its origin: a rule the engine checks before a request, also for a redirect.
TOP = lambda kind: json.dumps([{"trigger": dict({"url-filter": ".*"}, **kind), "action": {"type": "block"}}, {"trigger": {"url-filter": "^http://localhost:3000/"}, "action": {"type": "ignore-previous-rules"}}])
KINDS = {"top-document": {"resource-type": ["top-document"]}, "document+top-frame": {"resource-type": ["document"], "load-context": ["top-frame"]}}


def app():
    serve(3000), serve(4000)
    got = {k: compile_filter(TOP(v), name=k.replace("+", "")) for k, v in KINDS.items()}
    show("lists that compile", {k: e or "yes" for k, (_, e) in got.items()})
    lists = {"no list": None, **{k: f for k, (f, e) in got.items() if f}}
    ways = {
        "link pressed": "const a=document.createElement('a');a.href='%s/w';a.style='position:fixed;inset:0;display:block';a.textContent='x';document.body.append(a);return 1",
        "location": "setTimeout(()=>location='%s/w');return 1", "location.replace": "setTimeout(()=>location.replace('%s/w'));return 1",
        "redirect of its own address": "setTimeout(()=>location='/to?%s/w');return 1",
        "meta refresh": "document.head.insertAdjacentHTML('beforeend','<meta http-equiv=refresh content=\"0;url=%s/w\">');return 1",
        "form post": "const f=document.createElement('form');f.method='post';f.action='%s/w';document.body.append(f);setTimeout(()=>f.submit());return 1",
        "a frame moves the top": "const f=document.createElement('iframe');f.srcdoc='<script>top.location=\"%s/w\"</'+'script>';document.body.append(f);return 1",
        "a named frame's link to _top": "const f=document.createElement('iframe');f.name='n';f.srcdoc='<a id=a target=_top href=\"%s/w\">x</a><script>a.click()</'+'script>';document.body.append(f);return 1",
        "data: address": "setTimeout(()=>location='data:text/html,hi');return 1",
        "FRAME to the other": "const f=document.createElement('iframe');f.src='%s/w';document.body.append(f);return 1",
        "FRAME redirected to the other": "const f=document.createElement('iframe');f.src='/to?%s/w';document.body.append(f);return 1",
        "FETCH of the other": "return fetch('%s/w').then(r=>r.status,String)",
        "own page": "setTimeout(()=>location='/second');return 1",
    }
    for kind, rule in lists.items():
        for name, js in ways.items():
            p = Page({}, refuse=False, rule=rule)
            seen = []

            def decide(v, d, k):
                if k == W.PolicyDecisionType.RESPONSE:
                    seen.append(("response", d.get_request().get_uri(), "main" if d.is_main_frame_main_resource() else "part"))
                else:
                    a = d.get_navigation_action()
                    seen.append((k.value_nick, a.get_request().get_uri(), "frame name: " + str(a.get_frame_name()), "redirect" if a.is_redirect() else "", a.get_navigation_type().value_nick, "gesture" if a.is_user_gesture() else ""))
                return False
            p.view.connect("decide-policy", decide)
            p.load(APP + "/"); seen.clear(); LOG.clear(); n = len(p.events)
            p.js(js.replace("%s", OTHER)); rest(0.2)
            if name == "link pressed":
                click(p.view, 100, 100)
            rest(0.8)
            show(f"{kind}: {name}", dict(at=p.view.get_uri(), other_heard=[l[1] for l in LOG if l[0] == 4000], policy=seen[:6], load=[e for e in p.events[n:] if e[0] in ("load failed",)]))
            p.close()
    # An ordinary app: what works at http://localhost.
    one = Page({}, refuse=False, store="/tmp/one"); two = Page({}, refuse=False, store="/tmp/two")
    one.load(APP + "/"); two.load(APP + "/")
    show("cookies, storage, worker", one.js("document.cookie='a=1;max-age=9999';localStorage.x=1;const r=await navigator.serviceWorker.register('/sw.js').then(()=>navigator.serviceWorker.ready).then(()=>'ready',String);await new Promise(d=>setTimeout(d,300));return [isSecureContext,document.cookie,localStorage.x,r,await fetch('/from-sw').then(r=>r.text(),String)]"))
    show("the other store at the same address", two.js("return [document.cookie,localStorage.x??null,(await navigator.serviceWorker.getRegistrations()).length]"))
    show("[::1] and 127.0.0.1", [(two.load(u), two.view.get_uri()) for u in ("http://[::1]:3000/", "http://127.0.0.1:3000/")])
    two.load("http://localhost:3999/"); show("nobody there", two.events[-3:])
    n = len(two.events); two.load(APP + "/file", 3); show("a download", two.events[n:])
    # Whose load is it? The program's own, while the page moves by itself.
    trace = []
    q = Page({}, refuse=False)
    q.load(APP + "/")
    q.view.connect("load-changed", lambda v, e: trace.append((e.value_nick, v.get_uri())) and None)
    q.view.connect("load-failed", lambda v, e, u, err: trace.append(("failed", u, f"{err.domain}/{err.code}")) and False)
    q.view.connect("notify::uri", lambda v, _: trace.append(("uri", v.get_uri())))
    for name, do in {
        "load_uri": lambda: q.view.load_uri(APP + "/a"),
        "load_uri twice": lambda: (q.view.load_uri(APP + "/b"), q.view.load_uri(APP + "/c")),
        "the page moves, then load_uri": lambda: (q.js("setTimeout(()=>location='/hang');return 1"), rest(0.3), q.view.load_uri(APP + "/d")),
        "load_uri, then the page moves": lambda: (q.view.load_uri(APP + "/hang"), rest(0.3), q.js("location='/e';return 1", 2)),
        "pushState": lambda: q.js("history.pushState(1,'','/pushed');return 1"),
        "back": lambda: q.view.go_back(), "reload": lambda: q.view.reload(),
        "a # part": lambda: q.view.load_uri(q.view.get_uri() + "#x"),
        "a redirect": lambda: q.view.load_uri(APP + "/to?/f"),
    }.items():
        trace.clear(); do(); rest(1); show("load events: " + name, list(trace))
    # After the view is closed: when is the last connection gone, and the network process?
    r = Page({}, refuse=False, store="/tmp/three")
    r.load(APP + "/")
    r.js("fetch('/hang').catch(()=>0);navigator.sendBeacon('/beacon');return 1"); rest(0.4)
    pids = lambda what: {l.split()[0] for l in sh("ps", "axo", "pid,args").splitlines() if what in l and "ps axo" not in l}
    conns = lambda: [l.split()[-1] for l in sh("ss", "-Htnp", "state", "established", "( dport = :3000 )").splitlines()]
    nets = pids("WebKitNetworkProcess")
    before = conns()
    for x in (one, two, q):
        x.close()
    rest(0.5); show("connections before", [len(before), len(conns()), len(nets)])
    import weakref, gc
    gone = []
    r.context.weak_ref(lambda *_: gone.append("context")); r.view.weak_ref(lambda *_: gone.append("view"))
    r.context.get_website_data_manager().weak_ref(lambda *_: gone.append("data"))
    t = time.time(); r.window.destroy(); ctx = r.context
    until(lambda: not conns(), 6)
    show("the view destroyed, its context kept: connections gone after, network processes", [round(time.time() - t, 2), conns(), len(pids("WebKitNetworkProcess")), gone])
    t = time.time(); r.__dict__.clear(); del ctx, r; gc.collect()
    until(lambda: not conns(), 6)
    show("the context let go: connections gone after, network processes", [round(time.time() - t, 2), conns(), len(pids("WebKitNetworkProcess")), gone])


# The page's side is a plain script; Combine's side is in a world of its own and in the main document only.
BRIDGE = """(()=>{const say=webkit.messageHandlers.ask,MAX=1000001,slice=String.prototype.slice;
addEventListener('combine-ask',async e=>{const d=e.detail;if(typeof d!=='string'){globalThis.odd=(globalThis.odd??0)+1;return}
if(d.length>MAX+20){dispatchEvent(new CustomEvent('combine-told',{detail:d.slice(0,20)+'!too_large'}));return}
let a;try{a=await say.postMessage(d)}catch{a=d.slice(0,20)+'!ended'}dispatchEvent(new CustomEvent('combine-told',{detail:a}))})})()"""
SHIM = """(()=>{const open=new Map();let n=0;const D=dispatchEvent.bind(window),E=CustomEvent;addEventListener('combine-told',e=>{e.stopImmediatePropagation();const i=e.detail.slice(0,20);open.get(i)?.(e.detail.slice(20));open.delete(i)},true);
window.combine=Object.freeze({ask:t=>new Promise(d=>{const i=String(++n).padStart(20,'0');open.set(i,d);D(new E('combine-ask',{detail:i+t}))})})})()"""


def bridge():
    got = []

    def asked(_, value, reply):
        t = value.to_string(); got.append((len(t), t[20:50]))
        w = 400 if "late" in t else 0
        GLib.timeout_add(w, lambda: reply.return_value(value.new_string(value.get_context(), t[:20] + "answer to " + t[20:40])) and False)
        return True
    p = Page({"index.html": "<!doctype html><script>window.early=typeof combine</script>x", "w.js": "postMessage([typeof webkit,typeof combine])"}, csp=policy([]))
    p.content.connect("script-message-with-reply-received::ask", asked)
    show("registered", p.content.register_script_message_handler_with_reply("ask", "combine.bridge"))
    top, start = W.UserContentInjectedFrames.TOP_FRAME, W.UserScriptInjectionTime.START
    p.content.add_script(W.UserScript.new_for_world(BRIDGE, top, start, "combine.bridge", None, None))
    p.content.add_script(W.UserScript.new(SHIM, top, start, None, None))
    p.load()
    show("there before the page's script", p.js("return early"))
    show("three at once, one late", p.js("return Promise.all([combine.ask('one'),combine.ask('late'),combine.ask('ü🙂')])"))
    show("the page has a handler to call", p.js("return [typeof webkit?.messageHandlers?.ask,typeof window.webkit]"))
    got.clear()
    show("1,000,000 and 3,000,000 characters", [p.js("return (await combine.ask('x'.repeat(1e6)))"), p.js("return (await combine.ask('x'.repeat(3e6)))"), "heard", [g[0] for g in got]])
    got.clear()
    p.js("for(const d of [{a:1},{toString:()=>'x'.repeat(9)},['x'],null,7,new String('x')])dispatchEvent(new CustomEvent('combine-ask',{detail:d}));dispatchEvent(new Event('combine-ask'));return 1"); rest(0.3)
    show("the page sends odd things itself: heard, turned away", [got[:], p.js("return globalThis.odd", world="combine.bridge")])
    p.js("dispatchEvent(new CustomEvent('combine-ask',{detail:'0'.repeat(20)+'by hand'}));return 1"); rest(0.3)
    show("the page sends a proper one by hand (as it may)", got[-1:])
    show("frames: own shim, own bridge, the top's through parent", p.js("const f=document.createElement('iframe');document.body.append(f);const w=f.contentWindow;const n=await new Promise(d=>{let r='nobody answers';w.addEventListener('combine-told',()=>r='answered');w.dispatchEvent(new w.CustomEvent('combine-ask',{detail:'0'.repeat(20)+'frame'}));setTimeout(()=>d(r),500)});return [typeof w.combine,typeof w.webkit?.messageHandlers?.ask,n,await w.parent.combine.ask('through parent')]"))
    show("a worker", p.js("return new Promise(d=>{const k=new Worker('w.js');k.onmessage=e=>d(e.data);k.onerror=e=>d(String(e.message))})"))
    p.js("Array.prototype.map=()=>0;String.prototype.slice=()=>'spoiled';window.CustomEvent=null;window.dispatchEvent=null;JSON.stringify=null;return 1")
    got.clear(); p.js("combine.ask('after spoiling');return 1"); rest(0.3)
    show("the page spoils its built-ins; heard", got[:])
    got.clear(); p.js("combine.ask('late one');return 1"); p.load(); rest(0.7)
    show("a new document while an answer is under way: errors, still works", [got[:], p.js("return combine.ask('again')")])
    p.js("combine.ask('late two');return 1"); p.close(); rest(0.7)
    show("the view closed while an answer is under way", "the program lives")


def refuse():
    html = "<!doctype html><style>input{position:absolute;left:0;width:200px;height:40px}</style>" + "".join(f"<input id={k} type={k} style='top:{50 * i}px'>" for i, k in enumerate(("color", "date", "file", "time"))) + "<div id=d style='position:absolute;left:0;top:220px;width:300px;height:100px'>drop</div><script>window.saw=[];for(const k of ['dragenter','dragover','drop','click'])addEventListener(k,e=>{if(k!='click')e.preventDefault();if(k!='dragover')saw.push([k,e.dataTransfer?[...e.dataTransfer.types]:0,e.dataTransfer?.files.length])})</script>"
    for unset in (False, True):
        p = Page({"index.html": html}, size=(400, 350)); p.load(); p.window.move(0, 0)
        if unset:
            p.view.drag_dest_unset()
        else:
            for i, k in enumerate(("color", "date", "file", "time")):
                for made in (True, False):
                    n = len(p.events); tops = {id(w) for w in Gtk.Window.list_toplevels() if w.is_visible()}
                    if made:
                        click(p.view, 50, 50 * i + 20)
                    else:
                        x, y = p.window.get_window().get_origin()[1:]
                        subprocess.run(["xdotool", "mousemove", str(x + 50), str(y + 50 * i + 20), "click", "1"]); rest(0.3)
                    rest(0.5)
                    show(f"press on {k}, {'made' if made else 'real'}", [p.events[n:], "new windows", len({id(w) for w in Gtk.Window.list_toplevels() if w.is_visible()} - tops)])
                    subprocess.run(["xdotool", "key", "Escape"]); rest(0.2)
        open("/tmp/dropped.txt", "w").write("file text")
        src = subprocess.Popen([sys.executable, "-c", """
import gi
gi.require_version('Gtk','3.0')
from gi.repository import Gtk,Gdk
w=Gtk.Window(default_width=100,default_height=100);b=Gtk.EventBox();w.add(b)
b.drag_source_set(Gdk.ModifierType.BUTTON1_MASK,[],Gdk.DragAction.COPY);b.drag_source_add_uri_targets()
b.connect('drag-data-get',lambda _,c,d,i,t:d.set_uris(['file:///tmp/dropped.txt']))
w.show_all();w.move(600,400);Gtk.main()"""])
        rest(1.5)
        at = sh("xdotool", "search", "--pid", str(src.pid), "--onlyvisible").split()
        g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", at[-1]).splitlines() if "=" in l) if at else {}
        sx, sy = int(g.get("X", 600)) + 50, int(g.get("Y", 400)) + 50
        x, y = p.window.get_window().get_origin()[1:]
        for a in (["mousemove", sx, sy], ["mousedown", 1], ["mousemove", sx - 20, sy - 10], ["mousemove", sx - 60, sy - 40], ["mousemove", x + 60, y + 250], ["mousemove", x + 70, y + 260], ["mousemove", x + 72, y + 262], ["mouseup", 1]):
            subprocess.run(["xdotool", *map(str, a)]); rest(0.3)
        rest(0.7)
        show("a file dropped on the page" + (", drag_dest_unset" if unset else ""), [p.js("return saw.filter(s=>s[0]!='click')"), p.view.get_uri(), at])
        src.kill(); p.close()


def probe():
    """The real launch, in a program of its own that may die; the page then opens without."""
    if len(sys.argv) > 2:
        p = Page({"index.html": "<title>t</title>"}, sandbox=True)
        sys.exit(0 if p.load(secs=5) else 3)
    t = time.time()
    r = subprocess.run([sys.executable, __file__, "probe", "child"], capture_output=True, text=True, timeout=20)
    show("the launch in a program of its own", [r.returncode, round(time.time() - t, 1), r.stderr[-300:]])
    p = Page({"index.html": "<title>t</title>"}, sandbox=r.returncode == 0)
    show("the page then", [p.load(), "sandbox" if r.returncode == 0 else "without"])


def more():
    """Second round: what is left after a refused way out, the end of a page, selections, dragging, pickers by a real mouse."""
    serve(3000), serve(4000)
    f, _ = compile_filter(TOP(KINDS["top-document"]), name="top")
    for handled in (False, True):
        p = Page({}, refuse=False, rule=f)
        if handled:
            p.view.connect("load-failed", lambda *_: True)   # after lx.py's, which says no
        p.load(APP + "/")
        p.js("window.kept=1;setTimeout(()=>location='" + OTHER + "/w');return 1"); rest(1)
        show("after a refused way out" + (", load-failed answered" if handled else ""), [p.js("return [typeof kept,document.title,location.href,document.body.innerText.slice(0,60)]"), p.view.get_uri()])
        p.js("setTimeout(()=>location='/third');return 1"); rest(0.7)
        show("and then its own next page", p.view.get_uri())
        p.close()
    show("blob: as the top address", [(q := Page({}, refuse=False, rule=f)).load(APP + "/"), q.js("setTimeout(()=>location=URL.createObjectURL(new Blob(['<title>b</title>'],{type:'text/html'})));return 1"), rest(1), q.view.get_uri(), q.view.get_title(), q.events[-3:]])
    # --- a page's end, without lx.py's Page, which holds on to its context
    conns = lambda pid: [l for l in sh("ss", "-Htnp", "state", "established", "( dport = :3000 )").splitlines() if f"pid={pid}," in l]
    kids = lambda what: {l.split()[0] for l in sh("ps", "axo", "pid,args").splitlines() if what in l and "ps axo" not in l}
    for how in ("view destroyed, context let go", "about:blank first", "network process ended by us"):
        before = kids("WebKitNetworkProcess")
        ctx = W.WebContext(website_data_manager=W.WebsiteDataManager(base_data_directory="/tmp/four", base_cache_directory="/tmp/four"))
        v = W.WebView(web_context=ctx); w = Gtk.Window(default_width=300, default_height=200); w.add(v); w.show_all()
        v.load_uri(APP + "/"); until(lambda: v.get_title() == "3000/", 5)
        v.evaluate_javascript("fetch('/hang').catch(()=>0);setInterval(()=>fetch('/tick'),20)", -1, None, None, None, None); rest(0.8)
        pid = (kids("WebKitNetworkProcess") - before).pop()
        n = len(conns(pid)); gone = []
        ctx.weak_ref(lambda *_: gone.append("context"))
        t = time.time()
        if how.startswith("about"):
            v.stop_loading(); v.load_uri("about:blank"); until(lambda: v.get_uri() == "about:blank" and not v.is_loading(), 3)
        w.destroy()
        del v, w, ctx
        if how.startswith("network"):
            import signal
            os.kill(int(pid), signal.SIGKILL)
        LOG.clear()
        ok = until(lambda: not conns(pid), 8)
        t1 = round(time.time() - t, 2); until(lambda: pid not in kids("WebKitNetworkProcess"), 3)
        show("end of a page: " + how, dict(connections=n, none_after=t1 if ok else "over 8 s", process_gone=pid not in kids("WebKitNetworkProcess"), after=round(time.time() - t, 2), context=gone, last_tick=len(LOG)))
    # --- does a page's selection become the X selection, also without the keyboard?
    def fill():
        q = subprocess.Popen(["xclip", "-selection", "primary"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True); q.stdin.write("MIDDLE"); q.stdin.close(); rest(0.4)

    def holds():
        q = subprocess.Popen(["xclip", "-o", "-selection", "primary"], stdout=subprocess.PIPE, text=True); until(lambda: q.poll() is not None, 3)
        return q.stdout.read() if q.poll() is not None else q.kill()
    box = Gtk.Box(); entry = Gtk.Entry(); win = Gtk.Window(default_width=500, default_height=300); win.add(box); box.add(entry); win.show_all()
    p = Page({"index.html": FIELD}, container=lambda v: (box.pack_end(v, True, True, 0), v.show())); p.load(); entry.grab_focus(); rest(0.5)
    fill(); p.js("t.focus();t.select();return 1"); rest(0.5); show("a script selects; the keyboard is elsewhere: X selection", holds())
    fill(); key(p.view, Gdk.KEY_a, C); rest(0.4); show("a made Control+a; the keyboard is elsewhere: X selection", holds())
    off = Gtk.OffscreenWindow(); c = Page({"index.html": FIELD}, container=lambda v: (off.add(v), v.set_size_request(400, 300))); off.show_all(); c.load(); rest(0.5)
    fill(); c.js("t.focus();t.select();return 1"); rest(0.4); a = holds(); fill(); key(c.view, Gdk.KEY_a, C); rest(0.4); show("the same in the off-screen copy: script, key", [a, holds()])
    # --- the asynchronous clipboard as a switch on an open page
    names = [W.Settings.get_all_features().get(i).get_identifier() for i in range(W.Settings.get_all_features().get_length())]
    show("switches named clipboard or DOM paste", [n for n in names if "lipboard" in n or "Paste" in n])
    WRITE = "b.onclick=()=>{try{navigator.clipboard.writeText('written').then(()=>window.r='done',e=>window.r=String(e))}catch(e){window.r='threw '+e}};window.r=null;return 1"
    p.js("window.held=navigator.clipboard;return 1")
    for on in (True, False, True):
        state = p.switch("AsyncClipboardAPIEnabled", on) if "AsyncClipboardAPIEnabled" in names else p.switch("AsyncClipboardAPI", on)
        p.js(WRITE); click(p.view, 50, 120); rest(0.4); a = p.js("return r")
        p.js(WRITE.replace("navigator.clipboard", "held")); click(p.view, 50, 120); rest(0.4)
        show(f"switch {on} on an open page: writeText at a click, by an object it kept", [state, a, p.js("return r")])
    win.destroy()
    # --- pickers by a real mouse, each in a new page; dragging inside a page with file drops off
    def at(q, x, y):
        a, b = q.window.get_window().get_origin()[1:]
        return a + x, b + y
    for k in ("color", "date", "time"):
        q = Page({"index.html": f"<!doctype html><input type={k} style='position:absolute;left:0;top:0;width:200px;height:60px'>"}, size=(300, 200)); q.load(); rest(0.6)
        x, y = at(q, 40, 30); n = len(q.events)
        subprocess.run(["xdotool", "mousemove", str(x), str(y), "click", "1"]); rest(0.8)
        show(f"a real press on {k}", [q.events[n:], q.js("return document.activeElement.type??null"), len([w for w in Gtk.Window.list_toplevels() if w.is_visible()])]); q.close()
    DRAG = "<!doctype html><style>div{position:absolute;left:0;width:200px;height:60px}</style><div id=a draggable=true style='top:0;background:#ccc'>drag</div><div id=z style='top:120px;background:#eee'>here</div><script>window.saw=[];a.ondragstart=e=>e.dataTransfer.setData('text/plain','inside');z.ondragover=e=>e.preventDefault();z.ondrop=e=>{e.preventDefault();saw.push(e.dataTransfer.getData('text/plain'))}</script>"
    for how in ("as it is", "drop target off", "off, and on while the drag is the page's own"):
        q = Page({"index.html": DRAG}, size=(300, 220))
        if how != "as it is":
            q.view.drag_dest_unset()
        if how.startswith("off"):
            q.view.connect("drag-begin", lambda v, _: v.drag_dest_set(0, [], Gdk.DragAction.COPY | Gdk.DragAction.MOVE | Gdk.DragAction.LINK))
            q.view.connect("drag-end", lambda v, _: v.drag_dest_unset())
        q.load(); rest(0.6)
        x, y = at(q, 40, 30)
        for a in (["mousemove", x, y], ["mousedown", 1], ["mousemove", x + 5, y + 5], ["mousemove", x + 10, y + 30], ["mousemove", x + 12, y + 110], ["mousemove", x + 12, y + 115], ["mouseup", 1]):
            subprocess.run(["xdotool", *map(str, a)]); rest(0.25)
        rest(0.5); show("dragging inside a page, " + how, q.js("return saw")); q.close()


def last():
    """Third round: file drops off without losing the drags inside a page; a copy without the asynchronous clipboard; a second wall for blob:."""
    DRAG = "<!doctype html><style>div{position:absolute;left:0;width:200px;height:60px}</style><div id=a draggable=true style='top:0;background:#ccc'>drag</div><div id=z style='top:120px;height:90px;background:#eee'>here</div><script>window.saw=[];a.ondragstart=e=>e.dataTransfer.setData('text/plain','inside');z.ondragover=e=>e.preventDefault();z.ondrop=e=>{e.preventDefault();saw.push([e.dataTransfer.getData('text/plain'),[...e.dataTransfer.types],e.dataTransfer.files.length])}</script>"
    open("/tmp/dropped.txt", "w").write("file text")
    src = subprocess.Popen([sys.executable, "-c", """
import gi
gi.require_version('Gtk','3.0')
from gi.repository import Gtk,Gdk
w=Gtk.Window(default_width=100,default_height=100);b=Gtk.EventBox();w.add(b)
b.drag_source_set(Gdk.ModifierType.BUTTON1_MASK,[],Gdk.DragAction.COPY);b.drag_source_add_uri_targets()
b.connect('drag-data-get',lambda _,c,d,i,t:d.set_uris(['file:///tmp/dropped.txt']))
w.show_all();w.move(600,400);Gtk.main()"""])
    rest(1.5)
    at = sh("xdotool", "search", "--pid", str(src.pid), "--onlyvisible").split()
    g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", at[-1]).splitlines() if "=" in l)
    sx, sy = int(g["X"]) + 50, int(g["Y"]) + 50

    def drag(steps):
        for a in steps:
            subprocess.run(["xdotool", *map(str, a)]); rest(0.25)
        rest(0.6)
    for how in ("as it is", "the engine's own target list put back for the page's own drags", "a list without addresses"):
        q = Page({"index.html": DRAG}, size=(300, 220))
        mine = q.view.drag_dest_get_target_list()
        show("targets", mine and "a list")
        if how.startswith("the"):
            q.view.drag_dest_unset()

            def on(v, _):
                v.drag_dest_set(0, [], Gdk.DragAction.COPY | Gdk.DragAction.MOVE | Gdk.DragAction.LINK); v.drag_dest_set_target_list(mine)
            q.view.connect("drag-begin", on); q.view.connect("drag-end", lambda v, _: v.drag_dest_unset())
        if how.startswith("a list"):
            q.view.drag_dest_set_target_list(Gtk.TargetList.new([Gtk.TargetEntry.new("text/plain;charset=utf-8", 0, 0), Gtk.TargetEntry.new("UTF8_STRING", 0, 0)]))
        q.load(); rest(0.6)
        a, b = q.window.get_window().get_origin()[1:]
        x, y = a + 40, b + 30
        r = []
        for round_ in (1, 2):
            q.js("saw.length=0;return 1")
            drag((["mousemove", x, y], ["mousedown", 1], ["mousemove", x + 5, y + 5], ["mousemove", x + 10, y + 30], ["mousemove", x + 12, y + 110], ["mousemove", x + 12, y + 118], ["mousemove", x + 14, y + 120], ["mouseup", 1])); r.append(q.js("return saw"))
        q.js("saw.length=0;return 1")
        drag((["mousemove", sx, sy], ["mousedown", 1], ["mousemove", sx - 20, sy - 10], ["mousemove", sx - 60, sy - 40], ["mousemove", x + 12, y + 110], ["mousemove", x + 14, y + 118], ["mousemove", x + 16, y + 120], ["mouseup", 1]))
        show("drags: " + how, dict(inside_twice=r, file=q.js("return saw"), at=q.view.get_uri())); q.close()
    src.kill()
    c = Page({"index.html": FIELD}, off=("AsyncClipboardAPI",)); c.load()
    show("the switch off before the page loads", c.js("return [typeof navigator.clipboard,typeof Clipboard,typeof ClipboardItem]")); c.close()
    serve(3000)
    f, _ = compile_filter(TOP(KINDS["top-document"]), name="top")
    for second in (False, True):
        q = Page({}, refuse=False, rule=f)
        q.view.connect("load-failed", lambda *_: True)
        if second:
            def decide(v, d, k):
                if k == W.PolicyDecisionType.RESPONSE and d.is_main_frame_main_resource() and not d.get_request().get_uri().startswith(APP + "/"):
                    d.ignore(); return True
                return False
            q.view.connect("decide-policy", decide)
        q.load(APP + "/"); q.js("setTimeout(()=>location=URL.createObjectURL(new Blob(['<title>b</title>hi'],{type:'text/html'})));return 1"); rest(1)
        show("blob: as the top" + (", refused at its answer" if second else ""), [q.view.get_uri(), q.js("return [document.title,document.body.innerText]")]); q.close()


globals()[PART]()
if not (PART == "probe" and len(sys.argv) > 2):
    os.makedirs("/spike/results", exist_ok=True)
    json.dump(out, open(f"/spike/results/follow-{PART}-{VERSION}-{out['backend']}.json", "w"), indent=1, ensure_ascii=False)
