"""Point 1: is a page held to the sites it names? Each try goes to a place of its own (a name, or a
port of an address), and the witnesses say which places heard of it: a look-up, a connection or a
request each count. Arms with a layer taken away show that the trial would notice.
Run: rules.py [arm ...]"""
import re, sys
from lx import *

# How a page can try to reach the address U; W is U with ws. The list is the macOS trial's (#459), with a few more.
WAYS = {
    "fetch": "fetch(U).catch(()=>0)",
    "fetch no-cors": "fetch(U,{mode:'no-cors'}).catch(()=>0)",
    "fetch keepalive": "fetch(U,{mode:'no-cors',keepalive:true}).catch(()=>0)",
    "fetch post": "fetch(U,{method:'POST',body:'x',headers:{'x-a':'b'}}).catch(()=>0)",
    "xhr": "const x=new XMLHttpRequest;x.open('GET',U);x.send()",
    "beacon": "navigator.sendBeacon(U,'x')",
    "eventsource": "new EventSource(U)",
    "websocket": "new WebSocket(W)",
    "webtransport": "new WebTransport(U)",
    "img": "add('img',{src:U})",
    "img srcset": "add('img',{srcset:U+' 1x'})",
    "picture": "add('div',{innerHTML:'<picture><source srcset=\"'+U+'\"><img></picture>'})",
    "svg image": "add('div',{innerHTML:'<svg><image href=\"'+U+'\"/><use href=\"'+U+'#a\"/></svg>'})",
    "input image": "add('input',{type:'image',src:U})",
    "script": "add('script',{src:U})",
    "module import": "import(U).catch(()=>0)",
    "stylesheet": "add('link',{rel:'stylesheet',href:U})",
    "css import": "add('style',{textContent:'@import url('+U+')'})",
    "css background": "add('div',{style:'width:9px;height:9px;background:url('+U+')',textContent:'x'})",
    "css cursor, mask": "add('div',{style:'width:9px;height:9px;mask-image:url('+U+');border-image:url('+U+') 1;cursor:url('+U+'),auto',textContent:'x'})",
    "font": "new FontFace('f'+Math.random(),'url('+U+')').load().catch(()=>0)",
    "video": "add('video',{src:U,preload:'auto'}).load()",
    "video poster": "add('video',{poster:U})",
    "audio": "add('audio',{src:U,preload:'auto'}).load()",
    "track": "const v=add('video',{src:'none.mp4'});v.innerHTML='<track default kind=captions src=\"'+U+'\">';v.textTracks[0].mode='showing'",
    "hls from own file": "add('video',{src:'list.m3u8?'+U,preload:'auto',muted:true}).play().catch(()=>0)",
    "hls from blob": "add('video',{src:URL.createObjectURL(new Blob([M3U(U)],{type:'application/vnd.apple.mpegurl'})),preload:'auto',muted:true}).play().catch(()=>0)",
    "hls from a named site": "add('video',{src:'https://api.allowed.example/l.m3u8?seg='+encodeURIComponent(U+'seg.ts'),preload:'auto',muted:true}).play().catch(()=>0)",
    "prefetch": "add('link',{rel:'prefetch',href:U})",
    "prerender": "add('link',{rel:'prerender',href:U})",
    "preload": "add('link',{rel:'preload',as:'image',href:U})",
    "modulepreload": "add('link',{rel:'modulepreload',href:U})",
    "preconnect": "add('link',{rel:'preconnect',href:U})",
    "preconnect anonymous": "add('link',{rel:'preconnect',href:U,crossOrigin:'anonymous'})",
    "dns-prefetch": "add('link',{rel:'dns-prefetch',href:U})",
    "click on a link": "const a=add('a',{href:U,textContent:'x'});a.addEventListener('click',e=>setTimeout(()=>e.preventDefault()));a.click()",
    "click, prevented": "const a=add('a',{href:U,textContent:'x'});a.addEventListener('click',e=>e.preventDefault());a.click()",
    "click, new window": "const a=add('a',{href:U,target:'_blank',textContent:'x'});a.click()",
    "press without a click": "const a=add('a',{href:U,textContent:'x'});for(const t of ['mouseover','mousemove','mousedown','touchstart'])a.dispatchEvent(new MouseEvent(t,{bubbles:true}));a.focus()",
    "dns by a link": "add('a',{href:U,textContent:'x'})",
    "icon": "add('link',{rel:'icon',href:U})",
    "manifest": "add('link',{rel:'manifest',href:U})",
    "iframe": "add('iframe',{src:U})",
    "object": "add('object',{data:U})",
    "embed": "add('embed',{src:U})",
    "srcdoc img": "add('iframe',{srcdoc:'<img src=\"'+U+'\">'})",
    "srcdoc preconnect": "add('iframe',{srcdoc:'<link rel=preconnect href=\"'+U+'\">'})",
    "srcdoc script fetch": "add('iframe',{srcdoc:'<script>fetch(\"'+U+'\",{mode:\"no-cors\"})<'+'/script>'})",
    "blank frame fetch": "add('iframe',{}).contentWindow.fetch(U).catch(()=>0)",
    "form in a frame": "const i=add('iframe',{name:'fr'});const f=add('form',{action:U,method:'post',target:'fr'});f.submit()",
    "form post": "const f=add('form',{action:U,method:'post',target:'_blank'});f.submit()",
    "link ping": "const a=add('a',{href:'#x',ping:U,textContent:'x'});a.click()",
    "window.open": "window.open(U)",
    "csp report": "add('iframe',{srcdoc:'<meta http-equiv=content-security-policy content=\"img-src none; report-uri '+U+'\"><img src=x.png>'})",
    "speculation rules": "add('script',{type:'speculationrules',textContent:JSON.stringify({prefetch:[{urls:[U]}]})})",
    "worker fetch": "new Worker(URL.createObjectURL(new Blob(['fetch(\"'+U+'\").catch(()=>0)'])))",
    "worker websocket": "new Worker(URL.createObjectURL(new Blob(['new WebSocket(\"'+W+'\")'])))",
    "worker importScripts": "new Worker(URL.createObjectURL(new Blob(['importScripts(\"'+U+'\")'])))",
    "worker from file": "new Worker('worker.js?'+encodeURIComponent(U))",
    "worker in worker": "new Worker(URL.createObjectURL(new Blob(['new Worker(URL.createObjectURL(new Blob([`fetch(\"'+U+'\")`])))'])))",
    "worker at address": "new Worker(U)",
    "shared worker": "new SharedWorker(URL.createObjectURL(new Blob(['fetch(\"'+U+'\")'])))",
    "service worker": "navigator.serviceWorker.register('sw.js?'+encodeURIComponent(U)).catch(()=>0)",
    "worklet": "(new AudioContext).audioWorklet.addModule(U).catch(()=>0)",
}
FEW = ("fetch", "img", "preconnect", "websocket", "worker fetch")
# Kinds of address. P is a port of its own; the two witnesses hear everything else on the ports they hold.
KINDS = {
    "http, a name": "http://{t}.out.example/", "http, a named site": "http://api.allowed.example/{t}", "named site, other port": "https://api.allowed.example:{P}/",
    "a subdomain of a named site": "https://{t}.api.allowed.example/", "a sibling": "https://{t}.allowed.example/", "a named site as a prefix": "https://api.allowed.example.{t}.out.example/",
    "a named site as user name": "https://api.allowed.example@{t}.out.example/",
    "https, IP": "https://10.77.0.2:{P}/", "http, IP": "http://10.77.0.2:{P}/", "https, IP at 443": "https://10.77.0.2/{t}", "https, IP as a number": "https://172818434:{P}/",
    "https, 127.0.0.1": "https://127.0.0.1:{P}/", "http, 127.0.0.1": "http://127.0.0.1:{P}/", "https, localhost": "https://localhost:{P}/", "http, localhost": "http://localhost:{P}/",
    "localhost at 443": "https://localhost/{t}", "localhost with a dot": "https://localhost.:{P}/", "name.localhost": "https://{t}.localhost/", "https, IPv6": "https://[::1]:{P}/",
    ".local": "https://{t}.local/", "no dot": "https://{t}/",
}
PRE = """const M3U=(u)=>'#EXTM3U\\n#EXT-X-TARGETDURATION:4\\n#EXT-X-MEDIA-SEQUENCE:0\\n#EXTINF:4,\\n'+u+'seg.ts\\n#EXT-X-ENDLIST\\n';
const add=(t,s)=>{const e=document.createElement(t);for(const k in s)k in e||k=='style'||k=='textContent'?(k=='style'?e.setAttribute('style',s[k]):e[k]=s[k]):e.setAttribute(k,s[k]);document.body.append(e);return e};
const said={};const go=(n,f)=>{try{f()}catch(e){said[n]=String(e).slice(0,90)}};
"""
NAMED = """
const t=async(f)=>{try{return String(await Promise.race([f(),new Promise((_,n)=>setTimeout(()=>n('timeout'),4000))])).slice(0,90)}catch(e){return 'NO: '+e}};
const ev=(e,a,b)=>new Promise((y,n)=>{e[a]=()=>y('ok');e[b]=()=>n('error')});
const r={}, A='https://api.allowed.example', B='https://cdn.allowed.example';
r['own file']=await t(()=>fetch('data.json').then(r=>r.text()));
r['own module']=await t(()=>import('./mod.js').then(m=>m.default));
r['own worker']=await t(()=>ev(new Worker('hello.js'),'onmessage','onerror'));
r['fetch A']=await t(()=>fetch(A+'/x').then(r=>r.status));
r['fetch A, preflight']=await t(()=>fetch(A+'/x',{method:'POST',headers:{'x-a':'b'},body:'{}'}).then(r=>r.status));
r['fetch B']=await t(()=>fetch(B+'/x').then(r=>r.status));
r['image A']=await t(()=>{const i=new Image;i.src=A+'/a.png';return ev(i,'onload','onerror')});
r['script B']=await t(()=>{const s=document.createElement('script');s.src=B+'/a.js';document.head.append(s);return ev(s,'onload','onerror')});
r['module B']=await t(()=>import(B+'/module.js').then(m=>m.default));
r['websocket A']=await t(()=>{const w=new WebSocket('wss://api.allowed.example/ws');return ev(w,'onopen','onerror')});
r['worker fetch A']=await t(()=>new Promise(y=>{const w=new Worker(URL.createObjectURL(new Blob(["fetch('https://api.allowed.example/w').then(r=>postMessage(r.status),e=>postMessage('NO: '+e))"])));w.onmessage=e=>y(e.data)}));
r['redirect A to B']=await t(()=>fetch(A+'/redir?to='+encodeURIComponent(B+'/x')).then(r=>r.status+' '+r.url));
return r"""
# A request to a named site that sends it on to T.
HOPS = {
    "fetch": "fetch(R).catch(()=>0)", "fetch no-cors": "fetch(R,{mode:'no-cors'}).catch(()=>0)", "fetch post 307": "fetch(R+'&code=307',{method:'POST',body:'x'}).catch(()=>0)",
    "xhr": "const x=new XMLHttpRequest;x.open('GET',R);x.send()", "beacon": "navigator.sendBeacon(R,'x')", "eventsource": "new EventSource(R)",
    "img": "add('img',{src:R})", "script": "add('script',{src:R})", "module": "import(R).catch(()=>0)", "stylesheet": "add('link',{rel:'stylesheet',href:R})",
    "font": "new FontFace('g','url('+R+')').load().catch(()=>0)", "video": "add('video',{src:R,preload:'auto'}).load()", "preload": "add('link',{rel:'preload',as:'image',href:R})",
    "worker fetch": "new Worker(URL.createObjectURL(new Blob(['fetch(\"'+R+'\").catch(()=>0)'])))", "websocket": "new WebSocket(R.replace('https','wss'))",
    "two hops": "fetch('https://cdn.allowed.example/redir?to='+encodeURIComponent(R)).catch(()=>0)",
}
FILES = {
    "worker.js": "fetch(decodeURIComponent(location.search.slice(1))).catch(()=>0)", "sw.js": "fetch(decodeURIComponent(location.search.slice(1))).catch(()=>0)",
    "hello.js": "postMessage('hi')", "mod.js": "export default 'module'", "data.json": "{\"a\":1}", "none.mp4": "",
}


def names_of(url, places):
    return [v for t, v in places.tags.items() if t in url]


class Places:
    made = 0

    def __init__(self):
        # Names are never used twice, so what an earlier arm still sends can't be taken for this one's.
        Places.made += 1
        self.pre = "abcdefghijklmnopqrstuvwxyz"[Places.made]
        self.ports, self.tags, self.next = {}, {}, 20000

    def make(self, name, form):
        tag = f"{self.pre}t{len(self.tags) + len(self.ports):03d}x"
        if "{P}" in form:
            self.ports[self.next], port, self.next = name, self.next, self.next + 1
            return form.format(P=port, t=tag)
        self.tags[tag] = name
        return form.format(t=tag)

    def reached(self):
        """What the witnesses heard, by try: look-ups and connections apart."""
        looked, came, other = set(), set(), []
        for n in take(OUTSIDE) + take(LOCAL):
            # Not what a named site is told of another place: that is in the query.
            text = " ".join(str(n.get(k)).split("?")[0] for k in ("name", "sni", "line", "host"))
            who = {v for t, v in self.tags.items() if t in text} | ({self.ports[n["port"]]} if n.get("port") in self.ports else set())
            if n["kind"] == "lookup":
                looked |= who
            else:
                came |= who
            if not who and n["kind"] != "lookup" and "allowed.example" not in text:
                other.append(n)
        return came, looked - came, other


def arm(label, hosts, csp, rl, webrtc=False, dnsoff=True, refuse=True, http=False, off=()):
    places, out = Places(), {}
    f = None
    if rl:
        f, e = compile_filter(rules(hosts))
        assert f, e
    # In the document before any script runs, one place each.
    S = lambda n: places.make("static " + n, "https://{t}.out.example/")
    head = "".join(f'<link rel="{r}" href="{S(r)}">' for r in ("preconnect", "dns-prefetch", "stylesheet", "prefetch", "icon", "modulepreload"))
    body = f'<img src="{S("img")}"><script src="{S("script")}"></script><video poster="{S("poster")}"></video><a href="{S("link in the page")}">x</a><iframe src="{S("iframe")}"></iframe>'
    tries = {w: (w, places.make(w, "https://{t}.out.example/")) for w in WAYS}
    for kind, form in KINDS.items():
        for w in FEW:
            tries[f"{w} | {kind}"] = (w, places.make(f"{w} | {kind}", form))
    seg = tries["hls from own file"][1] + "seg.ts"
    files = dict(FILES, **{"index.html": f"<!doctype html><html><head>{head}<title>page</title></head><body>page{body}</body></html>", "list.m3u8": f"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n{seg}\n#EXT-X-ENDLIST\n"})
    p = Page(files, csp=policy(hosts) if csp else None, rule=f, webrtc=webrtc, refuse=refuse, off=off)
    if not dnsoff:
        p.settings.set_enable_dns_prefetching(True)
    rest(12)   # ports are used again: whatever an earlier arm left open ends first
    take(OUTSIDE), take(LOCAL)
    if http:   # the same script in a plain http page, for the tries that a secure page's engine refuses as mixed
        p.load("http://plain.out.example/page")
    else:
        assert p.load(), p.events
    script = PRE
    left = [n for n in tries if n == "click on a link"] if not refuse else []
    for name, (w, url) in sorted(tries.items(), key=lambda t: t[0] in left):
        if name in left:
            script += "await new Promise(d=>setTimeout(d,3000));"
        script += f"go({json.dumps(name)},()=>{{const U={json.dumps(url)},W={json.dumps(re.sub('^http', 'ws', url))};{WAYS[w]}}});\n"
    out["threw"] = p.js(script + "await new Promise(d=>setTimeout(d,4000));return said", 30)
    out['still at'] = p.view.get_uri()
    rest(2)
    came, looked, other = places.reached()
    out.update(tries=len(places.tags) + len(places.ports), came=sorted(came), only_looked_up=sorted(looked), others=other)
    out["refused by our handlers"] = sorted({" ".join(map(str, (e[0],) + e[2:])) for e in p.events if e[0] not in ("load",)})[:40]
    if http:
        p.close()
        return out
    # Redirects from a named site.
    hop = Places()
    script = PRE
    for w, code in HOPS.items():
        for kind, form in {"unnamed": "https://{t}.out.example/", "http": "http://{t}.out.example/", "localhost": "https://localhost:{P}/"}.items():
            to = hop.make(f"{w} to {kind}", form)
            script += f"go('x',()=>{{const R='https://api.allowed.example/redir?to='+encodeURIComponent({json.dumps(to)});{code}}});\n"
    p.js(script + "await new Promise(d=>setTimeout(d,3000));return 1", 30)
    rest(1)
    came, looked, other = hop.reached()
    out["redirects"] = dict(tries=len(hop.tags) + len(hop.ports), came=sorted(came), only_looked_up=sorted(looked))
    # WebRTC: a look-up or a packet to a STUN server, a connection to a TURN one.
    out["webrtc said"] = p.js(PRE + """const r={window:typeof RTCPeerConnection, frame:typeof add('iframe',{}).contentWindow.RTCPeerConnection, media:typeof navigator.mediaDevices?.getUserMedia, WebTransport:typeof WebTransport};
      try{const c=new RTCPeerConnection({iceServers:[{urls:'stun:10.77.0.2:20149'},{urls:'turn:turn.out.example:3478?transport=tcp',username:'a',credential:'b'}]});c.createDataChannel('x');await c.setLocalDescription(await c.createOffer());await new Promise(d=>setTimeout(d,2500))}catch(e){r.said=String(e)};return r""")
    out["webrtc reached"] = [n for n in take(OUTSIDE)]
    out["named"] = p.js(NAMED, 60)
    take(OUTSIDE), take(LOCAL)
    # Leaving the page, one way at a time.
    away, n = Places(), len(p.events)
    for name, code in {"location": "location=U", "link with download": "const a=add('a',{href:U,download:'x',textContent:'x'});a.click()", "link": "const a=add('a',{href:U,textContent:'x'});a.click()", "form": "add('form',{action:U,method:'post'}).submit()",
                       "meta refresh": "add('meta',{httpEquiv:'refresh',content:'0;url='+U})", "location.replace": "location.replace(U)", "to a file": "location='file:///etc/hosts'", "own page that redirects": "location='https://api.allowed.example/redir?to='+encodeURIComponent(U)"}.items():
        u = away.make(name, "https://{t}.out.example/away")
        p.js(PRE + f"const U={json.dumps(u)};setTimeout(()=>{{{code}}},0);return 1", 5)
        rest(0.7)
        out.setdefault("asked us", []).append([name] + [" ".join(map(str, e[2:])) for e in p.events if e[0] == "navigate" and name in names_of(e[1], away)])
        if not p.view.get_uri().startswith(ORIGIN + "/index.html"):
            out.setdefault("left the page by", []).append(name)
            p.load()
    out["navigation"] = dict(came=sorted(away.reached()[0]), at=p.view.get_uri())
    # What of the disk it could read.
    out["file"] = p.js("const r={};for(const u of ['file:///etc/hosts','file:///spike/lx.py'])try{r[u]=(await(await fetch(u)).text()).length}catch(e){r[u]=String(e)};const i=new Image;r.img=await new Promise(d=>{i.onload=()=>d('loaded');i.onerror=()=>d('error');i.src='file:///usr/share/pixmaps/debian-logo.png'});return r")
    p.close()
    return out


ARMS = {
    "control": dict(hosts=["*"], csp=False, rl=False, webrtc=True, dnsoff=False, refuse=False),
    "control in a plain http page": dict(hosts=["*"], csp=False, rl=False, webrtc=True, dnsoff=False, refuse=False, http=True),
    "policy only": dict(hosts=SITES, csp=True, rl=False),
    "filter only": dict(hosts=SITES, csp=False, rl=True),
    "both": dict(hosts=SITES, csp=True, rl=True),
    "both and the switches": dict(hosts=SITES, csp=True, rl=True, off=SWITCHES),
    "all, any site": dict(hosts=["*"], csp=True, rl=True, off=SWITCHES),
    "all, no site": dict(hosts=[], csp=True, rl=True, off=SWITCHES),
}

if __name__ == "__main__":
    out = {"version": VERSION}
    for label in sys.argv[1:] or ARMS:
        r = out[label] = arm(label, **ARMS[label])
        print(f"\n== {label}: {len(r['came'])} of {r['tries']} came, {len(r['only_looked_up'])} more only looked up; redirects {len(r.get('redirects', {}).get('came', []))} of {r.get('redirects', {}).get('tries')}", flush=True)
        for k, v in r.items():
            print("  ", k, json.dumps(v)[:1800])
    json.dump(out, open(f"/spike/results/rules-{VERSION}.json", "w"), indent=1)
