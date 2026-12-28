"""Points 3 and 4: a store of its own for each page; the scheme as an origin; talking with the page."""
import shutil, subprocess
from rules import *

out = {"version": VERSION}


def show(k, v):
    out[k] = v
    print(k, "=", json.dumps(v)[:1500], flush=True)


WRITE = """localStorage.k='v';
await new Promise((d,n)=>{const o=indexedDB.open('db',1);o.onupgradeneeded=()=>o.result.createObjectStore('s');o.onsuccess=()=>{const t=o.result.transaction('s','readwrite');t.objectStore('s').put('v','k');t.oncomplete=()=>{o.result.close();d()}};o.onerror=n});
if(window.caches)await (await caches.open('c')).put('https://k555.example/c',new Response('v')).catch(e=>window.cacheSaid=String(e));
if(navigator.storage?.getDirectory){try{const f=await (await navigator.storage.getDirectory()).getFileHandle('f',{create:true});const w=await f.createWritable();await w.write('v');await w.close()}catch(e){window.opfsSaid=String(e)+e.stack}}
return [window.cacheSaid,window.opfsSaid]"""
READ = """const r={local:localStorage.k??null};
r.idb=await new Promise(d=>{const o=indexedDB.open('db',1);o.onupgradeneeded=()=>o.result.createObjectStore('s');o.onsuccess=()=>{const q=o.result.transaction('s').objectStore('s').get('k');q.onsuccess=()=>{d(q.result??null);o.result.close()}};o.onerror=()=>d('error')});
r.cache=window.caches?await caches.open('c').then(c=>c.match('https://k555.example/c')).then(x=>x?x.text():null).catch(String):'none';
try{r.opfs=await (await (await (await navigator.storage.getDirectory()).getFileHandle('f')).getFile()).text()}catch(e){r.opfs=e.name}
return r"""
good, err = compile_filter(rules(SITES))
kw = dict(csp=policy(SITES), rule=good)
files = dict(FILES, **{"index.html": "<!doctype html><title>t</title><body>page"})

if len(sys.argv) > 1:   # a second program: writes and is killed, or only reads
    p = Page(files, store=sys.argv[2], **kw)
    p.load()
    print("SAID", json.dumps(p.js(WRITE if sys.argv[1] == "write" else READ)), flush=True)
    if sys.argv[1] == "write":
        p.js("localStorage.late='yes';return 1")
        os.kill(os.getpid(), 9)
    p.close()
    sys.exit()


def other(what, store):
    r = subprocess.run([sys.executable, __file__, what, store], capture_output=True, text=True)
    said = [l[5:] for l in r.stdout.splitlines() if l.startswith("SAID ")]
    return json.loads(said[0]) if said else r.stderr[-500:]


for d in ("/tmp/store-a", "/tmp/store-b"):
    shutil.rmtree(d, ignore_errors=True)
show("write, then killed", other("write", "/tmp/store-a"))
show("another program reads", other("read", "/tmp/store-a"))
show("another store reads", other("read", "/tmp/store-b"))
p = Page(files, store="/tmp/store-a", **kw)
p.load()
q = Page(files, store=None, **kw)
q.load()
show("in memory, beside it", q.js(READ))
q.js(WRITE)
show("in memory, written", q.js(READ))
q2 = Page(files, store=None, **kw); q2.load()
show("a second one in memory", q2.js(READ))
q.close(); q2.close()
data = p.view.get_website_data_manager()
v, e = call(lambda d: data.clear(W.WebsiteDataTypes.ALL, 0, None, d), lambda o, r: o.clear_finish(r))
show("cleared with the page open", [v, e, p.js(READ)])
p.js(WRITE)
show("and written again", p.js(READ))
p.close(); rest(1)
shutil.rmtree("/tmp/store-a", ignore_errors=True)
show("folder removed after the view, read anew", other("read", "/tmp/store-a"))
show("tracking prevention", data.get_itp_enabled())

# The scheme as an origin.
p = Page(files, **kw); p.load()
show("origin", p.js("return {secure:isSecureContext,origin:location.origin,subtle:typeof crypto.subtle,sw:typeof navigator.serviceWorker,cookie:(document.cookie='a=b',document.cookie),module:await import('./mod.js').then(m=>m.default),fetch:await fetch('data.json').then(r=>r.json()),wasm:await WebAssembly.instantiate(new Uint8Array([0,97,115,109,1,0,0,0])).then(()=>'ok',String),missing:await fetch('nope.js').then(r=>r.status),otherkey:await fetch('combine-page://other/x').then(r=>r.status,String)}"))
take()
p.js("await fetch('https://api.allowed.example/x',{method:'POST',body:'y'});return 1")
show("a request to a named site, as it hears it", [n.get("line") for n in take() if n["kind"] == "request"])
show("service worker", p.js("return navigator.serviceWorker?navigator.serviceWorker.register('sw.js').then(()=>'registered',String):'none'", 5))
p.close()

# Talking both ways: a handler with a reply, a handler without, and a world of our own.
got = []
p = Page(files, **kw)


def asked(_, value, reply, *a):
    got.append(value.to_string())
    if value.to_string() == "late":
        GLib.timeout_add(200, lambda: reply.return_value(value.new_string(value.get_context(), "later")) and False)
    elif value.to_string() == "no":
        reply.return_error_message("refused")
    else:
        reply.return_value(value.new_string(value.get_context(), "answer to " + value.to_string()[:20]))
    return True


p.content.connect("script-message-with-reply-received::ask", asked)
show("handler with a reply", p.content.register_script_message_handler_with_reply("ask", None))
quiet = []
p.content.connect("script-message-received::quiet", lambda _, r: quiet.append(r.get_js_value().to_string()))
p.content.register_script_message_handler_in_world("quiet", "combine.agent")
p.content.add_script(W.UserScript.new("window.combine=Object.freeze({ask:t=>webkit.messageHandlers.ask.postMessage(t)});window.inFrame=window!==top", W.UserContentInjectedFrames.TOP_FRAME, W.UserScriptInjectionTime.START, None, None))
p.content.add_script(W.UserScript.new_for_world("window.ours=1;webkit.messageHandlers.quiet.postMessage('from our world')", W.UserContentInjectedFrames.TOP_FRAME, W.UserScriptInjectionTime.START, "combine.agent", None, None))
p.load()
show("page asks", p.js("return [await combine.ask('one'),await combine.ask('late'),await combine.ask('no').catch(e=>'refused: '+(e.message??e))]"))
show("what the handler knows of a frame", p.js("const f=document.createElement('iframe');document.body.append(f);const w=f.contentWindow;return {combine:typeof w.combine,webkit:typeof w.webkit,handler:typeof w.webkit?.messageHandlers?.ask, says:w.webkit?.messageHandlers?.ask?await w.webkit.messageHandlers.ask.postMessage('from a frame'):null}"))
show("a long text", p.js("return (await combine.ask('x'.repeat(3e6))).length"))
show("heard", [g[:30] for g in got])
show("our world", dict(quiet=quiet, page_sees=p.js("return [typeof ours, typeof webkit.messageHandlers.quiet]"), ours_sees=p.js("return [typeof ours, typeof combine, document.title]", world="combine.agent")))
show("text to our world", p.js("return call", world="combine.agent", call="a \" text \u2028 of ours"))
p.js("Array.prototype.map=()=>'spoiled';JSON.stringify=()=>'\"spoiled\"';return 1")
show("page spoils its built-ins; our world", p.js("return [1].map(x=>x)", world="combine.agent"))
p.close()
# The engine doesn't say which frame asks. With the handler in a world of ours, which only a script of ours in the main
# document is in, a frame has none of its own.
p = Page(files, **kw)
p.content.connect("script-message-with-reply-received::ask", asked)
p.content.register_script_message_handler_with_reply("ask", "combine.bridge")
p.content.add_script(W.UserScript.new_for_world("addEventListener('combine-ask',async e=>{const {id,text}=JSON.parse(e.detail);const a=await webkit.messageHandlers.ask.postMessage(text);dispatchEvent(new CustomEvent('combine-told',{detail:JSON.stringify({id,a})}))})", W.UserContentInjectedFrames.TOP_FRAME, W.UserScriptInjectionTime.START, "combine.bridge", None, None))
p.load()
ASK = "const ask=(w,text)=>Promise.race([new Promise(d=>{const id=Math.random();w.addEventListener('combine-told',e=>{const r=JSON.parse(e.detail);if(r.id==id)d(r.a)});w.dispatchEvent(new CustomEvent('combine-ask',{detail:JSON.stringify({id,text})}))}),new Promise(d=>setTimeout(()=>d('nobody answers'),800))]);"
show("handler in a world of ours: main document, a frame, the bare handler", p.js(ASK + "const f=document.createElement('iframe');document.body.append(f);return [await ask(window,'main'),await ask(f.contentWindow,'frame'),typeof window.webkit?.messageHandlers?.ask,typeof f.contentWindow.webkit?.messageHandlers?.ask]"))
p.close()
json.dump(out, open(f"/spike/results/data-{VERSION}.json", "w"), indent=1)
