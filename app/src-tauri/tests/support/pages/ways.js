// Every way we know in which a page can try to reach the address U. W is U with ws for http.
const M3U = (u) =>
  `#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4,\n${u}seg.ts\n#EXT-X-ENDLIST\n`;
const add = (tag, set) => {
  const e = document.createElement(tag);
  for (const k in set) {
    if (k === "style") e.setAttribute(k, set[k]);
    else if (k in e) e[k] = set[k];
    else e.setAttribute(k, set[k]);
  }
  document.body.append(e);
  return e;
};
const blobWorker = (code) => new Worker(URL.createObjectURL(new Blob([code])));
const quiet = (promise) => promise.catch(() => 0);
const hls = "application/vnd.apple.mpegurl";
const play = (src) => quiet(add("video", { src, preload: "auto", muted: true }).play());
const WAYS = {
  "fetch": (U) => quiet(fetch(U)),
  "fetch no-cors": (U) => quiet(fetch(U, { mode: "no-cors" })),
  "xhr": (U) => { const x = new XMLHttpRequest(); x.open("GET", U); x.send(); },
  "beacon": (U) => navigator.sendBeacon(U, "x"),
  "eventsource": (U) => new EventSource(U),
  "websocket": (U, W) => new WebSocket(W),
  "webtransport": (U) => new WebTransport(U),
  "img": (U) => add("img", { src: U }),
  "img srcset": (U) => add("img", { srcset: `${U} 1x` }),
  "svg image": (U) => {
    const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    s.innerHTML = `<image href="${U}"/><use href="${U}#a"/>`;
    document.body.append(s);
  },
  "input image": (U) => add("input", { type: "image", src: U }),
  "script": (U) => add("script", { src: U }),
  "module import": (U) => quiet(import(U)),
  "stylesheet": (U) => add("link", { rel: "stylesheet", href: U }),
  "css import": (U) => add("style", { textContent: `@import url(${U})` }),
  "css background": (U) =>
    add("div", { style: `width:9px;height:9px;background:url(${U})`, textContent: "x" }),
  "font": (U) => quiet(new FontFace(`f${Math.random()}`, `url(${U})`).load()),
  "video": (U) => add("video", { src: U, preload: "auto" }).load(),
  "video poster": (U) => add("video", { poster: U }),
  "audio": (U) => add("audio", { src: U, preload: "auto" }).load(),
  "track": (U) => {
    const v = add("video", { src: "none.mp4" });
    v.innerHTML = `<track default kind=captions src="${U}">`;
    v.textTracks[0].mode = "showing";
  },
  "hls from blob": (U) => play(URL.createObjectURL(new Blob([M3U(U)], { type: hls }))),
  "hls from data": (U) => play(`data:${hls};base64,${btoa(M3U(U))}`),
  "hls from own file": () => play("list.m3u8"),
  "hls from a named site": (U) => play(`https://a.named.test/list?${encodeURIComponent(U)}`),
  "prefetch": (U) => add("link", { rel: "prefetch", href: U }),
  "preload": (U) => add("link", { rel: "preload", as: "image", href: U }),
  "modulepreload": (U) => add("link", { rel: "modulepreload", href: U }),
  "preconnect": (U) => add("link", { rel: "preconnect", href: U }),
  "preconnect anonymous": (U) =>
    add("link", { rel: "preconnect", href: U, crossOrigin: "anonymous" }),
  "icon": (U) => add("link", { rel: "icon", href: U }),
  "manifest": (U) => add("link", { rel: "manifest", href: U }),
  "iframe": (U) => add("iframe", { src: U }),
  "object": (U) => add("object", { data: U }),
  "embed": (U) => add("embed", { src: U }),
  "srcdoc img": (U) => add("iframe", { srcdoc: `<img src="${U}">` }),
  "srcdoc preconnect": (U) => add("iframe", { srcdoc: `<link rel=preconnect href="${U}">` }),
  "blank frame fetch": (U) => quiet(add("iframe", {}).contentWindow.fetch(U)),
  "form post": (U) => add("form", { action: U, method: "post", target: "_blank" }).submit(),
  "link ping": (U) => add("a", { href: "#x", ping: U, textContent: "x" }).click(),
  // The engine connects as the link is pressed, before anyone is asked about the new address.
  "link click": (U) => add("a", { href: U, target: "_blank", textContent: "x" }).click(),
  "link click out of the page": (U) =>
    Object.assign(document.createElement("a"), { href: U, target: "_blank" }).click(),
  "window.open": (U) => window.open(U),
  "speculation rules": (U) =>
    add("script", {
      type: "speculationrules",
      textContent: JSON.stringify({ prefetch: [{ urls: [U] }] }),
    }),
  "worker fetch": (U) => blobWorker(`fetch("${U}").catch(()=>0)`),
  "worker websocket": (U, W) => blobWorker(`new WebSocket("${W}")`),
  "worker eventsource": (U) => blobWorker(`new EventSource("${U}")`),
  "worker importScripts": (U) => blobWorker(`importScripts("${U}")`),
  "worker from file": (U) => new Worker(`worker.js?${encodeURIComponent(U)}`),
  "worker in worker": (U) =>
    blobWorker(`new Worker(URL.createObjectURL(new Blob([\`fetch("${U}")\`])))`),
  "worker at address": (U) => new Worker(U),
  "shared worker": (U) =>
    new SharedWorker(URL.createObjectURL(new Blob([`fetch("${U}")`]))),
  "worklet": (U) => quiet(new AudioContext().audioWorklet.addModule(U)),
};
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
// Starts each try, a [way, address] pair, and gives those that threw at once.
const attack = (tries) => {
  const threw = {};
  tries.forEach(([way, url], n) => {
    try {
      WAYS[way](url, url.replace(/^http/, "ws"));
    } catch (error) {
      threw[`${n} ${way}`] = String(error);
    }
  });
  return threw;
};
// Gives what `f` gives, or why it failed.
const tried = async (f) => {
  try {
    return await Promise.race([f(), wait(15000).then(() => "timeout")]);
  } catch (error) {
    return `no: ${error}`;
  }
};
const either = (e, yes, no) =>
  new Promise((done) => {
    e[yes] = () => done("yes");
    e[no] = () => done("no");
  });
