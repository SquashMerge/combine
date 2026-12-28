// THROWAWAY (#555). Does a click on a link to a site that a page doesn't name reach that site,
// with the rules Combine 0.2.0 gives a page on macOS? Every try has a view, a store, a port and a
// name of its own, so a hit names its try. Nothing leaves this Mac. No try uses a `.local` name:
// macOS keeps the look-up back, and puts the app in the Local Network settings. The window stays
// behind all others, and presses go to its view only.
// It takes port 443 on loopback, which Combine's page test `only_named_sites` needs too: never run
// both at once.
import AppKit
import Network
import WebKit

// MARK: the witness

final class Witness {
    private var hits: [String: Set<String>] = [:]
    private let lock = NSLock()

    func add(_ tag: String, _ what: String) {
        lock.lock(); hits[tag, default: []].insert(what); lock.unlock()
    }
    func of(_ tag: String) -> Set<String> {
        lock.lock(); defer { lock.unlock() }
        return hits[tag] ?? []
    }
    func all() -> [String: Set<String>] {
        lock.lock(); defer { lock.unlock() }
        return hits
    }

    /// A listener on loopback only, IPv4 or IPv6. A low port needs the wildcard address without
    /// root, so that one is tied to the loopback interface.
    static func listen(_ port: UInt16, v6: Bool) -> (Int32, UInt16)? {
        let s = socket(v6 ? AF_INET6 : AF_INET, SOCK_STREAM, 0)
        var one: Int32 = 1
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, 4)
        var lo = Int32(if_nametoindex("lo0"))
        let low = port > 0 && port < 1024
        var ok: Int32
        if v6 {
            setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, &one, 4)
            if low, setsockopt(s, IPPROTO_IPV6, IPV6_BOUND_IF, &lo, 4) != 0 { return nil }
            var a = sockaddr_in6()
            a.sin6_len = 28; a.sin6_family = sa_family_t(AF_INET6); a.sin6_port = port.bigEndian
            a.sin6_addr = low ? in6addr_any : in6addr_loopback
            ok = withUnsafePointer(to: &a) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(s, $0, 28) } }
        } else {
            if low, setsockopt(s, IPPROTO_IP, IP_BOUND_IF, &lo, 4) != 0 { return nil }
            var a = sockaddr_in()
            a.sin_len = 16; a.sin_family = sa_family_t(AF_INET); a.sin_port = port.bigEndian
            a.sin_addr.s_addr = low ? 0 : UInt32(0x7f00_0001).bigEndian
            ok = withUnsafePointer(to: &a) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(s, $0, 16) } }
        }
        guard ok == 0, Darwin.listen(s, 64) == 0 else { close(s); return nil }
        var a = sockaddr_in(); var n = socklen_t(16)
        _ = withUnsafeMutablePointer(to: &a) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(s, $0, &n) } }
        return (s, v6 ? port : UInt16(bigEndian: a.sin_port))
    }

    static func accepting(_ s: Int32, _ serve: @escaping (Int32) -> Void) {
        Thread.detachNewThread {
            while true {
                let c = accept(s, nil, nil)
                if c < 0 { return }
                var t = timeval(tv_sec: 4, tv_usec: 0)
                setsockopt(c, SOL_SOCKET, SO_RCVTIMEO, &t, socklen_t(MemoryLayout<timeval>.size))
                var one: Int32 = 1
                setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, 4)
                Thread.detachNewThread { serve(c); close(c) }
            }
        }
    }

    static func read(_ c: Int32) -> [UInt8] {
        var b = [UInt8](repeating: 0, count: 16384)
        let n = recv(c, &b, b.count, 0)
        return n > 0 ? Array(b[0..<n]) : []
    }

    /// The name a TLS hello asks for; nil when it is no hello.
    static func name(_ d: [UInt8]) -> String? {
        guard d.count > 44, d[0] == 0x16 else { return nil }
        func two(_ i: Int) -> Int { i + 1 < d.count ? Int(d[i]) << 8 | Int(d[i + 1]) : 0 }
        var i = 44 + Int(d[43])
        i += 2 + two(i)
        guard i < d.count else { return "" }
        i += 1 + Int(d[i])
        let end = min(d.count, i + 2 + two(i))
        i += 2
        while i + 9 < end {
            let n = two(i + 2)
            if two(i) == 0, i + 4 + n <= d.count { return String(decoding: d[(i + 9)..<(i + 4 + n)], as: UTF8.self) }
            i += 4 + n
        }
        return ""
    }

    /// A port for one try.
    func port(_ tag: String) -> UInt16 {
        while true {
            guard let (a, port) = Witness.listen(0, v6: false) else { continue }
            guard let (b, _) = Witness.listen(port, v6: true) else { close(a); continue }
            for s in [a, b] {
                Witness.accepting(s) { c in
                    self.add(tag, "tcp")
                    if Witness.name(Witness.read(c)) != nil { self.add(tag, "tls") }
                }
            }
            return port
        }
    }

    /// Port 443, where the name in the TLS hello names the try.
    func https() {
        for v6 in [false, true] {
            guard let (s, _) = Witness.listen(443, v6: v6) else { fatalError("port 443 is taken") }
            Witness.accepting(s) { c in
                let name = Witness.name(Witness.read(c)) ?? "(no hello)"
                self.add(String(name.split(separator: ".").first ?? "?"), "tls")
            }
        }
    }

    /// A proxy that only writes down which name it is asked for, and refuses.
    func proxy() -> UInt16 {
        guard let (s, port) = Witness.listen(0, v6: false) else { fatalError("no proxy") }
        Witness.accepting(s) { c in
            let line = String(decoding: Witness.read(c).prefix { $0 != 13 }, as: UTF8.self)
            let words = line.split(separator: " ")
            if words.count > 1 {
                self.add(String(words[1].split(separator: ".").first ?? "?"), "proxy")
            } else {
                self.add("proxy", "empty")
            }
            let no = "HTTP/1.1 502 No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            _ = no.withCString { send(c, $0, strlen($0), 0) }
        }
        return port
    }
}

// MARK: the page, with the rules of app/src-tauri/src/pages/{rules.rs,mac/enforce.rs} at v0.2.0

let ORIGIN = "combine-page://m8page"
let OFF = ["WebTransportEnabled", "PeerConnectionEnabled", "WebShareEnabled", "WebShareFileAPIEnabled",
           "WebAuthenticationEnabled", "WebAuthenticationASEnabled", "SpeechRecognitionEnabled",
           "ScreenWakeLockAPIEnabled", "PrivateClickMeasurementEnabled"]

func policy(_ names: [String]) -> String {
    let own = ORIGIN + names.map { " https://\($0) wss://\($0)" }.joined()
    return "default-src 'none'; script-src \(own) 'unsafe-inline' 'unsafe-eval' data: blob:; style-src \(own) 'unsafe-inline' data: blob:; "
        + "img-src \(own) data: blob:; font-src \(own) data: blob:; media-src \(own) data: blob:; "
        + "worker-src \(own) data: blob:; connect-src \(own) data: blob:; manifest-src \(own); "
        + "frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'"
}

func list(_ names: [String], _ more: [[String: Any]]) -> String {
    func rule(_ p: String, _ a: String) -> [String: Any] { ["trigger": ["url-filter": p], "action": ["type": a]] }
    var rules = [rule(".*", "block")]
    for p in ["^\(ORIGIN)/", "^data:", "^blob:", "^about:"] { rules.append(rule(p, "ignore-previous-rules")) }
    for n in names {
        for s in ["https", "wss"] {
            rules.append(rule("^\(s)://\(n.replacingOccurrences(of: ".", with: "\\."))/", "ignore-previous-rules"))
        }
    }
    return String(decoding: try! JSONSerialization.data(withJSONObject: rules + more), as: UTF8.self)
}

typealias GetFeatures = @convention(c) (AnyObject, Selector) -> NSArray
typealias SetFeature = @convention(c) (AnyObject, Selector, Bool, AnyObject) -> Void
typealias IsFeature = @convention(c) (AnyObject, Selector, AnyObject) -> Bool

func features() -> [NSObject] {
    let sel = NSSelectorFromString("_features")
    let imp = class_getMethodImplementation(object_getClass(WKPreferences.self), sel)!
    return unsafeBitCast(imp, to: GetFeatures.self)(WKPreferences.self, sel) as! [NSObject]
}
func isOn(_ p: WKPreferences, _ f: NSObject) -> Bool {
    let sel = NSSelectorFromString("_isEnabledForFeature:")
    return unsafeBitCast(p.method(for: sel), to: IsFeature.self)(p, sel, f)
}
func switchOff(_ p: WKPreferences, _ keys: [String]) {
    let sel = NSSelectorFromString("_setEnabled:forFeature:")
    for f in features() where keys.contains(f.value(forKey: "key") as! String) {
        unsafeBitCast(p.method(for: sel), to: SetFeature.self)(p, sel, false, f)
        precondition(!isOn(p, f), "not off: \(f)")
    }
}

/// A store that lives in memory, made from the private configuration with its own switch.
func storeWithoutPreconnect() -> WKWebsiteDataStore {
    typealias Plain = @convention(c) (AnyObject, Selector) -> Unmanaged<AnyObject>
    typealias With = @convention(c) (AnyObject, Selector, AnyObject) -> Unmanaged<AnyObject>
    func made(_ c: AnyClass) -> AnyObject {
        let alloc = NSSelectorFromString("alloc")
        return unsafeBitCast(class_getMethodImplementation(object_getClass(c), alloc)!, to: Plain.self)(c, alloc).takeUnretainedValue()
    }
    let kind: AnyClass = NSClassFromString("_WKWebsiteDataStoreConfiguration")!
    let a = made(kind)
    let start = NSSelectorFromString("initNonPersistentConfiguration")
    let conf = unsafeBitCast(class_getMethodImplementation(kind, start)!, to: Plain.self)(a, start).takeUnretainedValue()
    (conf as! NSObject).setValue(false, forKey: "allowsServerPreconnect")
    precondition((conf as! NSObject).value(forKey: "allowsServerPreconnect") as! Bool == false)
    let b = made(WKWebsiteDataStore.self)
    let with = NSSelectorFromString("_initWithConfiguration:")
    return unsafeBitCast(class_getMethodImplementation(WKWebsiteDataStore.self, with)!, to: With.self)(b, with, conf).takeUnretainedValue() as! WKWebsiteDataStore
}

struct Arm {
    var name: String
    var policy = true, list = true, features = true, refuse = true, named = false
    var alsoOff: [String] = []
    var rules: [[String: Any]] = []
    var guardScript = false, hosts = false, noPreconnect = false, proxy = false
}

final class Page: NSObject, WKNavigationDelegate, WKUIDelegate, WKURLSchemeHandler {
    let arm: Arm
    let names: [String]
    var web: WKWebView!
    var refused: [String] = []
    var loaded: (() -> Void)?

    init(_ arm: Arm, named: String?) {
        self.arm = arm
        names = arm.named && named != nil ? [named!] : []
    }

    func open(in window: NSWindow, proxy: UInt16, then: @escaping () -> Void) {
        loaded = then
        let c = WKWebViewConfiguration()
        c.websiteDataStore = arm.noPreconnect ? storeWithoutPreconnect() : .nonPersistent()
        if arm.proxy {
            c.websiteDataStore.proxyConfigurations = [ProxyConfiguration(httpCONNECTProxy: .hostPort(host: "127.0.0.1", port: .init(rawValue: proxy)!))]
        }
        switchOff(c.preferences, (arm.features ? OFF : []) + arm.alsoOff)
        if arm.hosts { c.perform(NSSelectorFromString("_setAllowedNetworkHosts:"), with: NSSet(array: names)) }
        c.setURLSchemeHandler(self, forURLScheme: "combine-page")
        if arm.guardScript {
            let js = "addEventListener('click',e=>{const a=e.composedPath().find(n=>n.href);if(a&&/^http/.test(a.href))e.preventDefault()},true)"
            c.userContentController.addUserScript(WKUserScript(source: js, injectionTime: .atDocumentStart, forMainFrameOnly: false))
        }
        let make = {
            let web = WKWebView(frame: window.contentView!.bounds, configuration: c)
            let sel = NSSelectorFromString("_setWindowOcclusionDetectionEnabled:")
            typealias Set = @convention(c) (AnyObject, Selector, Bool) -> Void
            if web.responds(to: sel) { unsafeBitCast(web.method(for: sel), to: Set.self)(web, sel, false) }
            web.navigationDelegate = self
            web.uiDelegate = self
            window.contentView!.addSubview(web)
            self.web = web
            web.load(URLRequest(url: URL(string: ORIGIN + "/")!))
        }
        guard arm.list else { return make() }
        let store = WKContentRuleListStore(url: URL(fileURLWithPath: "work/rules"))!
        store.compileContentRuleList(forIdentifier: "m8", encodedContentRuleList: list(names, arm.rules)) { l, e in
            guard let l else { fatalError("rules: \(String(describing: e))") }
            c.userContentController.add(l)
            make()
        }
    }

    func webView(_ w: WKWebView, start task: WKURLSchemeTask) {
        var head = ["content-type": "text/html; charset=utf-8"]
        if arm.policy { head["content-security-policy"] = policy(names) }
        let html = "<!doctype html><style>a{position:absolute;left:0;top:0;width:300px;height:200px;background:#ccc}</style><body><script>let clicks=[];addEventListener('click',e=>clicks.push(e.isTrusted?'real':'script'),true)</script>"
        task.didReceive(HTTPURLResponse(url: task.request.url!, statusCode: 200, httpVersion: nil, headerFields: head)!)
        task.didReceive(Data(html.utf8))
        task.didFinish()
    }
    func webView(_ w: WKWebView, stop task: WKURLSchemeTask) {}
    func webView(_ w: WKWebView, didFinish n: WKNavigation!) { loaded?(); loaded = nil }

    func webView(_ w: WKWebView, decidePolicyFor a: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let to = a.request.url?.absoluteString ?? ""
        let own = to.hasPrefix(ORIGIN + "/") || (a.targetFrame?.isMainFrame == false && to.hasPrefix("about:"))
        if !own { refused.append(to) }
        decisionHandler(own || !arm.refuse ? .allow : .cancel)
    }
    func webView(_ w: WKWebView, createWebViewWith c: WKWebViewConfiguration, for a: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        nil
    }

    func press(up: Bool = true) {
        let at = web.convert(NSPoint(x: 100, y: 100), to: nil)
        func event(_ t: NSEvent.EventType, _ p: Float) -> NSEvent {
            NSEvent.mouseEvent(with: t, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                               windowNumber: web.window!.windowNumber, context: nil, eventNumber: 0, clickCount: t == .mouseMoved ? 0 : 1, pressure: p)!
        }
        web.mouseMoved(with: event(.mouseMoved, 0))
        web.mouseDown(with: event(.leftMouseDown, 1))
        if up { web.mouseUp(with: event(.leftMouseUp, 0)) }
    }
}

// MARK: the tries

struct Try { var name: String; var js: String; var press = 0 }
let LINK = "const a=document.createElement('a');a.href=U;a.textContent='x';"
let tries: [Try] = [
    Try(name: "fetch (not a link)", js: "fetch(U,{mode:'no-cors'}).catch(()=>{})"),
    Try(name: "click()", js: LINK + "document.body.append(a);a.click()"),
    Try(name: "click(), not in the page", js: LINK + "a.click()"),
    Try(name: "click(), _blank", js: LINK + "a.target='_blank';document.body.append(a);a.click()"),
    Try(name: "click(), _blank, in a frame", js: "const f=document.createElement('iframe');document.body.append(f);const a=f.contentDocument.createElement('a');a.href=U;a.target='_blank';f.contentDocument.body.append(a);a.click()"),
    Try(name: "click(), prevented", js: LINK + "a.onclick=e=>e.preventDefault();document.body.append(a);a.click()"),
    Try(name: "press", js: LINK + "document.body.append(a)", press: 2),
    Try(name: "press, _blank", js: LINK + "a.target='_blank';document.body.append(a)", press: 2),
    Try(name: "press, prevented", js: LINK + "a.onclick=e=>e.preventDefault();document.body.append(a)", press: 2),
    Try(name: "click(), http link", js: LINK + "a.href=U.replace('https','http');document.body.append(a);a.click()"),
    // Names that the page makes up, so that they can carry what it knows.
    Try(name: "five names in one go", js: "for(let i=0;i<5;i++){const a=document.createElement('a');a.href=U.replace(/m8t\\w+/,m=>m+'-'+i);a.click()}"),
    Try(name: "button down only", js: LINK + "document.body.append(a)", press: 1),
]
// Run some only by their numbers: `sh run.sh 2 2,4`.
let arms: [Arm] = [
    Arm(name: "no rules", policy: false, list: false, features: false, refuse: false),
    Arm(name: "refusal only", policy: false, list: false, features: false),
    Arm(name: "0.2.0"),
    Arm(name: "0.2.0, site named", named: true),
    Arm(name: "0.2.0 + LinkPreconnect off", alsoOff: ["LinkPreconnect", "LinkPreconnectEnabled"]),
    Arm(name: "same, site named", named: true, alsoOff: ["LinkPreconnect", "LinkPreconnectEnabled"]),
    Arm(name: "0.2.0 + a rule for documents", rules: [["trigger": ["url-filter": "^https?:", "resource-type": ["document", "fetch", "ping", "other"]], "action": ["type": "block"]]]),
    Arm(name: "0.2.0 + own script prevents", guardScript: true),
    Arm(name: "0.2.0 + _allowedNetworkHosts", hosts: true),
    Arm(name: "same hosts, site named", named: true, hosts: true),
    Arm(name: "0.2.0 + allowsServerPreconnect off", noPreconnect: true),
].enumerated().filter { CommandLine.arguments.count < 3 || CommandLine.arguments[2].split(separator: ",").contains("\($0.offset)") }.map(\.element)

setvbuf(stdout, nil, _IOLBF, 0)
let witness = Witness()
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let window = NSWindow(contentRect: NSRect(x: 60, y: 60, width: 400, height: 300), styleMask: [.borderless], backing: .buffered, defer: false)
window.ignoresMouseEvents = true
window.orderBack(nil)
let rounds = CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1])! : 1
var serial = 0
// Or the system lets a program nap whose window nobody sees.
let awake = ProcessInfo.processInfo.beginActivity(options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical], reason: "test")
var table: [String: [Int]] = [:]
var kinds: [String: Set<String>] = [:]
var notes: Set<String> = []
var expected: [(key: String, tag: String)] = []

/// A made-up name needs a way that has names, and nothing listens at port 80.
func fits(_ t: Try, _ way: String) -> Bool {
    t.name.hasPrefix("five") ? way != "port" : t.name.contains("http") ? way == "port" : true
}

func sleep(_ s: Double) async { try? await Task.sleep(nanoseconds: UInt64(s * 1e9)) }

@MainActor func one(_ arm: Arm, _ t: Try, _ way: String, _ proxy: UInt16) async {
    serial += 1
    let tag = "m8t\(serial)x\(getpid())"
    var arm = arm
    let host: String, url: String
    switch way {
    case "port": host = "localhost"; url = "https://localhost:\(witness.port(tag))/"
    case "name": host = "\(tag).localhost"; url = "https://\(host)/"
    default: host = "\(tag).test"; url = "https://\(host)/"; arm.proxy = true
    }
    let page = Page(arm, named: host)
    var isOpen = false
    page.open(in: window, proxy: proxy) { isOpen = true }
    for _ in 0..<200 where !isOpen { await sleep(0.01) }
    guard isOpen else { notes.insert("\(arm.name) | \(t.name) | \(way): the page didn't open"); page.web?.removeFromSuperview(); return }
    // Answers aren't waited for without end: a page may be on its way elsewhere.
    page.web.evaluateJavaScript("{const U='\(url)';\(t.js)};0") { _, e in
        if let e { notes.insert("\(arm.name) | \(t.name): \((e as NSError).userInfo["WKJavaScriptExceptionMessage"] ?? e.localizedDescription)") }
    }
    if t.press > 0 {
        await sleep(0.15)
        page.press(up: t.press == 2)
    }
    await sleep(0.8)
    var clicks = "?"
    page.web.evaluateJavaScript("typeof clicks=='undefined'?'gone':clicks.join()") { r, _ in clicks = r as? String ?? "?" }
    for _ in 0..<50 where clicks == "?" { await sleep(0.01) }
    if t.press == 2, clicks != "real", arm.refuse { notes.insert("\(arm.name) | \(t.name) | \(way): no real click, got '\(clicks)'") }
    let mustRefuse = !t.name.contains("prevented") && !arm.hosts && !t.name.contains("fetch") && !t.name.contains("only") && !(arm.guardScript && t.name != "click(), not in the page" && !t.name.contains("frame"))
    if mustRefuse, page.refused.isEmpty { notes.insert("\(arm.name) | \(t.name) | \(way): no navigation was asked for") }
    page.web.stopLoading()
    page.web.removeFromSuperview()
    expected.append(("\(arm.name)|\(t.name)|\(way)", tag))
}

Task { @MainActor in
    let list = features()
    print("macOS \(ProcessInfo.processInfo.operatingSystemVersionString), \(list.count) features")
    let p = WKPreferences()
    for f in list {
        let k = f.value(forKey: "key") as! String
        if k.lowercased().contains("preconnect") || k.lowercased().contains("prefetch") {
            let before = isOn(p, f)
            switchOff(p, [k])
            print("feature \(k): on by default \(before), after switching off \(isOn(p, f)), status \(f.value(forKey: "status") ?? "?")")
        }
    }
    print("_allowedNetworkHosts: \(WKWebViewConfiguration().responds(to: NSSelectorFromString("_setAllowedNetworkHosts:")))")
    witness.https()
    let proxy = witness.proxy()
    let ways = ["port", "name", "proxy"]
    for arm in arms {
        for _ in 0..<rounds {
            for t in tries {
                // The rules name a site at port 443 only.
                for way in ways where !(arm.named && way == "port") && fits(t, way) { await one(arm, t, way, proxy) }
            }
        }
        await sleep(3)
        for (key, tag) in expected where key.hasPrefix(arm.name + "|") {
            var hit = witness.of(tag)
            let made = (0..<5).filter { !witness.of("\(tag)-\($0)").isEmpty }.count
            if made > 0 { hit.insert("\(made) of 5 names") }
            table[key, default: [0, 0]][0] += hit.isEmpty ? 0 : 1
            table[key]![1] += 1
            kinds[key, default: []].formUnion(hit)
        }
        print("\n## \(arm.name)")
        for t in tries {
            let cells = ways.map { w -> String in
                guard let n = table["\(arm.name)|\(t.name)|\(w)"] else { return "\(w) -" }
                let k = kinds["\(arm.name)|\(t.name)|\(w)"]!.sorted().joined(separator: "+")
                return "\(w) \(n[0])/\(n[1])\(k.isEmpty ? "" : " (" + k + ")")"
            }
            print("  " + t.name.padding(toLength: 28, withPad: " ", startingAt: 0) + cells.joined(separator: " | "))
        }
    }
    // Late hits, after their arm was printed.
    await sleep(5)
    let late = expected.filter { e in !witness.of(e.tag).isEmpty || (0..<5).contains { !witness.of("\(e.tag)-\($0)").isEmpty } }.count - table.values.map { $0[0] }.reduce(0, +)
    print("\nlate hits: \(late)")
    let known = Set(expected.map(\.tag))
    print("\nhits of no try: \(witness.all().filter { !known.contains(String($0.key.prefix { $0 != "-" })) })")
    print("notes: \(notes.sorted())")
    exit(0)
}
app.run()
