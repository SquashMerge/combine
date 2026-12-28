"""One page in a WebKitGTK view, held the way SPEC's Web pages are: used by every trial here.
Python stands for the app; the calls are the C library's own, which Rust would make too."""
import json, os, sys, time, urllib.request
import gi, warnings
warnings.simplefilter("ignore")
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("Soup", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gdk, Gio, GLib, Gtk, Soup, WebKit2 as W

SCHEME, KEY = "combine-page", "k555"
ORIGIN = f"{SCHEME}://{KEY}"
SITES = ["api.allowed.example", "cdn.allowed.example"]
# What the engine does by itself that no layer stops: a click on a link looks its name up and connects, though
# the navigation is refused (LinkPreconnect). The others are on by default nowhere or stopped, and go too.
SWITCHES = ("LinkPreconnect", "LinkPreconnectEarlyHints", "LinkDNSPrefetch", "LinkPrefetch", "SpeculationRulesPrefetch", "WebTransport", "PeerConnection")
OUTSIDE, LOCAL = "10.77.0.2", "127.0.0.1"
VERSION = f"{W.get_major_version()}.{W.get_minor_version()}.{W.get_micro_version()}"


def policy(hosts):
    own = " ".join([ORIGIN] + (["https://* wss://*"] if hosts == ["*"] else [f"https://{h} wss://{h}" for h in hosts]))
    code = "'unsafe-inline' 'unsafe-eval' data: blob:"
    return (f"default-src 'none'; script-src {own} {code}; style-src {own} 'unsafe-inline' data: blob:; img-src {own} data: blob:; "
            f"font-src {own} data: blob:; media-src {own} data: blob:; worker-src {own} data: blob:; connect-src {own} data: blob:; "
            f"manifest-src {own}; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'")


def rules(hosts):
    """The same list as app/src-tauri/src/pages/rules.rs."""
    no = lambda f: {"trigger": {"url-filter": f}, "action": {"type": "block"}}
    yes = lambda f: {"trigger": {"url-filter": f}, "action": {"type": "ignore-previous-rules"}}
    r = [no(".*"), yes(f"^{ORIGIN}/"), yes("^data:"), yes("^blob:"), yes("^about:")]
    if hosts == ["*"]:
        r += [yes(f"^{s}://[^/:@]+\\.[a-z][^/:@.]*\\.?/") for s in ("https", "wss")]
        r += [no(f"^[a-z]+://[^/]*\\.{l}\\.?[:/]") for l in ("localhost", "local")]
    else:
        r += [yes(f"^{s}://" + h.replace(".", "\\.") + "/") for h in hosts for s in ("https", "wss")]
    return json.dumps(r)


def until(cond, secs=10.0):
    """Runs the main loop until cond() holds."""
    end, ctx = time.time() + secs, GLib.MainContext.default()
    while not cond():
        if time.time() > end:
            return False
        if not ctx.iteration(False):
            time.sleep(0.002)
    return True


def rest(secs):
    until(lambda: False, secs)


def call(start, finish, secs=20):
    """Makes an asynchronous call and waits. Gives (value, error text)."""
    out = []

    def done(obj, res, *_):
        try:
            out.append((finish(obj, res), None))
        except GLib.Error as e:
            out.append((None, f"{e.domain}/{e.code}: {e.message}"))
    start(done)
    return out[0] if until(lambda: out, secs) else (None, "no answer")


def compile_filter(text, folder="/tmp/filters", name="page"):
    store = W.UserContentFilterStore.new(folder)
    return call(lambda d: store.save(name, GLib.Bytes.new(text.encode()), None, d), lambda s, r: store.save_finish(r))


def take(where=OUTSIDE):
    return json.load(urllib.request.urlopen(f"http://{where}:9999/take", timeout=10))


class Page:
    def __init__(self, files, csp=None, rule=None, webrtc=False, store=None, sandbox=False, refuse=True, off=(),
                 container=None, size=(600, 400), context=None, canary=False, show=True):
        self.files, self.csp, self.events, self.served, self.refuse = files, csp, [], [], refuse
        self.crashed = None
        if context is None:
            if store:
                data = W.WebsiteDataManager(base_data_directory=store + "/data", base_cache_directory=store + "/cache")
                context = W.WebContext(website_data_manager=data)
                data.get_cookie_manager().set_persistent_storage(store + "/cookies", W.CookiePersistentStorage.SQLITE)
            else:
                context = W.WebContext.new_ephemeral()
            if sandbox:
                context.set_sandbox_enabled(True)
            context.get_security_manager().register_uri_scheme_as_secure(SCHEME)
            context.register_uri_scheme(SCHEME, self.serve)
            context.connect("download-started", self.download)
        self.context = context
        self.content = W.UserContentManager()
        if rule:
            self.content.add_filter(rule)
        s = W.Settings()
        s.set_enable_webrtc(webrtc)
        s.set_enable_media_stream(webrtc or not refuse)
        s.set_enable_developer_extras(False)
        s.set_enable_write_console_messages_to_stdout(True)
        s.set_property("javascript-can-open-windows-automatically", not refuse)
        s.set_enable_fullscreen(not refuse)
        self.settings, self.off = s, {}
        for name in off:
            self.off[name] = self.switch(name, False)
        v = self.view = W.WebView(web_context=context, user_content_manager=self.content, settings=s)
        on = lambda sig, f: v.connect(sig, f)
        on("decide-policy", self.decide)
        on("create", lambda _, a: self.say("new window", a.get_request().get_uri()))
        on("permission-request", self.permission)
        on("run-file-chooser", self.chooser)
        on("print", lambda *_: self.say("print") or True)
        on("script-dialog", self.dialog)
        on("load-failed", lambda _, e, u, err: self.say("load failed", u, err.message, f"{err.domain}/{err.code}") or False)
        on("load-changed", lambda _, e: self.say("load", e.value_nick))
        on("web-process-terminated", self.terminated)
        on("context-menu", lambda *_: self.say("context menu") or True)
        on("show-option-menu", lambda *_: self.say("option menu") or True)
        on("enter-fullscreen", lambda *_: self.say("fullscreen") or True)
        on("show-notification", lambda *_: self.say("notification") or True)
        on("authenticate", lambda _, r: (self.say("authenticate"), r.cancel(), True)[-1])
        on("run-color-chooser", lambda _, r: (self.say("color chooser"), r.cancel(), True)[-1])
        on("notify::is-web-process-responsive", lambda *_: self.say("responsive", v.get_is_web_process_responsive()))
        if container is None:
            self.window = Gtk.Window(default_width=size[0], default_height=size[1])
            self.window.add(v)
            if show:
                self.window.show_all()
        else:
            self.window = None
            container(v)

    def say(self, *what):
        self.events.append(what)

    def terminated(self, _, why):
        self.crashed = why.value_nick
        self.say("terminated", why.value_nick)

    def switch(self, name, on):
        """Turns an engine feature on or off by its identifier, and says how it is then (None: not there)."""
        all_ = W.Settings.get_all_features()
        for i in range(all_.get_length()):
            f = all_.get(i)
            if f.get_identifier() == name:
                self.settings.set_feature_enabled(f, on)
                return self.settings.get_feature_enabled(f)

    def serve(self, request):
        u = request.get_uri()
        self.served.append(u)
        path = u.split("://", 1)[1].partition("/")
        name = path[2].split("?")[0].split("#")[0] or "index.html"
        body = self.files.get(name) if path[0] == KEY else None
        found = body is not None
        body = (body or "").encode() if not isinstance(body, bytes) else body
        kinds = dict(html="text/html", js="text/javascript", css="text/css", svg="image/svg+xml", json="application/json", m3u8="application/vnd.apple.mpegurl", bin="application/octet-stream")
        answer = W.URISchemeResponse.new(Gio.MemoryInputStream.new_from_bytes(GLib.Bytes.new(body)), len(body))
        answer.set_status(200 if found else 404)
        kind = kinds.get(name.rsplit(".", 1)[-1], "text/plain")
        answer.set_content_type(kind)
        h = Soup.MessageHeaders.new(Soup.MessageHeadersType.RESPONSE)
        h.append("Content-Type", kind)   # a worker's script is refused without it, given nosniff
        if self.csp:
            h.append("Content-Security-Policy", self.csp)
        h.append("X-Content-Type-Options", "nosniff")
        answer.set_http_headers(h)
        request.finish_with_response(answer)

    def decide(self, _, decision, kind):
        if kind == W.PolicyDecisionType.RESPONSE:
            r = decision.get_response()
            if self.refuse and (not decision.is_mime_type_supported() or "attachment" in (r.get_http_headers() and r.get_http_headers().get_one("content-disposition") or "")):
                self.say("response refused", r.get_uri())
                decision.ignore()
                return True
            return False
        a = decision.get_navigation_action()
        u = a.get_request().get_uri()
        own = kind == W.PolicyDecisionType.NAVIGATION_ACTION and (u.startswith(ORIGIN + "/") or u in ("about:blank", "about:srcdoc"))
        self.say("navigate", u, "new window" if kind == W.PolicyDecisionType.NEW_WINDOW_ACTION else a.get_navigation_type().value_nick,
                 "by the user" if a.is_user_gesture() else "by script", "allowed" if own or not self.refuse else "refused")
        if self.refuse and not own:
            decision.ignore()
            return True
        return False

    def download(self, _, d):
        self.say("download", d.get_request().get_uri())
        if self.refuse:
            d.cancel()
        else:
            d.connect("decide-destination", lambda d, n: d.set_destination("file:///tmp/dl-" + n) or True)

    def permission(self, _, r):
        self.say("permission", type(r).__name__)
        r.deny()
        return True

    def chooser(self, _, r):
        self.say("file picker")
        r.cancel()
        return True

    def dialog(self, _, d):
        self.say("dialog", d.get_dialog_type().value_nick, d.get_message())
        return True

    def load(self, url=ORIGIN + "/index.html", secs=15):
        n = len(self.events)
        self.view.load_uri(url)
        ok = until(lambda: ("load", "finished") in self.events[n:] or self.crashed, secs)
        return ok and not self.crashed

    def js(self, body, secs=20, world=None, **args):
        """Runs body as an async function's. Gives its value, or a text starting with ERROR."""
        b = GLib.VariantBuilder(GLib.VariantType("a{sv}"))
        for k, v in args.items():
            b.add_value(GLib.Variant("{sv}", (k, GLib.Variant("s", v))))
        v, e = call(lambda d: self.view.call_async_javascript_function("return JSON.stringify(await (async()=>{" + body + "\n})()??null)", -1, b.end(), world, None, None, d),
                    lambda o, r: self.view.call_async_javascript_function_finish(r), secs)
        return "ERROR " + e if e else json.loads(v.to_string())

    def close(self):
        self.view.try_close() if False else None
        if self.window:
            self.window.destroy()
        else:
            self.view.destroy()
