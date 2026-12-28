"""Points 5 and 6: pictures, made-up input, a covered copy, the keyboard, crash and hang.
One window like Combine's: an overlay with the app's own view (transparent, with a hole) and pages.
Real input comes from xdotool, through the X server, as a mouse's and keyboard's would."""
import subprocess
from rules import *

out = {"version": VERSION, "backend": type(Gdk.Display.get_default()).__name__}


def show(k, v):
    out[k] = v
    print(k, "=", json.dumps(v)[:1500], flush=True)


WL = "Wayland" in out["backend"]


if WL:   # the compositor's own window on the X screen
    SX, SY = map(int, re.search(r"wlroots.*?\+(-?\d+)\+(-?\d+)\n", subprocess.run(["xwininfo", "-root", "-tree"], capture_output=True, text=True).stdout).groups())


def run_(*a):
    subprocess.run([str(q) for q in a], check=True, stdout=subprocess.DEVNULL)


def move(a, b):
    if WL:
        a, b = a + SX, b + SY
    run_("xdotool", "mousemove", a, b)
    rest(0.35)


def press(a, b):
    move(a, b)
    run_("xdotool", "click", 1)
    rest(0.35)


def typed(t):
    run_("xdotool", "type", "--delay", 40, t)
    rest(0.35)


def ctrl(k):
    run_("xdotool", "key", "ctrl+" + k)
    rest(0.35)


PAGE = """<!doctype html><title>page</title><style>body{margin:0;background:#2a6;height:3000px;font:16px sans-serif}#b{position:absolute;left:50px;top:50px;width:120px;height:40px}
#i{position:absolute;left:50px;top:120px;width:200px}select{position:absolute;left:50px;top:170px}#h{position:absolute;left:200px;top:50px;width:90px;height:40px;background:#ccc}#h:hover{background:#f00}</style>
<button id=b>press</button><input id=i><div id=h>hover</div><select id=s><option>one<option>two</select><script>
window.log=[];for(const k of ['mousemove','mousedown','click','keydown','keyup','input','wheel','focus','blur'])addEventListener(k,e=>{if(k!='mousemove'||!log.some(l=>l[0]==k))log.push([k,e.isTrusted,e.key??e.data??(e.clientX===undefined?'':e.clientX+','+e.clientY),navigator.userActivation?.isActive])},true);
window.frames_=0;(function f(){frames_++;requestAnimationFrame(f)})();window.ticks=0;setInterval(()=>ticks++,100);</script>"""
good, _ = compile_filter(rules(SITES))
kw = dict(csp=policy(SITES), rule=good)

window = Gtk.Window(default_width=900, default_height=600, title="trial")
over, places = Gtk.Overlay(), {}
over.add(Gtk.DrawingArea())
over.connect("get-child-position", lambda o, w, r=None: place(w, r))
window.add(over)


def place(w, r):
    if w not in places:
        return False
    r.x, r.y, r.width, r.height = places[w]
    return True


def put(at):
    def f(v):
        places[v] = at
        over.add_overlay(v)
        v.show()
    return f


APP = "<!doctype html><style>html,body{margin:0;height:100%;background:transparent}#c{position:fixed;inset:0;background:#234;clip-path:polygon(evenodd,0 0,100% 0,100% 100%,0 100%,0 0,300px 100px,800px 100px,800px 500px,300px 500px,300px 100px)}</style><div id=c></div><input id=t style='position:fixed;left:20px;top:20px'><script>window.log=[];addEventListener('keydown',e=>log.push(e.key),true)</script>"
app = Page({"index.html": APP}, container=lambda v: over.add_overlay(v))
app.view.set_background_color(Gdk.RGBA(0, 0, 0, 0))
app.view.show()
window.show_all()
app.load()
p = Page({"index.html": PAGE}, container=put((300, 100, 500, 400)), **kw)
pressed = []
p.view.connect("button-press-event", lambda _, e: pressed.append("made up" if e.send_event else "real") or False)
p.view.connect("key-press-event", lambda _, e: pressed.append("made up key" if e.send_event else "real key") or False)
shortcuts = []
KEYS = {"k"}
window.connect("key-press-event", lambda _, e: (shortcuts.append(Gdk.keyval_name(e.keyval)) or True) if e.state & Gdk.ModifierType.CONTROL_MASK and Gdk.keyval_name(e.keyval) in KEYS else False)
p.load(); rest(0.5)
has = lambda: {p.view: "page", app.view: "app"}.get(window.get_focus(), "nobody") + ("" if window.is_active() else ", window not active")

gx, gy = window.get_window().get_origin()[1:]
if WL:
    def leaf(n):
        return [n] if n.get("pid") == os.getpid() else [m for k in n.get("nodes", []) + n.get("floating_nodes", []) for m in leaf(k)]
    n = leaf(json.loads(subprocess.run(["swaymsg", "-t", "get_tree"], capture_output=True, text=True).stdout))[0]
    gx, gy = n["rect"]["x"] + n["window_rect"]["x"], n["rect"]["y"] + n["window_rect"]["y"]

press(gx + 100, gy + 300)   # not every window manager gives a new window the keyboard


def picture(v, name=None):
    t = time.time()
    s, e = call(lambda d: v.get_snapshot(W.SnapshotRegion.VISIBLE, W.SnapshotOptions.NONE, None, d), lambda o, r: o.get_snapshot_finish(r), 8)
    if e:
        return e
    import cairo
    if name:
        s.write_to_png(f"/spike/results/{name}.png")
    at = lambda a, b: "#" + "".join(f"{c:02x}" for c in reversed(bytes(s.get_data()[b * s.get_stride() + a * 4:][:3])))
    return dict(size=[s.get_width(), s.get_height()], ms=round((time.time() - t) * 1000), pixel=at(400, 300))


def screen(a, b):
    if WL:
        run_("grim", "/tmp/screen.png")
    else:
        run_("import", "-window", "root", "/tmp/screen.png")
    r = subprocess.run(["convert", "/tmp/screen.png", "-crop", f"1x1+{gx + a}+{gy + b}", "-depth", "8", "rgb:-"], capture_output=True).stdout
    return "#" + r[:3].hex()


# --- the keyboard ---
app.view.grab_focus(); app.js("t.focus();return 1"); rest(0.3)
show("on the screen: page, app", [screen(700, 400), screen(100, 400)])
show("focus at the start", has())
p.js("setInterval(()=>i.focus(),100);return 1")
typed("hello")
show("page calls focus() ten times a second; typed text", [has(), app.js("return t.value"), p.js("return i.value"), p.js("return document.hasFocus()")])
p.view.reload(); rest(1)
typed("world")
show("after a reload", [has(), app.js("return t.value")])
p.js("log.length=0;return 1"); pressed.clear()
press(gx + 300 + 110, gy + 100 + 70)
show("a real press on the page's button", [has(), pressed, p.js("return log")])
press(gx + 300 + 100, gy + 100 + 130); typed("abc")
show("real typing in the page", [p.js("return i.value"), pressed[-3:]])
ctrl("k")
show("app's shortcut while the page has the keyboard", [shortcuts, p.js("return log.filter(l=>l[0]=='keydown').at(-1)")])
KEYS.clear(); ctrl("k")
show("a key that is no shortcut", p.js("return log.filter(l=>l[0]=='keydown').at(-1)"))
places[p.view] = (300, 100, 500, 400); p.view.hide(); rest(0.3)
show("page hidden while it has the keyboard", has())
typed("zz")
show("typed then", [app.js("return t.value"), p.js("return i.value")])
p.view.show(); app.view.grab_focus(); rest(0.3)

# --- made-up input ---
def ev(kind, a, b, **k):
    w = p.view.get_window()
    e = Gdk.Event.new(kind)
    f = {Gdk.EventType.MOTION_NOTIFY: e.motion, Gdk.EventType.BUTTON_PRESS: e.button, Gdk.EventType.BUTTON_RELEASE: e.button, Gdk.EventType.SCROLL: e.scroll, Gdk.EventType.KEY_PRESS: e.key, Gdk.EventType.KEY_RELEASE: e.key}[kind]
    f.window, f.send_event, f.time = w, True, Gdk.CURRENT_TIME
    if kind not in (Gdk.EventType.KEY_PRESS, Gdk.EventType.KEY_RELEASE):
        o = w.get_origin()[1:]
        f.x, f.y, f.x_root, f.y_root = a, b, o[0] + a, o[1] + b
        e.set_device(Gdk.Display.get_default().get_default_seat().get_pointer())
    else:
        e.set_device(Gdk.Display.get_default().get_default_seat().get_keyboard())
    for n, v in k.items():
        setattr(f, n, v)
    p.view.event(e)
    rest(0.05)


T = Gdk.EventType


def click(a, b, still=False):
    before = window.get_focus()
    if still:   # the engine takes the keyboard on a press; a view that can't have it doesn't
        p.view.set_can_focus(False)
    ev(T.MOTION_NOTIFY, a, b); ev(T.BUTTON_PRESS, a, b, button=1); ev(T.BUTTON_RELEASE, a, b, button=1, state=Gdk.ModifierType.BUTTON1_MASK)
    if still:
        p.view.set_can_focus(True)
        if window.get_focus() is not before:
            before.grab_focus()


def key(ch, val=None):
    val = val or Gdk.unicode_to_keyval(ord(ch))
    ok, ks = Gdk.Keymap.get_for_display(Gdk.Display.get_default()).get_entries_for_keyval(val)
    for t in (T.KEY_PRESS, T.KEY_RELEASE):
        ev(t, 0, 0, keyval=val, hardware_keycode=ks[0].keycode if ok else 0, group=0)


move(5, 850)   # the real mouse is elsewhere
p.js("i.value='';i.blur();log.length=0;return 1"); pressed.clear()
click(110, 70)
show("made-up click", [has(), pressed[:], p.js("return log")])
app.view.grab_focus(); app.js("t.value='';t.focus();return 1"); rest(0.2)
p.js("log.length=0;i.blur();return 1"); moved = []
ids = [app.view.connect("focus-out-event", lambda *_: moved.append("app lost it") and False)]
click(110, 70, still=True); a = has(); click(110, 130, still=True); typed("mn")
show("made-up clicks with the keyboard kept", [a, has(), moved, p.js("return log.map(l=>l[0]).join()"), "typed went to", app.js("return t.value"), p.js("return i.value")])
app.view.disconnect(ids[0])
p.js("i.focus();log.length=0;return 1")
for c in "hi":
    key(c)
key("", Gdk.KEY_Return)
show("made-up keys, the app has the keyboard", [has(), p.js("return [i.value,log.map(l=>l.slice(0,3))]"), app.js("return t.value")])
ev(T.SCROLL, 200, 200, direction=Gdk.ScrollDirection.SMOOTH, delta_x=0, delta_y=3); rest(0.6)
show("made-up scroll", p.js("return [scrollY,log.filter(l=>l[0]=='wheel').length]"))
p.js("scrollTo(0,0);return 1"); ev(T.MOTION_NOTIFY, 245, 70); rest(0.2)
show("made-up hover", p.js("return getComputedStyle(h).backgroundColor"))
n = len(p.events); click(70, 180); rest(0.4)
show("made-up press on a list", [p.events[n:], [w.get_title() for w in Gtk.Window.list_toplevels() if w.is_visible()]])
p.js("log.length=0;b.click();return 1")
show("a script's own click()", [p.js("return log"), pressed[-1]])
show("text at once", (p.js("i.focus();i.select();document.execCommand('insertText',false,'all at once ü');return 1"), p.js("return i.value"))[1])

# --- pictures, the covered copy ---
def pace(q, label):
    q.js("frames_=0;ticks=0;return 1"); rest(2)
    v = q.js("return [frames_/2,ticks/2,document.visibilityState]")
    q.js("document.body.style.background='rgb(%d,80,160)';return 1" % (len(out) % 200)); rest(0.15)
    show(label + ": frames, ticks a second, visibility; picture", [v, q.js("return getComputedStyle(document.body).backgroundColor"), picture(q.view)])


pace(p, "on top")
over.reorder_overlay(p.view, 0); rest(0.3)
show("page under the app's: the screen in the hole", screen(700, 400))
pace(p, "under the app's page")
app.js("c.style.clipPath='none';return 1"); rest(0.4)
show("no hole: the screen", screen(700, 400))
pace(p, "wholly covered by the app's page")
p.view.hide(); rest(0.3); pace(p, "hidden widget"); p.view.show()
off = Gtk.OffscreenWindow()
c = Page({"index.html": PAGE}, container=lambda v: (off.add(v), v.set_size_request(1400, 900)), **kw)
off.show_all(); c.load(); rest(0.5)
pace(c, "copy in an off-screen window"); 
p, keep = c, p
p.js("log.length=0;return 1"); click(110, 70)
p.js("i.focus();return 1"); key("q")
show("clicks and keys in the off-screen copy", [has() if False else str(app.view.has_focus()), p.js("return [i.value,log]")])
p = keep
window.iconify(); rest(1)
pace(p, "window minimised"); pace(c, "off-screen copy, window minimised")
window.deiconify(); rest(0.5)
off.destroy()

# --- crash and hang ---
kids = lambda: [int(l.split()[0]) for l in subprocess.run(["ps", "axo", "pid,args"], capture_output=True, text=True).stdout.splitlines() if "WebKitWebProcess" in l and "ps " not in l]
show("web processes now, and after the test copy is gone", len(kids()))
n = len(p.events)
p.view.evaluate_javascript("for(;;);", -1, None, None, None, None)
t = time.time()
ok = until(lambda: ("responsive", False) in p.events[n:], 6)
if not ok:   # the engine only asks after an answer to input is late
    press(gx + 410, gy + 170); ok = until(lambda: ("responsive", False) in p.events[n:], 12)
ping = p.js("return 1", 5, world="combine.agent")
show("a script of ours as a ping, 5 s", ping)
show("a page that loops: told as not responding", [ok, round(time.time() - t, 1), "the app's page answers", app.js("return 1+1")])
p.view.terminate_web_process(); until(lambda: p.crashed, 5)
show("ended by us", p.crashed); p.crashed = None
show("loads again", p.load())
json.dump(out, open(f"/spike/results/agents-{VERSION}-{out['backend']}.json", "w"), indent=1)
