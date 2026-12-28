// The trial's own window with isolated web views, as Combine makes them for agents' pages, and the measurements.
//   host <spike folder> <scenario> [arguments]
// It is never in front, takes no keyboard, and makes clicks only for its own window, on its own event queue.
import AppKit
import Network
import WebKit

typealias Dict = [String: Any]
let args = CommandLine.arguments, spike = args[1], now = { CACurrentMediaTime() * 1000 }
let sdk = try! String(contentsOfFile: spike + "/host/sdk.js", encoding: .utf8), watch = try! String(contentsOfFile: spike + "/host/watch.js", encoding: .utf8)

func json(_ value: Any) -> String { String(data: try! JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]), encoding: .utf8)! }
func parsed(_ text: String) -> Dict { (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? Dict ?? [:] }
func round2(_ v: Double) -> Double { (v * 100).rounded() / 100 }
func short(_ v: Double) -> NSDecimalNumber { NSDecimalNumber(string: String(format: "%.2f", v)) }
func times(_ all: [Double]) -> Dict {
    let s = all.sorted()
    guard !s.isEmpty else { return ["n": 0] }
    return ["n": s.count, "median": short((s[(s.count - 1) / 2] + s[s.count / 2]) / 2), "slowest": short(s.last!)]
}
func load() -> [NSDecimalNumber] { var l = [Double](repeating: 0, count: 3); getloadavg(&l, 3); return l.map(short) }
func data(_ name: String) -> String { try! String(contentsOfFile: spike + "/data/" + name + ".json", encoding: .utf8) }
func footprint(_ pid: pid_t) -> Double {
    var info = rusage_info_v4()
    let ok = withUnsafeMutablePointer(to: &info) { $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) } }
    return ok == 0 ? round2(Double(info.ri_phys_footprint) / 1_048_576) : -1
}

enum Guard { case strict, combine, none }

@MainActor final class Page: NSObject, WKScriptMessageHandler, WKScriptMessageHandlerWithReply, WKURLSchemeHandler, WKNavigationDelegate {
    static var made = 0
    static var all: [Page] = []
    let web: WKWebView, folder: String, guarding: Guard, origin: String
    var served: [String: String] = [:]
    var marks: [Dict] = [], waiting: [(String, Int?, CheckedContinuation<(Dict, Double), Never>)] = []
    var watched: [String] = [], next: ((Any?, String?) -> Void)?
    /// When this view last got a click or key that came through the app's own queue, as the user's do.
    var real = -1e9, selects: [(Dict, Double, String)] = [], clickId = 0

    private init(folder: String, guarding: Guard, web: WKWebView, origin: String) { self.folder = folder; self.guarding = guarding; self.web = web; self.origin = origin }

    static func make(_ folder: String, _ guarding: Guard, _ frame: NSRect) -> Page {
        made += 1
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        let files = Files()
        config.setURLSchemeHandler(files, forURLScheme: "spike-page")
        if guarding != .none { config.userContentController.add(rules!) }
        let web = View(frame: frame, configuration: config)
        let page = Page(folder: spike + "/build/pages/" + folder, guarding: guarding, web: web, origin: "spike-page://p\(made)")
        files.page = page
        let c = web.configuration.userContentController, own = WKContentWorld.world(name: "spike.watch")
        c.addScriptMessageHandler(page, contentWorld: .page, name: "combine")
        c.add(page, name: "mark")
        c.add(page, contentWorld: own, name: "watched")
        c.addUserScript(WKUserScript(source: sdk, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        c.addUserScript(WKUserScript(source: watch, injectionTime: .atDocumentStart, forMainFrameOnly: true, in: own))
        web.navigationDelegate = page
        // Private, as Combine does for an agent's copy: a covered window's page keeps drawing.
        let sel = NSSelectorFromString("_setWindowOcclusionDetectionEnabled:")
        if web.responds(to: sel) { typealias F = @convention(c) (AnyObject, Selector, Bool) -> Void; unsafeBitCast(web.method(for: sel), to: F.self)(web, sel, false) }
        window.contentView!.addSubview(web)
        all.append(page)
        return page
    }
    static var rules: WKContentRuleList?
    var policy: String? {
        switch guarding {
        case .none: return nil
        case .strict: return "default-src 'none'; script-src \(origin); style-src \(origin); font-src \(origin); img-src \(origin)"
        case .combine:
            let code = "'unsafe-inline' 'unsafe-eval' data: blob:"
            return "default-src 'none'; script-src \(origin) \(code); style-src \(origin) 'unsafe-inline' data: blob:; img-src \(origin) data: blob:; font-src \(origin) data: blob:; media-src \(origin) data: blob:; worker-src \(origin) data: blob:; connect-src \(origin) data: blob:; manifest-src \(origin); frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'"
        }
    }
    func open() async -> Double {
        let t = now()
        async let ready = expect("ready")
        web.load(URLRequest(url: URL(string: origin + "/index.html")!))
        return await ready.1 - t
    }
    func close() {
        web.stopLoading(); web.navigationDelegate = nil
        web.configuration.userContentController.removeAllScriptMessageHandlers()
        web.removeFromSuperview(); Page.all.removeAll { $0 === self }
    }
    func expect(_ name: String, _ id: Int? = nil) async -> (Dict, Double) {
        await withCheckedContinuation { waiting.append((name, id, $0)) }
    }
    func call(_ body: String, _ arguments: Dict = [:]) async -> Any? {
        do { return try await web.callAsyncJavaScript(body, arguments: arguments, in: nil, contentWorld: .page) } catch { return "threw: \(error)" }
    }
    /// Hands a value over without waiting for the page.
    func give(_ how: String, _ id: Int, _ text: String) {
        switch how {
        case "call": web.callAsyncJavaScript("spike.text(id, text)", arguments: ["id": id, "text": text], in: nil, in: .page, completionHandler: nil)
        case "reply": next!(text, nil); next = nil
        case "fetch": served["/given"] = text; web.callAsyncJavaScript("spike.fetched(id, '/given')", arguments: ["id": id], in: nil, in: .page, completionHandler: nil)
        case "object": web.callAsyncJavaScript("spike.object(id, value)", arguments: ["id": id, "value": try! JSONSerialization.jsonObject(with: Data(text.utf8))], in: nil, in: .page, completionHandler: nil)
        default: fatalError(how)
        }
    }

    func userContentController(_ c: WKUserContentController, didReceive message: WKScriptMessage) {
        let at = now()
        guard let body = message.body as? String else { return }
        if message.name == "watched" { watched.append(body); return }
        let mark = parsed(body), name = mark["name"] as? String ?? "", id = mark["id"] as? Int
        marks.append(mark)
        if let i = waiting.firstIndex(where: { $0.0 == name && ($0.1 == nil || $0.1 == id) }) { waiting.remove(at: i).2.resume(returning: (mark, at)) }
    }
    func userContentController(_ c: WKUserContentController, didReceive message: WKScriptMessage, replyHandler: @escaping (Any?, String?) -> Void) {
        let at = now(), ask = parsed(message.body as? String ?? "")
        if ask["op"] as? String == "next" { next = replyHandler; return }
        guard ask["op"] as? String == "select", let key = ask["key"] as? String, let value = ask["value"] as? String, value.utf8.count <= 1024 else { return replyHandler("bad", nil) }
        let said = at - real <= 1000 ? "ok" : "no_click"
        selects.append((ask, at - real, said))
        replyHandler(said, nil)
        guard said == "ok" else { return }
        for other in Page.all where other !== self {
            other.web.callAsyncJavaScript("spike.selected(key, value, id)", arguments: ["key": key, "value": value, "id": clickId], in: nil, in: .page, completionHandler: nil)
        }
    }
    func webView(_ w: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guarding == .none || action.request.url?.absoluteString.hasPrefix(origin + "/") == true ? .allow : .cancel
    }
    func webView(_ w: WKWebView, start task: WKURLSchemeTask) {
        let url = task.request.url!, path = url.path
        let body = served[path].map { Data($0.utf8) } ?? (path.contains("..") ? nil : FileManager.default.contents(atPath: folder + path))
        let kinds = ["html": "text/html", "js": "text/javascript", "css": "text/css", "woff2": "font/woff2"]
        var headers = ["Content-Type": (kinds[url.pathExtension] ?? "application/json") + (url.pathExtension == "woff2" ? "" : "; charset=utf-8"), "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store", "Content-Length": "\(body?.count ?? 0)"]
        headers["Content-Security-Policy"] = policy
        task.didReceive(HTTPURLResponse(url: url, statusCode: body == nil ? 404 : 200, httpVersion: "HTTP/1.1", headerFields: headers)!)
        if let body { task.didReceive(body) }
        task.didFinish()
    }
    func webView(_ w: WKWebView, stop task: WKURLSchemeTask) {}

    // ---- made-up events, for this window only ----
    func point(_ x: Double, _ y: Double) -> NSPoint { web.convert(NSPoint(x: x, y: web.isFlipped ? y : web.bounds.height - y), to: nil) }
    func mouse(_ kind: NSEvent.EventType, _ x: Double, _ y: Double) -> NSEvent {
        NSEvent.mouseEvent(with: kind, location: point(x, y), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: kind == .leftMouseDown ? 1 : 0)!
    }
    /// A click as the user's comes: through the app's queue. Gives the time its release was handed over.
    @discardableResult func click(_ x: Double, _ y: Double) async -> Double {
        NSApp.postEvent(mouse(.leftMouseDown, x, y), atStart: false)
        try? await Task.sleep(for: .milliseconds(25))
        let up = mouse(.leftMouseUp, x, y), t = now()
        NSApp.postEvent(up, atStart: false)
        return t
    }
    func files() async -> [(String, Double, Double)] {
        let all = await call("return JSON.stringify(trial.files())") as? String ?? "[]"
        let list = (try? JSONSerialization.jsonObject(with: Data(all.utf8))) as? [Dict] ?? []
        return list.map { ($0["path"] as! String, $0["x"] as! Double, $0["y"] as! Double) }.filter { $0.1 > 5 && $0.2 > 5 && $0.1 < web.bounds.width - 20 && $0.2 < web.bounds.height - 20 }
    }
    func picture(_ name: String) async {
        guard let image = try? await web.takeSnapshot(configuration: nil), let tiff = image.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff) else { return print("no picture") }
        try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: spike + "/out/" + name + ".png"))
    }
    func pid(_ name: String) -> pid_t { web.responds(to: NSSelectorFromString(name)) ? (web.value(forKey: name) as? Int32 ?? 0) : 0 }
}
/// The scheme handler can only be set before the view exists, so it finds its page later.
@MainActor final class Files: NSObject, WKURLSchemeHandler {
    weak var page: Page?
    func webView(_ w: WKWebView, start task: WKURLSchemeTask) { page?.webView(w, start: task) }
    func webView(_ w: WKWebView, stop task: WKURLSchemeTask) {}
}

/// The trial's window is never active, so its first click has to count.
final class View: WKWebView { override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true } }

let full = NSRect(x: 0, y: 0, width: 1400, height: 900)
let quarters = [NSRect(x: 0, y: 450, width: 700, height: 450), NSRect(x: 700, y: 450, width: 700, height: 450), NSRect(x: 0, y: 0, width: 700, height: 450), NSRect(x: 700, y: 0, width: 700, height: 450)]
let sleep = { (ms: Int) async in try? await Task.sleep(for: .milliseconds(ms)) }
var window: NSWindow!

@MainActor func save(_ name: String, _ rows: [Dict]) {
    // Of a real project only sizes and times are written down.
    let rows = rows.map { row in (row["input"] as? String)?.hasPrefix("real") == true ? row.filter { !["controls", "bands", "arrows", "nodes"].contains($0.key) } : row }
    let text = "[\n" + rows.map(json).joined(separator: ",\n") + "\n]\n"
    try! text.write(toFile: spike + "/results/" + name + ".json", atomically: true, encoding: .utf8)
    print(text)
}
@MainActor func drawn(_ page: Page, _ id: Int, _ text: String, _ how: String = "call") async -> (Dict, Double) {
    let t = now()
    async let mark = page.expect("drawn", id)
    page.give(how, id, text)
    let (m, at) = await mark
    return (m, at - t)
}

@MainActor func check(_ names: [String]) async {
    var rows: [Dict] = []
    // Can a page reach anything? A listener of ours counts who comes; the page without rules is the control.
    final class Count: @unchecked Sendable { var n = 0 }
    let seen = Count(), listener = try! NWListener(using: .tcp, on: .any)
    listener.newConnectionHandler = { c in seen.n += 1; c.start(queue: .main); c.cancel() }
    listener.parameters.requiredInterfaceType = .loopback
    listener.start(queue: .main); await sleep(300)
    let tries = "const u = 'http://127.0.0.1:' + port + '/'; const x = document; fetch(u + 'f').catch(() => {}); new Image().src = u + 'i'; try { new WebSocket(u.replace('http', 'ws')) } catch {} navigator.sendBeacon(u + 'b', 'x'); try { new EventSource(u + 'e') } catch {} for (const [t, a] of [['script', 'src'], ['link', 'href'], ['iframe', 'src']]) { const e = x.createElement(t); if (t === 'link') e.rel = 'stylesheet'; e[a] = u + t; x.body.append(e) } const f = new XMLHttpRequest(); try { f.open('GET', u + 'x'); f.send() } catch {} location.href = u + 'go'"
    for (label, g) in [("none", Guard.none), ("strict", .strict), ("combine", .combine)] {
        let page = Page.make("empty", g, full); _ = await page.open()
        seen.n = 0
        _ = await page.call(tries, ["port": Int(listener.port!.rawValue)]); await sleep(1500)
        rows.append(["what": "network", "policy": label, "connections": seen.n, "refused": page.marks.filter { $0["name"] as? String == "refused" }.count])
        page.close()
    }
    listener.cancel()
    for name in names {
        for (label, g) in [("strict", Guard.strict), ("combine", .combine)] {
            let page = Page.make("trellis", g, full); _ = await page.open()
            let (m, _) = await drawn(page, 1, data(name + ".full.page"))
            rows.append(["what": "draws", "input": name.replacingOccurrences(of: "/", with: "-"), "policy": label, "controls": m["controls"] ?? -1, "bands": m["bands"] ?? -1, "arrows": m["arrows"] ?? -1, "nodes": m["nodes"] ?? -1, "failed": m["failed"] ?? -1,
                         "refused": page.marks.filter { $0["name"] as? String == "refused" }.count, "errors": page.marks.filter { $0["name"] as? String == "error" }.count])
            for bad in page.marks where ["refused", "error"].contains(bad["name"] as? String) { print("  ", bad) }
            await page.picture(name.replacingOccurrences(of: "/", with: "-") + "-" + label)
            if label == "strict" {
                for form in ["fields", "rows"] {
                    let said = parsed(await page.call("return await trial.compare(a, b)", ["a": data(name + ".full.page"), "b": data(name + "." + form + ".page")]) as? String ?? "{}")
                    if said.isEmpty { print("compare failed") }
                    rows.append(["what": "same drawing", "input": name.replacingOccurrences(of: "/", with: "-"), "form": form, "drawings": said["checked"] ?? -1, "svg_bytes": said["bytes"] ?? -1, "different": (said["different"] as? [Any])?.count ?? -1])
                }
            }
            page.close()
        }
    }
    save("check", rows)
}

@MainActor func handover(_ rounds: Int, _ names: [String]) async {
    var rows: [Dict] = [["load": load()]]
    for name in names {
        let text = data(name)
        for how in ["call", "reply", "fetch", "object"] {
            let page = Page.make("empty", .combine, full); _ = await page.open()
            var total: [Double] = [], parse: [Double] = []
            for id in 0..<rounds + 2 {
                if how == "reply" { _ = await page.call("spike.waits(id); return 1", ["id": id]); while page.next == nil { await sleep(2) } }
                let t = now()
                async let got = page.expect("got", id)
                page.give(how, id, text)
                let (m, at) = await got
                if id >= 2 { total.append(at - t); parse.append(m["parseMs"] as? Double ?? 0) }
                await sleep(30)
            }
            rows.append(["input": name.replacingOccurrences(of: "/", with: "-"), "bytes": text.utf8.count, "how": how, "ms": times(total), "parse_ms": times(parse)])
            page.close()
        }
    }
    rows.append(["load": load()])
    save("handover", rows)
}

@MainActor func draw(_ rounds: Int, _ names: [String]) async {
    var rows: [Dict] = [["load": load()]]
    let warmup = Page.make("empty", .strict, full); _ = await warmup.open(); warmup.close()
    for (kind, name) in names.flatMap({ [("trellis", $0)] + ($0.hasSuffix("rows.page") ? [("react", $0)] : []) }) {
        let text = data(name)
        var opened: [Double] = [], cold: [Double] = [], both: [Double] = [], parts: [String: [Double]] = [:], warm: [Double] = [], last: Dict = [:]
        for _ in 0..<rounds {
            let page = Page.make(kind, .strict, full)
            let o = await page.open()
            let (m, t) = await drawn(page, 1, text)
            opened.append(o); cold.append(t); both.append(o + t); last = m
            for k in ["parseMs", "unpackMs", "drawMs", "paintMs"] { if let v = m[k] as? Double { parts[k, default: []].append(v) } }
            page.close(); await sleep(60)
        }
        let page = Page.make(kind, .strict, full); _ = await page.open()
        for id in 0..<rounds + 3 { let (_, t) = await drawn(page, id, text); if id >= 3 { warm.append(t) }; await sleep(30) }
        page.close()
        rows.append(["page": kind, "input": name.replacingOccurrences(of: "/", with: "-"), "bytes": text.utf8.count, "open_ms": times(opened), "first_draw_ms": times(cold), "open_and_draw_ms": times(both), "draw_again_ms": times(warm), "parts_ms": parts.mapValues(times), "nodes": last["nodes"] ?? -1])
    }
    rows.append(["load": load()])
    save("draw", rows)
}

@MainActor func memory(_ rounds: Int, _ names: [String]) async {
    var rows: [Dict] = [["load": load()]]
    // kind, page, data, how many
    var plans: [(String, String?, Int)] = [("empty", nil, 1), ("empty", nil, 4)]
    for n in names { plans += [("trellis", n, 1), ("trellis", n, 4)] }
    if let n = names.first(where: { $0.hasSuffix("rows.page") }) { plans += [("react", n, 1), ("react", n, 4)] }
    for (kind, name, count) in plans {
        var web: [Double] = [], gpu: [Double] = [], net: [Double] = [], host: [Double] = [], pids = Set<pid_t>()
        for _ in 0..<rounds {
            var pages: [Page] = []
            for i in 0..<count {
                let page = Page.make(kind, .strict, count == 1 ? full : quarters[i]); _ = await page.open(); pages.append(page)
                if let name { _ = await drawn(page, 1, data(name)) }
            }
            await sleep(2500)
            let own = Set(pages.map { $0.pid("_webProcessIdentifier") }); pids = own
            web += own.map(footprint)
            gpu.append(footprint(pages[0].pid("_gpuProcessIdentifier"))); host.append(footprint(getpid()))
            let store = pages[0].web.configuration.websiteDataStore, sel = NSSelectorFromString("_networkProcessIdentifier")
            if store.responds(to: sel) { net.append(footprint(store.value(forKey: "_networkProcessIdentifier") as? Int32 ?? 0)) }
            pages.forEach { $0.close() }; await sleep(800)
        }
        rows.append(["page": kind, "input": name?.replacingOccurrences(of: "/", with: "-") ?? "", "views": count, "web_processes": pids.count, "web_each_mb": times(web), "gpu_mb": times(gpu), "network_mb": times(net), "host_mb": times(host)])
        print(json(rows.last!))
    }
    rows.append(["load": load()])
    save("memory", rows)
}

@MainActor func select(_ rounds: Int, _ name: String) async {
    var rows: [Dict] = [["load": load()]]
    let half = [NSRect(x: 0, y: 0, width: 900, height: 900), NSRect(x: 900, y: 0, width: 500, height: 900)]
    let a = Page.make("trellis", .strict, half[0]), b = Page.make("react", .strict, half[1])
    _ = await a.open(); _ = await b.open()
    _ = await drawn(a, 1, data(name))
    _ = await a.call("await trial.open(names)", ["names": ["shell", "views"]])
    await sleep(300)
    let inA = await a.files().prefix(12)
    _ = await b.call("window.wanted = paths", ["paths": inA.map { $0.0 }])
    _ = await drawn(b, 1, data(name)); await sleep(300)
    let inB = await b.files()
    let same = inA.compactMap { f in inB.first { $0.0 == f.0 }.map { (f, $0) } }
    print("files to click:", same.count)
    await a.picture("select-a"); await b.picture("select-b")
    guard same.count > 1 else { return }
    for (label, from, to) in [("drawing to list", a, b), ("list to drawing", b, a)] {
        var asked: [Double] = [], shown: [Double] = [], wrong = 0
        for i in 0..<rounds {
            let pair = same[i % same.count], at = label == "drawing to list" ? pair.0 : pair.1, id = 1000 + i
            from.clickId = id; from.selects = []
            async let mark = to.expect("marked", id)
            let t = await from.click(at.1, at.2)
            let (m, done) = await mark
            if m["there"] as? Bool != true || from.selects.last?.0["value"] as? String != at.0 { wrong += 1 }
            shown.append(done - t); asked.append(from.selects.last?.1 ?? -1)
            await sleep(120)
        }
        rows.append(["what": label, "click_to_shown_ms": times(shown), "event_to_ask_ms": times(asked), "wrong": wrong])
    }
    // Who may set a selection?
    let f = same[0].0
    func attempt(_ what: String, _ page: Page, wait: Int = 1200, _ act: () async -> Void) async {
        await sleep(wait); page.selects = []; page.watched = []
        await act(); await sleep(250)
        rows.append(["try": what, "asked": page.selects.count, "answer": page.selects.last?.2 ?? "none", "browser_says": page.watched.joined(separator: ", ")])
    }
    let set = "combine.selection.set('trellis.file', 'made-up').catch(() => {})"
    let chip = "[...document.querySelectorAll('[data-trellis-module-id]')][0]"
    await attempt("a click through the app's queue", a) { await a.click(f.1, f.2) }
    await attempt("script calls set, no click for 1.2 s", a) { _ = await a.call(set) }
    await attempt("script dispatches a click on the drawing", a) { _ = await a.call("\(chip).dispatchEvent(new MouseEvent('click', { bubbles: true }))") }
    await attempt("script calls button.click() in the list", b) { _ = await b.call("document.querySelector('[data-path]').click()") }
    await attempt("script calls set while the other page was just clicked", a) { let g = same[1].1; b.selects = []; await b.click(g.1, g.2); _ = await a.call(set) }
    await attempt("script calls set 0.3 s after a click on nothing", a) { await a.click(890, 890); await sleep(300); _ = await a.call(set) }
    await attempt("script calls set 1.1 s after a click on nothing", a) { await a.click(890, 890); await sleep(1100); _ = await a.call(set) }
    await attempt("an event handed to the view itself, as Combine's agent tools do", a) { a.web.mouseDown(with: a.mouse(.leftMouseDown, f.1, f.2)); a.web.mouseUp(with: a.mouse(.leftMouseUp, f.1, f.2)) }
    _ = await a.call("addEventListener('click', (e) => e.stopImmediatePropagation(), true)")
    await attempt("a click that the page hides from every later listener", a) { await a.click(f.1, f.2) }
    window.makeFirstResponder(b.web)
    _ = await b.call("document.querySelector('[data-path]').focus()")
    await attempt("Enter through the app's queue", b) {
        for kind in [NSEvent.EventType.keyDown, .keyUp] {
            NSApp.postEvent(NSEvent.keyEvent(with: kind, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)!, atStart: false)
        }
    }
    rows.append(["load": load()])
    save("select", rows)
}

@main struct Main {
    static func main() {
        setvbuf(stdout, nil, _IOLBF, 0)
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        _ = ProcessInfo.processInfo.beginActivity(options: [.userInitiated, .latencyCritical], reason: "measuring")
        window = NSWindow(contentRect: NSRect(x: 60, y: 60, width: 1400, height: 900), styleMask: [.titled], backing: .buffered, defer: false)
        window.title = "Combine 554 trial"; window.isReleasedWhenClosed = false
        window.orderBack(nil)
        // The user's clicks and keys pass here before any view has them; an event handed to a view directly doesn't.
        NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .keyDown]) { event in
            guard event.windowNumber == window.windowNumber else { return event }
            var view = event.type == .keyDown ? window.firstResponder as? NSView : window.contentView?.superview?.hitTest(event.locationInWindow)
            while let v = view, !(v is WKWebView) { view = v.superview }
            Page.all.first { $0.web === view }?.real = now()
            return event
        }
        Task { @MainActor in
            let block = #"[{"trigger":{"url-filter":".*"},"action":{"type":"block"}},{"trigger":{"url-filter":"^spike-page://"},"action":{"type":"ignore-previous-rules"}},{"trigger":{"url-filter":"^data:"},"action":{"type":"ignore-previous-rules"}},{"trigger":{"url-filter":"^blob:"},"action":{"type":"ignore-previous-rules"}},{"trigger":{"url-filter":"^about:"},"action":{"type":"ignore-previous-rules"}}]"#
            Page.rules = try! await WKContentRuleListStore.default().compileContentRuleList(forIdentifier: "spike554", encodedContentRuleList: block)
            let rest = Array(args.dropFirst(3))
            switch args[2] {
            case "check": await check(rest)
            case "handover": await handover(Int(rest[0])!, Array(rest.dropFirst()))
            case "draw": await draw(Int(rest[0])!, Array(rest.dropFirst()))
            case "memory": await memory(Int(rest[0])!, Array(rest.dropFirst()))
            case "select": await select(Int(rest[0])!, rest[1])
            default: fatalError("scenario")
            }
            exit(0)
        }
        app.run()
    }
}
