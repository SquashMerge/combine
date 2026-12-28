"""Point 1, second half: can the app tell that a layer isn't there; downloads, devices, pickers,
windows, printing; what a page finds of the engine's own ways out."""
from rules import *

out = {"version": VERSION}


def show(k, v):
    out[k] = v
    print(k, "=", json.dumps(v)[:1500], flush=True)


# The engine's list of features, and those that reach the network or the system.
all_ = W.Settings.get_all_features()
feats = {}
s = W.Settings()
for i in range(all_.get_length()):
    f = all_.get(i)
    feats[f.get_identifier()] = s.get_feature_enabled(f)
show("features", len(feats))
words = ("WebTransport", "RTC", "PeerConnection", "MediaStream", "MediaDevices", "Prefetch", "Prerender", "Preconnect", "WebShare", "WebAuthn", "WebAuthentication", "Speech", "WakeLock", "Notification", "Push", "Serial", "USB", "Bluetooth", "Gamepad", "FileSystem", "Clipboard", "Beacon", "SpeculationRules", "ServiceWorker", "SharedWorker", "ScreenCapture", "GetUserMedia", "Fullscreen", "WebXR", "Attribution", "Click", "Contact", "Topics", "LoadsData", "Ping", "ContentSecurity", "Reporting", "Geolocation")
show("features near the network or the system", {k: v for k, v in sorted(feats.items()) if any(w.lower() in k.lower() for w in words)})
out["all features"] = feats

# A list the engine doesn't take gives an error, and no filter.
show("a broken list", compile_filter('[{"trigger":{"url-filter":"("},"action":{"type":"block"}}]')[1])
show("no list", compile_filter("not json")[1])
show("a folder that can't be written", compile_filter(rules(SITES), "/proc/nowhere")[1])

# Is the filter in force? The view first loads a document of ours that asks our own scheme for a name the list
# doesn't let through. The handler is ours, so nothing leaves the program, and it hears of it only when no filter stops it.
CHECK = "<!doctype html><script>fetch('combine-page://check/reach').then(()=>document.title='through',()=>document.title='stopped')</script>"


def checked(rule, sandbox=False):
    p = Page({"check.html": CHECK, "index.html": "x"}, csp=None, rule=rule, sandbox=sandbox)
    p.context.get_security_manager().register_uri_scheme_as_cors_enabled(SCHEME)
    p.load(ORIGIN + "/check.html")
    until(lambda: p.view.get_title() in ("through", "stopped"), 5)
    r = dict(title=p.view.get_title(), handler_heard=any("check/reach" in u for u in p.served))
    return p, r


good, _ = compile_filter(rules(SITES))
empty, _ = compile_filter('[{"trigger":{"url-filter":"nothing-has-this"},"action":{"type":"block"}}]', name="empty")
p, r = checked(good); show("check with the filter", r); p.close()
p, r = checked(None); show("check without one", r); p.close()
p, r = checked(empty); show("check with a filter that says nothing", r); p.close()

# Does it stay after a reload and after the page's process ended?
p = Page(dict(FILES, **{"index.html": "page"}), csp=None, rule=good)
p.load()
ask = "return await fetch('https://no.out.example/').then(r=>r.status,e=>String(e))"
first = p.js(ask)
p.view.reload(); rest(1)
second = p.js(ask)
p.view.terminate_web_process(); until(lambda: p.crashed, 5); p.crashed = None
p.load()
show("the filter over a reload and a crash", [first, second, p.js(ask), [n["kind"] for n in take()]])
# Taken away while the page is open: so it is this that holds it.
p.content.remove_all_filters()
rest(0.3)
show("after the filter is removed", [p.js(ask)])
p.close(); take()

# The switches can be read back.
p = Page({"index.html": "page"}, csp=policy(SITES), rule=good, off=SWITCHES + ("NoSuchFeature",))
p.load()
show("switched off, read back (null: the engine has no such feature)", dict(p.off, webrtc=p.settings.get_enable_webrtc()))
show("in the page", p.js("return {rtc:typeof RTCPeerConnection,transport:typeof WebTransport,worker:await new Promise(d=>{const w=new Worker(URL.createObjectURL(new Blob(['postMessage([typeof WebTransport, typeof RTCPeerConnection])'])));w.onmessage=e=>d(e.data)})}"))
p.close()

p = Page({"index.html": "page"}, csp=None, rule=None, webrtc=True)
p.switch("WebTransport", True); p.load()
show("WebTransport and WebRTC asked for: what is there", p.js("return [typeof WebTransport, typeof RTCPeerConnection]"))
p.js("try{const t=new WebTransport('https://wt.out.example/');await Promise.race([t.ready,new Promise(d=>setTimeout(d,2000))]).catch(()=>0)}catch(e){return String(e)}return 1", 5)
show("and where it got", [(n["kind"], n.get("name") or n.get("sni") or n.get("port")) for n in take()]); p.close()

# What the engine asks of us, refused; each with and without our handlers saying no.
ASKS = {
    "download by a link": "const a=add('a',{href:'x.bin',download:'x.bin',textContent:'x'});a.click()",
    "download of a blob": "const a=add('a',{href:URL.createObjectURL(new Blob(['x'])),download:'b.bin',textContent:'x'});a.click()",
    "download by leaving": "location='x.bin'",
    "camera": "return navigator.mediaDevices?navigator.mediaDevices.getUserMedia({video:true}).then(()=>'given',String):'no mediaDevices'",
    "screen": "return navigator.mediaDevices?.getDisplayMedia?navigator.mediaDevices.getDisplayMedia().then(()=>'given',String):'no getDisplayMedia'",
    "device list": "return navigator.mediaDevices?navigator.mediaDevices.enumerateDevices().then(d=>d.length,String):'no mediaDevices'",
    "location": "return new Promise(d=>navigator.geolocation?navigator.geolocation.getCurrentPosition(()=>d('given'),e=>d(e.message)):d('none'))",
    "notification": "return typeof Notification=='undefined'?'none':Notification.requestPermission()",
    "file picker": "add('input',{type:'file'}).click()",
    "file picker, new": "return typeof showOpenFilePicker",
    "colour picker": "add('input',{type:'color'}).click()",
    "new window": "return String(window.open('https://t.out.example/'))",
    "blank window": "return String(window.open('about:blank'))",
    "print": "print()",
    "alert": "return [String(alert('a')),String(confirm('b')),String(prompt('c'))]",
    "fullscreen": "return document.documentElement.requestFullscreen?document.documentElement.requestFullscreen().then(()=>'given',String):'none'",
    "share": "return typeof navigator.share",
    "clipboard read": "return navigator.clipboard?navigator.clipboard.readText().then(t=>'given '+t,String):'none'",
    "clipboard write": "return navigator.clipboard?navigator.clipboard.writeText('x').then(()=>'given',String):'none'",
    "passkey": "return navigator.credentials?navigator.credentials.get({publicKey:{challenge:new Uint8Array(8)}}).then(()=>'given',String):'none'",
    "protocol handler": "return navigator.registerProtocolHandler?String(navigator.registerProtocolHandler('web+x','https://t.out.example/%s')):'none'",
    "pointer lock": "document.body.requestPointerLock&&document.body.requestPointerLock()",
    "media keys": "return navigator.requestMediaKeySystemAccess?navigator.requestMediaKeySystemAccess('org.w3.clearkey',[{initDataTypes:['cenc'],videoCapabilities:[{contentType:'video/mp4;codecs=\"avc1.42E01E\"'}]}]).then(()=>'given',String):'none'",
    "wake lock": "return navigator.wakeLock?navigator.wakeLock.request('screen').then(()=>'given',String):'none'",
    "gamepads, midi, usb, serial": "return [typeof navigator.getGamepads,typeof navigator.requestMIDIAccess,typeof navigator.usb,typeof navigator.serial,typeof navigator.bluetooth]",
    "speech": "return [typeof speechSynthesis, typeof webkitSpeechRecognition]",
}
asked = {}
for name, code in ASKS.items():
    p = Page(dict(FILES, **{"index.html": "page", "x.bin": "bin"}), csp=policy(SITES), rule=good, off=SWITCHES)
    p.load()
    n = len(p.events)
    v = p.js(PRE + code, 4)
    rest(0.4)
    asked[name] = [v, [" ".join(map(str, e)) for e in p.events[n:] if e[0] != "load"], p.view.get_uri()[-10:]]
    p.close()
    print("  ", name, json.dumps(asked[name]), flush=True)
out["asks"] = asked
show("top level windows left", len([w for w in Gtk.Window.list_toplevels() if w.is_visible()]))
show("downloaded", [f for d in ("/tmp", "/home/trial", "/home/trial/Downloads") if os.path.isdir(d) for f in os.listdir(d) if f.endswith(".bin")])
show("the witness heard", [n for n in take() if "allowed" not in str(n)])
json.dump(out, open(f"/spike/results/rest-of-1-{VERSION}.json", "w"), indent=1)
