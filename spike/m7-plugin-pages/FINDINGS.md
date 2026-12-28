# 554, trial of plugin pages: findings

Run on 2026-12-28 on an Apple M5 Pro (18 cores, 64 GB, macOS 27.2). Trellis's code was its `main` at
`f97043081e7a`. **Advice: go on, with the changes listed under "What the design should change".**

## Short answers

1. **Does the drawing run isolated? Yes, unchanged.** Trellis's own files draw in a page with `default-src 'none'`, no
   network, no inline script and no `eval`. About 100 lines of ours replace its controller.
2. **Data.** A real answer for 1,416 files is 1.56 MB. That is 1.6 times the result limit and 78% of the
   command-output limit. A loader cuts it to 120 KB and **every one of 84 drawings came out the same**. From data in
   the app to a picture takes 45 ms (61 ms with made-up data of that size).
3. **Memory.** One view that fills the window: 76 MB for its process. Four at a quarter of the window: 48 MB each, 193 MB together.
4. **Click to change in the other view: 15 ms, slowest 29 ms.** Back: 14 ms, slowest 21 ms. The app can tell a real
   click from a scripted one, but not what the user meant by it.
5. **React:** 226 KB (70 KB gzipped), first picture 35 ms after the data, 30 MB.

| Good enough? | Asked | Found |
| --- | --- | --- |
| Drawing after the data | 1 s | 45 to 63 ms with short rows; 155 ms at most with the whole answer |
| Selection shown | 100 ms | 29 ms at most |
| Limits that grow | up to 5 times | data: none, if the loader trims. Plugin files: one file 3.5 times, all files 1.3 times |

## How far to trust the numbers

- Timings are 15 a case, clicks 40, memory 4, on a quiet Mac (load 2 to 4) that held the large lease; the small lane was
  free at the start and at the end. Every number is **median / slowest**.
- **Exception:** the real command's time comes from 6 calls only, as agreed, with the load near 30.
- The window was behind the others and never active. The hidden-window check was off by the private key Combine already
  uses for an agent's copy. "Shown" means two animation frames after the change, not light on a screen.
- Clicks were made-up events on this app's own queue. No hand and no real mouse was used.
- Our test host is Swift, not Combine: Combine's window, its React page, the daemon's socket and SSH are **not** in any number.
- `real` is Trellis's answer for its own code; only sizes and times of it are written down. `large` is made up at the
  same size, `small` has 110 files, `xl` 5,700.

## 1. The drawing in an isolated page

17 files, 1.36 MB: Pele 712 KB, three fonts 437 KB, Trellis's scripts and styles the rest.

- **No change to Trellis's code.** Both policies drew without an error or a refused request: the strict one above, and
  the one agents' pages have.
- **What we wrote instead of `architecture.js`** (`pages/trellis/page.js`): choices kept in memory, data from
  `combine.data`, clicks to `combine.selection`, and unpacking of the short rows. The scripts load in the order
  `herdr-mod/web-scripts.mjs` gives, plus `index-pin.js` and `architecture-app-columns.js` for the view of all apps.
- **Fonts first.** The drawing measures text in Inter, which nothing had loaded yet. The page asks for it before it says it is ready.
- **No network.** A page made 10 kinds of attempt to reach a listener of ours. Without rules 8 connections came; with
  either policy none did. WebRTC and DNS lookups weren't tried.
- **Left out:** the inspector, the review panel and the row of hidden layers. The inspector reads
  `/api/architecture/details` in pages on each click, which this page can't (see "What the design should change").

## 2. Data

**Sizes and Combine's limits** (result 983,040 bytes, output 2,000,000 bytes, heap 16 MiB, 10 s):

| Loader | real: result | of the limit | heap | time, ms | xl (5,700 files) |
| --- | --- | --- | --- | --- | --- |
| whole answer | 1,559,544 | **1.59, refused** | 6 MiB | 14.8 / 15.4 | 5.99 MB, heap 22 MiB: fails |
| only the fields used | 539,302 | 0.55 | 5 MiB | 9.9 / 10.7 | 2.26 MB, heap 17 MiB: fails |
| **short rows** | **120,338** | **0.12** | **5 MiB** | **7.9 / 8.6** | 476 KB, heap 16 MiB: just runs |
| `--gzip`, unpacked in the loader, short rows | 120,338 | 0.12 | 7 MiB | 175 / 178 | heap 22 MiB: fails |

The heap is the smallest limit, in whole MiB, at which two runs succeed. The xl answer never gets as far as a loader
today: at 6 MB the command is stopped for its output.

**What the drawing needs of a file:** path, language, source set, layer, app, why it is excluded, the count of functions
(measured, production, test), and six numbers where there are functions. Not needed: the three hashes, `sid`, `fanIn`,
`exits` and most of `halstead`; of the external packages, only those with a layer. `sid` may be empty, since a path is
unique in its source set.

**The check:** the page's markup from the whole answer and from the trimmed one, for all 7 "Color by" choices, all apps
and each app, with bands closed, two open, and all open with hidden layers. 0 of 84 differed (real), 0 of 84 (large),
0 of 63 (small). The file's id was compared without `sid`. "sum" and "mean" are other answers of the command and weren't tried.

**Each step by itself, ms:**

| Step | small | large | real |
| --- | --- | --- | --- |
| Trellis's command, starting it included | not measured | not measured | 207 to 268 (4 calls); `--gzip` 240 and 254 (2 calls) |
| Combine's runner around a command (`cat` of the same bytes) | 1.0 / 4.8 | 1.6 / 2.2 | 1.4 / 1.8 |
| Loader, short rows | 1.2 / 1.3 | 8.3 / 8.8 | 7.9 / 8.6 |
| Reading the result as JSON in Rust, as the daemon's check does | 0.04 / 0.07 | 0.33 / 0.41 | 0.30 / 0.34 |
| Hand-over to the page, parsed | 0.22 / 0.39 | 0.85 / 1.01 | as large |
| Hand-over to picture, first time | 41 / 44 | 61 / 63 | 45 / 46 |
| The same, drawn again | 19 / 28 | 36 / 42 | 30 / 35 |
| Opening the page before that | 59 / 62 | 59 / 63 | 59 / 65 |

So the command is most of the wait. From click to a new picture with a run of the loader is about 0.3 s, added up from
these and not measured as a whole. It leaves out the daemon's scheduler and the way from host to app.

**Ways to hand it over,** 1.58 MB: one text as an argument of an injected call 2.3 / 2.6 ms, one text as the answer to a
message 1.9 / 2.1, a fetch from the page's own address 2.2 / 2.6. The same as an object that WebKit converts: 31 / 33.
At 6 MB a text takes 6 ms and an object 127. So a text, parsed in the page. The whole answer also draws slower, 124 ms against 45.

**`--gzip`.** The engine has no `atob`, `TextDecoder` or gunzip. A loader can bring its own (5.9 KB with `fflate`), for
175 ms where the plain answer takes 8. In Rust, base64 and gunzip take 1.5 / 1.7 ms; that would be an option of a CLI
source, with a limit on the unpacked size. It saves neither heap nor limit, since the loader still parses the whole
answer. The command and the loader run on the same machine, so there is nothing to win. **Leave it out.**

**Would Trellis have to offer a smaller form?** Not to start. For larger projects, yes: at 1,101 bytes a file the
output limit is reached near **1,800 files**, and Trellis itself has 1,416. With short rows from Trellis the
result limit holds to about 11,700 files (from xl's 83 bytes a file). Only the fields used, in today's shape, reach about
2,500. That is the issue to file: *a form of the architecture answer without what the drawing doesn't read, best as rows.*

## 3. Memory, MB

| | Views | A page's process | All of them | Graphics | Network | Our host |
| --- | --- | --- | --- | --- | --- | --- |
| empty page | 1 | 15.8 / 15.8 | 16 | 15 | 4 | 22 |
| empty page | 4 | 12.1 / 12.1 | 48 | 15 | 4 | 22 |
| Trellis | 1 | 75.8 / 76.2 | 76 | 18 | 4 | 21 |
| Trellis | 4 | 48.3 / 49.1 | 193 | 18 | 4 | 22 |
| React | 1 | 30.4 / 30.4 | 30 | 16 | 4 | 22 |
| React | 4 | 25.7 / 28.8 | 103 | 16 | 4 | 21 |

Large made-up data, short rows, 2.5 s after drawing; the system's "footprint". Each view has a store of its own and so a
process of its own. One view was 1400 by 900 points, each of four 700 by 450; that and what else makes one view dearer
wasn't taken apart. Eight Trellis views would be near 400 MB by the four's figure, or 600 MB at full size: an estimate.

## 4. Selection between two views

From the release of the button to the other view's changed frame, through the host: drawing to list 15.0 / 29.0 ms, list
to drawing 13.8 / 20.9 ms, 40 clicks each, none wrong. The page's request reached the host 0.6 / 2.1 ms after the last
click event. Most of the rest is waiting for frames. Under a load near 30 the slowest of 6 was 71 ms.

**Who gets through** (the app looks at the events of its own queue, per view, within 1 s):

| Try | Host | WebKit calls it |
| --- | --- | --- |
| A click, or Enter, through the app's queue | taken | real |
| Script calls `set`; dispatches a click; `button.click()` | refused | scripted |
| Script calls `set` while the *other* page was just clicked | refused | |
| An event handed to the view itself, as Combine's agent tools do | refused | **real** |
| Script calls `set` 0.3 s after a click on an empty place | **taken** | |
| The same after 1.1 s | refused | |

- **The app's own events are the better sign.** `isTrusted` says "real" for an agent's click too. Read in a script world
  of ours, where the page can't change it, it does tell the page's own scripted clicks apart, also when the page hides the click.
- **What stays open:** within the second after any real click a page can set any value it may set. So the check says "the
  user is using this page", not "the user chose this". The value has to be harmless by itself, as the design has it.
- **Count the release of the button too.** With the press alone, a press held for over a second would be refused.

## 5. React

React 19.3.1, one component file, 300 rows: `app.js` is 225,117 bytes, over today's 204,800 a file. Opening 45 / 50 ms,
first picture 35 / 42 ms after the data, again 10 / 24 ms. The hooks for data and selection are 3 lines on
`useSyncExternalStore`, so the package can wait. A bundler's `<script type="module" crossorigin>` works as it is.

## What surprised me

- The drawing needs 8% of the answer.
- Handing over an object costs 14 to 21 times what the same text costs (making the object in the host included).
- The engine reported the whole xl answer, which needs 22 MiB, as "not JSON" and not as `memory_limit`. An author would look in the wrong place.
- A text source gives a loader `{ text }`, not a string.

## What the design should change

1. **Data limits stay.** Strike "larger, sent in parts". Say that a loader trims, with short rows as the example.
2. **Plugin files:** 1,000,000 bytes a file (4.9 times) and 3,000,000 in all (2.9 times) are enough; not 10 MiB.
   All scripts, styles and fonts of Trellis's web app are 48 files and 1.97 MB. The limit of 64 files can stay, just.
3. **Hand over text,** by an injected call or the answer to a message, never an object.
4. **"Building" is an answer.** Until its view is computed, Trellis answers at once with `state: building` and `retryAfterMs`; that took
   over a minute the first time, and the first finished answer 8.4 s, over the 8 s a command has. So the loader has
   to pass "building" on, the page shows it, and something must run the loader again soon. Say what: `combine.refresh()`
   from a timer needs a rule, since no click comes before it.
5. **More data on a click** as designed replaces the whole value. A click for one file's details would fetch and draw the
   architecture again, about 0.3 s, and the loader would have to return both. Good for another panel that follows the
   selection (a sequence, details); wrong for Trellis's paged inspector. Make those panels of their own.
6. **Selection check:** the app's own events, press and release, of that view. Say plainly that it doesn't prove what was
   clicked. Agents' clicks don't count as the user's by this sign, so their copy needs its own way through.
7. **Memory:** the limit of 8 loaded pages is about 400 to 600 MB with this drawing. Decide whether that is fine.

## Not measured

The real app with its own page, daemon and SSH; a real mouse and an active window; light theme (Trellis has one dark
palette, read from CSS variables); a real small project; a loader run started by a click, end to end; an old Mac.

## Run it again

```sh
mkdir -p data/syn; npm ci --ignore-scripts && node node_modules/esbuild/install.js
sh take-trellis.sh <trellis checkout> f97043081e7a   # into vendor/, ignored: Trellis has its own license
node make-data.mjs 110 data/syn/small.json; node make-data.mjs 1435 data/syn/large.json; node make-data.mjs 5700 data/syn/xl.json
node build-pages.mjs && sh build-host.sh
export CARGO_TARGET_DIR=<a folder of its own>
heavy-medium.sh cargo build --release --manifest-path loader-bench/Cargo.toml
node dev-forms.mjs data/syn/small.json data/syn/large.json data/syn/xl.json    # the pages' data; the bench writes the same
build/Spike554.app/Contents/MacOS/host "$PWD" check syn/small syn/large
heavy-small.sh $CARGO_TARGET_DIR/release/spike-554-loader-bench "$PWD" 0 data/syn/small.json data/syn/large.json data/syn/xl.json > results/heap.jsonl
heavy.sh sh measure.sh     # 3.5 minutes; takes every main slot, so ask first
```

Raw numbers are in `results/`.
