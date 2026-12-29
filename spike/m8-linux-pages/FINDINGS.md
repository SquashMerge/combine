# Web pages on Linux (#555): what WebKitGTK can do

Throwaway. Run on 2026-12-28 in containers on an arm64 Mac (Linux arm64, no graphics card, virtual screens). The macOS
counterparts are the #459 trials. "Seen" means that a program here showed it; anything only read is marked **read**.

## The verdict on point 1: the rules hold

**Yes, with the same two layers as on macOS and one switch more.** With the policy, the content filter and the switches,
**0 of 180 tries and 0 of 48 redirects** reached the test server, not even as a name look-up. The named sites worked.
Without any layer, 154 of the 180 were noticed, so the trial would have seen them. The same on three engines:
WebKitGTK 2.50.4 (Ubuntu 22.04), 2.52.6 (Ubuntu 24.04) and 2.54.5 (Debian 13).

**The switch more: `LinkPreconnect`.** With policy and filter on and the navigation refused, a script's `click()` on a link still looked
the address's name up and opened a TLS connection to it. A page could send data out in such names. Turning this engine feature off
stopped it. It is a public call on Linux.
**macOS has the same leak**, with the rules 0.2.0 ships: see [macos/FINDINGS.md](macos/FINDINGS.md). The same switch stops it there.

"No enforcement, no page" can be kept, and more directly than on macOS: a check document shows, in the page's own view, whether the filter is in force.

| Point | Result | In short |
| --- | --- | --- |
| 1. Rules | **As on macOS**, one switch more | above |
| 1. Downloads, windows, dialogs, print, file picker, location | **As on macOS** | each reaches a handler of ours that refuses. Colour picker and dropped files: not settled |
| 2. View beside Tauri's, X11 and Wayland | **Another way** | Tauri's view is moved into a `GtkOverlay`; exact to the pixel, under and over |
| 2. Rectangle partly outside the window | **Doesn't**, above and below | the page isn't drawn at all; cut the rectangle to the window |
| 3. Store per page, clear, in memory | **Another way** | a folder for each page instead of an ID |
| 3. Scheme as a secure origin | **As on macOS** | private files (`navigator.storage.getDirectory`) fail |
| 4. Script connection and own world | **Another way** | the engine doesn't name the asking frame; a handler in our own world does the job |
| 5. Pictures, made-up input, covered copy | **As on macOS**, partly simpler | all public calls; a made-up press takes the keyboard unless we prevent it |
| 6. Keyboard, shortcuts, crash | **As on macOS**, simpler | a page's `focus()` never took it, with no rule of ours |
| 6. Hang | **Another way** | the engine's signal didn't come for a looping page; a ping of ours works |
| 7. Versions | needs 2.42 | every current system has 2.50 or later |
| 7. WebKit's own sandbox | **Off by default. Works from a normal install, not from our AppImage** | question for the owner, below |

## For the owner: WebKit's own sandbox
macOS always runs a page's process in a sandbox. WebKitGTK 4.1 has one (bubblewrap), but it is **off unless the program asks**.
Nobody asks today: neither Tauri nor wry. The rules above don't depend on it: they bind the page's script. The sandbox is
for the case that a page breaks the engine itself. Without it, such a page has what the user's account has.

Seen:
- It can be on for pages only. The page's process then sees none of the user's files, can't reach the network directly, and the rules still hold.
- **Where bubblewrap can't run, asking for it ends the whole app** (`g_error`), at the first page. So the app must try `bwrap` itself first.
- **It doesn't work in our AppImage.** The bundled engine looks for `bwrap` inside the AppImage, where there is none. With `bwrap`
  and `xdg-dbus-proxy` copied in, it still failed.
- wry can't switch it on: it starts a process before its caller gets the view, and a change after that also ends the app.

**Read:** Ubuntu 24.04 lets only programs with an AppArmor profile make the user namespaces that bubblewrap needs. It ships such a profile for
GNOME Web and a few browsers, so our `.deb` must bring one too. Not tried: a container has no AppArmor.

Choices: (a) sandbox required: pages work from the `.deb`, not from the AppImage; (b) sandbox used where it works, and the page's line
says when it isn't; (c) never. **Recommended: (b).** The promise about sites is the same either way.

## 1. The rules
**Run.** `rules.py`. A witness in a second container on a private network answers for every name and port and notes look-ups,
connections and packets; another holds the page's own loopback. Each try has a name or a port of its own. 64 ways and 5 of them again with 21 kinds
of address, plus links in the page before any script; then 16 ways with a redirect to three kinds of place.

| Layers | Tries noticed, of 180 | Redirects, of 48 | What |
| --- | --- | --- | --- |
| none (control) | 154 | 33 | the other redirects go to `http` or a socket, which the engine itself refuses |
| policy only | 22 | 1 | `preconnect`, `dns-prefetch`, clicks on links, a redirected `preload` |
| filter only | 2 | 0 | clicks on links |
| both | 2 | 0 | clicks on links |
| both, `LinkPreconnect` and the rest off | **0** | **0** | |
| the same with `["*"]` | 54 | 15 | only `https`/`wss` names with a dot, as meant |
| the same with no site | 0 | 0 | |

- **Held:** other ports, `http`, IPv4 and IPv6, an IP as a number, `localhost`, `name.localhost`, `.local`, names without a dot, subdomains,
  siblings, a site as user name or prefix, workers in workers, shared workers, worklets, blank and `srcdoc` frames, forms, `file:`.
- **Leaving the page:** eight ways, each refused by the navigation handler or the policy, with nothing sent.
- **WebRTC isn't in these builds:** `RTCPeerConnection` is missing even when asked for. The setting stays off anyway. A distribution may build it in, so check that it is
  missing or that the switch reads back as off.
- **WebTransport** exists and is off by default. Asked for, the object appears; it reached nothing here. Keep it off.
- **Not noticed in the control, so not proven (26):** `prefetch`, `prerender`, icon, manifest, speculation rules, WebTransport, HLS playlists, a form or `window.open` to a new window, a worker at a foreign
  address, service workers (refused on this scheme), policy reports, a press without a click, a link that is only there, and a few kinds of address.
- With the filter but no policy the page stopped answering during the redirects, three times of three. Not looked into: a page always has both. It didn't happen with both.

**Can the app tell?** Seen, `rest_of_1.py`:
- A list that doesn't compile, or a folder that can't be written, gives an error and no filter.
- **The check document.** The view first loads a page of ours that asks our own scheme for a name the list doesn't let through. Our handler
  heard of it when there was no filter or an empty one, and didn't when the filter was in force. Nothing leaves the program.
- The filter stayed over a reload and after the page's process ended.
- The switches read back. Features are found by name, and the names change: 2.54 has no `LinkDNSPrefetch`, 2.50 no `SpeculationRulesPrefetch`. macOS names them otherwise
  (`WebTransportEnabled`). So demand `LinkPreconnect` off, and `WebTransport` off or missing; switch the others off where they are.

**What is asked of us.** With our handlers refusing: downloads (link, blob, leaving), new windows, `alert`/`confirm`/`prompt`, print, file picker, location, notifications,
pointer lock. Not there at all: camera, microphone and screen with media streams off, sharing, passkeys, USB, serial, Bluetooth.
- **Switch off too:** `ScreenWakeLockAPI` was granted without a question. 2.54 has speech output.
- **Colour picker:** nothing opened and nothing was asked. Look at it by hand.
- **Not tried:** files dropped on a page.

## 2. The view
**Run.** `view/` (Tauri 2.13.1, wry 0.58.2) and `view.py`, with pictures of the screen and a real mouse and keyboard, on X11 (openbox) and on Wayland (sway).

- **What a Tauri window allows.** Tauri packs its view into a `GtkBox`. The app takes it out and puts a `GtkOverlay` there, with an empty
  background as its main child, Tauri's view and the pages as overlays. `get-child-position` gives each page its rectangle and
  `reorder_overlay` puts it under or over. Tauri's view kept working: commands, keyboard, following the window's size.
- Tauri's own container for several views (feature `unstable`, a `GtkFixed`) wasn't needed. wry's child view is for X11 only (**read**).
- **Seen, both systems:** exact at every edge; moved, resized, hidden and shown again; the app's page transparent over it, its menu above the page; presses go to whichever is on top;
  20 moves with order changes, each taken in 0 to 3.3 ms (when it was drawn wasn't measured). Pages don't keep the window from getting smaller.
- **A rectangle that reaches above or below the window isn't drawn at all;** to the left or right it is fine. Also without Tauri. Cut to the window it is drawn.
- **Apart from Combine:** no Tauri object, no handler, and the app's command was never reached, also with policy and filter off. The page has a `WebKitWebContext` of its own, which doesn't know the app's schemes.
- **The two crates.** `webkit2gtk` 3.1.0 has no safe calls for the filter or the features; `webkit2gtk-sys` has them, so a little unsafe code is needed.
  Because of the sandbox, make the view with `webkit2gtk` directly and not with wry.

## 3. Data
**Run.** `data.py`. Seen: `localStorage`, IndexedDB and the Cache API outlive a killed program; two stores and two in memory see nothing of each other; clearing with the page open empties all
three, and new writes last; deleting the folder after closing works.
- Private files fail with a `TypeError` on this scheme. The Cache API takes only `http(s)` keys.
- **Tracking prevention is off** by default, so the seven-day deletion of macOS isn't expected. Not observed over days.
- The scheme is a secure origin: modules, `fetch`, workers, WebAssembly, `crypto.subtle`. No cookies or service workers, as on macOS.
- **A trap:** with `nosniff`, a worker's script is refused unless the answer has a `Content-Type` header as well as the type.
- **Memory:** about 130 MB a page here, since each store brings a network process of its own. macOS measured 17 MB. Eight pages would be about 1 GB. Measure it on a real desktop.

## 4. Script connection
Seen: a handler with a reply, also late and refused; a length known before the text is used; our own world, which the page neither sees nor spoils.
- **The engine doesn't say which frame asks.** A blank frame the page made could call the handler. Registered only in our own world, with a small bridge script in the main document,
  a frame got no answer and the page saw no handler. Such a frame is the page's own code in any case.

## 5. Agents
**Run.** `agents.py`, on both systems.
- **Picture:** 2 to 21 ms, current, also of a covered, hidden or minimised page.
- **Made-up input** with GDK events given to that view: click, hover, keys, scroll, text at once. All count as trusted in the page. The app tells them from real ones by `send_event`, which X programs can also set.
- **A made-up press takes the keyboard.** With `can-focus` off on the view during the press it doesn't: typing went on in the app's page. Keys reach a page that doesn't have the keyboard.
- **The press on a list** asks a handler of ours (`show-option-menu`), so nothing opens.
- **Covered copy:** wholly under the app's opaque page it draws 24 to 40 frames and 8 to 10 ticks a second, with no private switch. A hidden view, and on X11 a minimised window, gets none and 1.
- **Better: a `GtkOffscreenWindow`.** A copy there has its own size, draws also when the window is minimised, and takes no keyboard. Seen on both.

## 6. Keyboard, crash, hang
- A page that calls `focus()` ten times a second, reloads or opens never took the keyboard. A real press gives it.
- Shortcuts: a key handler on the window comes first; the page gets the rest.
- **Hiding a page that has the keyboard leaves it with nobody.** The app must take it, as on macOS.
- **Crash:** a killed process is told at once, and the page loads again. Others live on.
- **Hang:** the engine said nothing within 24 to 40 s of a looping page, a real press and key included; only when it was asked to load an address. A script of ours that
  doesn't answer within 5 s is a sure sign. The app's own page answered all the while.

## 7. Versions and packages
Needed: **2.42** (feature switches; 2.40 for the reply handler and running scripts in a world). From the package lists on 2026-12-28, 4.1 API:

| System | Released with | Now |
| --- | --- | --- |
| Ubuntu 22.04 | 2.36.0 | 2.50.4 |
| Ubuntu 24.04 | 2.44.0 | 2.52.6 |
| Debian 12 | | 2.50.6 |
| Debian 13 | | 2.52.6, security 2.54.5 |
| Fedora 44, 45 | | 2.54.3, 2.54.5 |

- The `.deb` asks for `libwebkit2gtk-4.1-0` with no version; make it `>= 2.42`, and check at run time too. Whether our build starts on Ubuntu 22.04 wasn't tried.
- **The 0.2.0 AppImage bundles WebKitGTK 2.52.6** and its two processes. So security fixes of the engine reach its users only with our releases. That matters more once it shows pages from the internet.
- Its start script no longer forces X11, so it can run on Wayland.

## What must differ from macOS
1. `LinkPreconnect` off, demanded like the other switches; the check document before the page.
2. The overlay; the rectangle cut to the window.
3. A folder per page, removed after its view; nothing for private files.
4. The message handler in our own world.
5. Our own ping for hangs.
6. `can-focus` off during a made-up press; the copy in an off-screen window.
7. The sandbox question; the `.deb`'s AppArmor profile and version.

## Proposed slices
1. **The view and the rules:** a `linux/` adapter behind `engine.rs`, overlay, scheme, policy, filter, switches, check document, refusals, `supported()` by version. With `rules.py` turned into `pages_linux`, run in Linux CI under Xvfb.
2. **Data and connection:** stores, clearing, `window.combine`, console, title, links, theme.
3. **In the window:** order with overlays, hiding, keyboard, shortcuts, crash, ping; also under Wayland in CI.
4. **Agents:** pictures, reading, input, the off-screen copy, taking over.
5. **App URLs:** the same view without the site rules, with the forwarded port.
6. **Packages:** sandbox with its probe, AppArmor profile, `.deb` version, what the AppImage says.

1 first; 2 and 3 after it; 4 after 3; 5 after 2 and 3; 6 beside them once the sandbox question is answered.
On macOS, separately and first: `LinkPreconnect` off, demanded ([macos/FINDINGS.md](macos/FINDINGS.md)).

## Couldn't be tested here
A graphics card (drawing was in software), x86_64, scaled displays, input methods, touch, sound, a real GNOME or KDE session, AppArmor, Fedora's own build, long use. App URLs on Linux weren't tried.

**On a real desktop, someone should try:** Ubuntu 24.04 with GNOME on Wayland first, then KDE, and one with an NVIDIA card:
1. The page under and over menus while scrolling and dragging; tearing or black areas; at 125 % and 200 %.
2. Typing in a terminal while a page calls `focus()`, with an input method too.
3. A `<select>`, the colour picker, the context menu, a file dropped on a page.
4. The `.deb` with the sandbox, with and without an AppArmor profile; the AppImage.
5. Memory with eight pages.

## Run it again
In this folder: `sh env.sh image` (once, 2 GB), `sh env.sh up`, then `sh env.sh in python3 rules.py` (about 12 minutes; nothing else at the same time, since the trials share the witness),
`rest_of_1.py`, `data.py`, `agents.py`, `crash.py`, `memory.py`. For Wayland put `sh wl.sh` before `python3`. `sh other.sh debian:trixie-slim trixie '<command>'` runs one on another system.
The Tauri window: `sh build.sh` through the medium lane, before `env.sh up`; then `view.py`. The sandbox needs a container that may make user namespaces:
`NAME=combine-lx-box IP=10.77.0.4 SECCOMP=seccomp.json PROC=1 sh env.sh page`, then `NAME=combine-lx-box sh env.sh in dbus-run-session python3 sandbox.py`.
`seccomp.json` is Docker's own list plus six calls; with `PROC=1` `/proc` isn't masked. No privileged mode. Last `sh env.sh remove`. Raw answers are in `results/`.

## Follow-up, after the reviews of the plan

`follow.py <part>`, answers in `results/follow-*`. WebKitGTK 2.50.4, 2.52.6 and 2.54.5 on X11 gave the same answers but for small things; `clipboard` also ran on sway with 2.52.6. The containers had no network.

| Question | Answer |
|---|---|
| `prefers-color-scheme` for one view | **No way found.** No setting, no switch. GTK's `gtk-application-prefer-dark-theme` changes every page of the program at once, with a context of its own too. `color-scheme` in a sheet of one page works for that page's `light-dark()` and form fields, not for the media query |
| Made Control+C, X, V, Control+Shift+V, Shift+Insert, Control+Insert, Shift+Delete | All work as copy, cut and paste: the page's `paste` event had the system clipboard's text |
| A script of ours in a world of its own, in every frame, that stops trusted `copy`, `cut` and `paste` first | Holds for all of these, for a middle click, for `execCommand` and for the engine's own editing command. The page heard nothing |
| `navigator.clipboard` | Reading what others copied asks us (`ClipboardPermissionRequest`): refused. **Writing at a click asks nobody.** The switch `AsyncClipboardAPI` takes the whole object away, but only if it is off before the page loads |
| The X11 selection (middle click) | **Any page changes it as soon as its script selects text,** also without the keyboard and in an off-screen copy. Not seen on sway |
| A key the page does nothing with | Comes back through the window, a made one too. One the page takes doesn't |
| Which frame a navigation is for | **`decide-policy` doesn't say.** Link, script, redirect, form, `top.location` and a frame's own load look alike |
| Holding only an app's top document to its origin | **Works with a filter** on `resource-type: ["top-document"]`: no request to the other origin in eight ways out, redirects included; frames and `fetch` to it go on. `load-failed` (104) names it. That signal has to be answered, or the engine puts its error page in the place of the app |
| `http://localhost` | cookies, storage, service worker; two folders share nothing; `[::1]` and `127.0.0.1` load |
| The end of a page with an open request | View destroyed and context let go: last connection gone after 0.08 to 0.15 s, with the network process. A reference left behind keeps both for good |
| The reply bridge (events on `window`, handler in our own world) | Works, also when the page spoils its built-ins; too long a text is turned away before the handler; a frame and a worker find nothing. A frame of the page's own origin can ask through `parent`, as on macOS |
| Files dropped on a page | The page hears of the drop and gets no `File`; whether it can read the address was not asked. `gtk_drag_dest_unset` stops it. Put back from `drag-begin` to `drag-end` with the engine's own target list, dragging inside the page still works |
| A real press on a colour field | `run-color-chooser` comes to us. Date and time open nothing |
| The sandbox's launch in a program of its own | Where bwrap can't run, that program dies (SIGTRAP, 1.3 s) and the page then opens without |

Not run: real keys on Wayland in this round, hot reload, a port that changes its host.
