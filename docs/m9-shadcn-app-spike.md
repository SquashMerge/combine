# Spike: the app's own screens on shadcn/ui (#314)

**Recommendation: take shadcn's look, not shadcn.** On its screens the app does look better. Nearly all of that comes from choices we can make in our own CSS: 28 lines for the shell and 101 for tables and plugin views got most of the way, with no package and no markup changed. What shadcn itself adds is better menus and selects. It costs 43 runtime packages, 120 KB more to load (gzip), a second styling system, and care with focus in every dialog.

**What the owner chose** (2026-12-29), after clicking through the three versions: shadcn's look in our own CSS, and Base UI with our CSS for menus and selects, for now. SPEC.md rev 243 has the look.

| | Answer |
| --- | --- |
| **Shell** | Take the look into our CSS. Fix the faults of ours listed below. If we want a ready-made part for menus and selects, use Base UI (what shadcn is built on) with our CSS |
| **Tables** | Take the look. Keep our table: the TanStack one is slower, larger and does less |
| **Plugin views** | Take the look. Nothing changes for plugin authors |

This is the second look at the question. [The first](m5-ui-widgets-spike.md) rebuilt one widget. This one replaced real screens on the branch `spike/314-shadcn-app`, which isn't meant to be merged.

## Try it

On the branch `spike/314-shadcn-app`: `node app/web/spike/serve.mjs 4314 --build`, after `npm ci --prefix app/web --ignore-scripts`. A bar at the bottom right switches between **today**, **own** (today's app with our CSS changed) and **shadcn**, and between four looks. All data is made up. `node app/web/spike/shots.mjs` takes the pictures again, and `--three` takes all three versions.

## What was replaced

- **Rebuilt on shadcn:** the confirm dialog, Settings, the Add terminal menu, the file picker, the command palette and About.
- **Swapped by a script:** 133 plain buttons and 7 inputs across the shell and panels.
- **Tooltips:** the tile bar only. The other `title` attributes stay (about 119 in all).
- **Tables and plugin views:** the look in our CSS, and one records table rebuilt with TanStack on a page of its own.
- **Not touched:** terminals, tile splitting and dragging, diffs, logs and charts.

## How it looks

| Screen | Better with shadcn | Could be our CSS today? |
| --- | --- | --- |
| Palette | 13 entries where 9 fit | Yes: row height |
| Settings | Controls of one height, in our colours, not the browser's blue | Yes, except the opened list of a select |
| Add terminal | Floats, so the rail doesn't jump | Yes. Placing it beside the rail and keeping it in the window needs code |
| Confirm, file picker, About | Tighter, with a clear footer | Yes |
| Tile bar | No boxes around icons | Yes |
| Tooltips | Quick, in our style | Needs a part, and see "Web pages" below |
| Tables | Soft row lines, a calm header, a row marked under the pointer | Yes, this is our CSS |
| Plugin views | Round badges, more air | Yes, this is our CSS |

**Worse as shipped:** contrast. Measured in our looks against the minimums of `docs/design/contrast.md`:

| | Needs | Graphite | Ink | Moss | Paper |
| --- | --- | --- | --- | --- | --- |
| Edge of a dialog or menu | 3 | **1.30** | **1.30** | **1.30** | **1.23** |
| Placeholder in a filled field | 4.5 | **3.69** | **3.73** | **3.62** | **3.62** |
| Focus ring | 3 | **2.96** | 3.08 | 3.06 | **2.20** |
| Danger button's text, light style | 4.5 | 5.31 | 5.44 | 5.23 | **4.34** |
| Danger button's text, dark style | 4.5 | 4.50 | 4.65 | **4.45** | **3.75** |

- Bold fails. The copied files were changed: our border colour for edges, clear fields and a full-strength ring. The danger button in the paper look still fails.
- The row chosen in a list is faint in shadcn (1.08 to 1.29) and in ours. Ours has a bar on its left, so shadcn's got one too.
- `contrast.test.ts` passes throughout, because it checks our own pairs and never sees shadcn's. New pairs would have to be added by hand.

**Theming works.** shadcn's variables are defined from ours, and all four looks change at runtime. Its `dark:` rules need a class set by `applyLook`. Density needed three text sizes (12, 13 and 15 px) and the 8 px radius.

**A mixed look** is mostly fine: both versions share colours, fonts and radius. What shows is the row height and the borders, for instance a compact palette beside a roomy picker.

## What behaviour cost

These faults appeared when the parts went in, and none was a type error. All but the last are fixed on the branch.

| Fault | Cause |
| --- | --- |
| The first keys typed after opening the palette went to what was behind it, in 8 of 20 tries with no pause. In the app that is the terminal | Base UI gives the focus a frame late |
| The focus was lost after a question | The fix for the row above: Base UI then no longer knows where the focus was |
| With the palette open, the tab shortcut switched the tab behind it | Our code finds the palette by its class name |
| A resting pointer took the entry as the list scrolled | cmdk has no guard for it |
| "Send answer" was off but didn't look it | shadcn dims `disabled`, not `aria-disabled` |
| The tracker's headings became grey pills | shadcn fills every expanded button |
| The focus stayed on a switched-off checkbox in Settings | shadcn's checkbox is a `span`, so `:disabled` never matches it |
| **Open:** choosing Add terminal in the palette while its menu is open leaves the focus on the button | Not looked into further |

- **Web pages are a trap.** A web page is a system view that goes under Combine's own popups only when `webCover.ts` knows them. Each new kind of popup has to be added there. The branch adds shadcn's overlays and tooltips, untested in the installed app.
- **Dialogs that open by themselves** must say so each time (`initialFocus={false}`, `modal={false}`). Forgetting it takes the user's focus.
- **CSS order:** our CSS is outside any layer, so it always beats Tailwind's classes. Our rules for bare elements had to skip shadcn's parts. Tailwind went in without its reset, which is why old and new can live side by side.

37 checks of keys, focus and pointer run in WebKit against both versions: `node app/web/spike/behaviour.mjs`.

## Faults of ours it showed

These are worth fixing whatever is decided.

1. **Add terminal** says it is a menu but has no arrow keys or typing to find an item, and a click elsewhere doesn't close it.
2. **About** is 960 px wide where its CSS says 640. A later rule wins, in the real build too.
3. **Confirm** doesn't hide the app behind it from assistive technology when it opens over the shell. shadcn's does.
4. **Settings** shows the browser's own select, radio and checkbox, in its own blue. `accent-color` fixes the last two in one line.

## Numbers for the shell

| | Before | After |
| --- | --- | --- |
| App JS, gzip | 903 KB | 1,012 KB (+109) |
| App CSS, gzip | 21.8 KB | 32.6 KB (+10.8) |
| The seven rebuilt files, lines | 1,699 | 1,476 |
| CSS files deleted, lines | | 220, and about 110 more could go |
| Copied from shadcn, lines | 0 | 1,980 in 19 files, which we own from then on |
| shadcn's variables and setup, lines | 0 | 154 |
| Runtime packages | | 43 more: 40 MIT, 1 ISC, 1 Apache-2.0, 1 0BSD |
| Build packages | | 30 more, one of them only for this spike |
| Third-party notices | | 43 more entries, about 57 KB of license text before duplicates are merged |
| Opening the palette, the menu, Settings | 36, 27, 41 ms | 40, 39, 58 ms |

- The packages include TanStack's six, which the app build doesn't use yet. cmdk also brings Radix's dialog in beside Base UI's.
- No content security policy violation was seen.

**Tests.** Of 9,277 web tests, 48 fail on the branch, after 18 test files and the test setup were adapted.

- **16 hold our rules:** 14 of `styles.test.ts`, the declared-packages test (it doesn't know the `@/` path) and the list of popups. They would need exceptions for copied code, or lose their meaning for it.
- **32 are about the widgets.** Most look for old markup, `title` attributes, a native `select`, or a focus that is there at once. Three point at the open fault above. Two about Settings say the focus is nowhere while its first read is held, and I didn't settle whether that is real.
- **Before any adapting,** 82 of the 370 tests nearest to these screens failed.
- jsdom needs stand-ins for `ResizeObserver` and `scrollIntoView`.

## Tables

shadcn's Table is only styled markup. Its "data table" is a recipe over TanStack Table, and rows drawn only when in view need TanStack Virtual as well. So the choice is ours or TanStack, and the look is separate.

Same rows and comparisons, headless WebKit, median of three runs. The machine was busy (load 20 to 31), so read these as rough.

| | Ours, 1,000 rows | TanStack, 1,000 | Ours, 10,000 | TanStack, 10,000 |
| --- | --- | --- | --- | --- |
| First draw | 17 ms | 32 ms | 19 ms | 47 ms |
| Refresh that changes one row | 1 ms | 3 ms | 2 ms | 14 ms |
| Sort | 6 ms | 8 ms | 12 ms | 20 ms |
| Scrolling, usual frame | 17 ms | 17 ms | 17 ms | 17 ms |
| Scrolling, third-slowest frame | 42 ms | 27 ms | 33 ms | 24 ms |
| Memory (Chromium) | 0.8 MB | 3.2 MB | 5.1 MB | 11.6 MB |

- **Size:** TanStack's parts are at most 38 KB gzip. Our table is 17 KB, and much of it would stay.
- **Both are fast enough.** TanStack scrolls a little more evenly. Neither showed an empty row.
- **Lines:** the rebuilt table has 181, against 2,385 in our three table files. It doesn't do what most of ours are for:
  - the place kept across panels, restarts, another width and rows still arriving
  - the held selection, with panels that follow it, and paging
  - plugin cells with links, actions and tooltips
  - renaming, moving and fitting columns, "contains" filters, and saved views
  - typing to find a row, resizing by keyboard, and a click that survives a refresh
- Every one of these would be written again on top of TanStack, and 11 test files cover the records renderers alone.

## Plugin views

- shadcn has parts for them (Badge, Card, Tabs, Select, a Chart over Recharts). Ours are drawn from a plugin's view document, whose texts are untrusted and drawn only as text. Ours also keep their nodes at a refresh.
- **For plugin authors nothing changes,** with the look or with shadcn: a view document names nodes and tones, never classes. Plugins that are web pages bring their own CSS.
- Shown with the shipped pull request list and issue detail, over made-up records.

## The widgets

Lines and tests are today's.

| Widget | Files | Lines | Tests in its own files | shadcn's part |
| --- | --- | --- | --- | --- |
| Confirm | ConfirmDialog, used by 6 others | 181 | in theirs | Alert dialog |
| Palette | CommandPalette | 195 | 19 | Command |
| Settings | SettingsDialog | 537 | 26 | Sheet, Select, Checkbox, Radio group, Input |
| About | AboutDialog | 199 | in App's | Dialog |
| Add terminal | AddTerminalMenu, SpawnSourceItems | 322 | 36 | Dropdown menu |
| Open a file | FilePicker | 265 | 17 | Dialog, Command |
| Worktrees | WorktreePicker | 571 | 36 | Popover, Command |
| Panel, move and tile choosers | 4 files | 1,858 | 140 | Dialog |
| Tracker item | TrackerPopup | 251 | 32 | Dialog |
| Detail and records windows | DetailModal, RecordsModal | 625 | 68 | Dialog, Tabs. Records doesn't take the focus |
| Approvals, app URL, Mac setup | 4 files | 1,009 | 84 | Dialog |
| Plugins, spaces | 2 files | 2,400 | 106 | Dialog, Input |
| Record and changes menus | RecordSheet, ChangesBar | 1,108 | 95 | Dropdown menu, Popover |
| Web tile | WebPage, WebTile | 644 | in App's | Dropdown menu, Tabs |
| Layout and tile tabs | LayoutTabs, TileTree | 403 and part of TileTree | 40 and more | None: they are dragged and renamed |

## The choices

| | What it takes | What we get |
| --- | --- | --- |
| Full shadcn with Tailwind | About 10 pull requests: setup and rules, then buttons, menus, dialogs in 4 or 5 groups, pickers, tooltips, clean-up. Some 10,000 lines of widgets with 700 tests. Two styling systems until the end | The look, better menus and selects, parts for later |
| Base UI with our CSS | One pull request per widget that gains: Add terminal, the other menus, Settings' selects | Their behaviour, without Tailwind or copied code |
| **The look in our CSS** | Two or three small pull requests: tables and plugin views, then the shell, then the faults above | Most of what the pictures show |
| Stay | Nothing | The faults above stay |

Order: tables and plugin views first (the CSS exists, and it is the largest visible gain), then the shell, then the Add terminal menu.

## What would change my mind

- **Several hard widgets at once,** such as nested menus, a date picker or a multi-select. Then Base UI first, and shadcn if we also want its look for them unchanged.
- **Other people building screens** who know shadcn, or designs that arrive in it.
- **A rewrite of the shell anyway,** for example for the phone apps.

## Not checked

- The installed app, VoiceOver, Linux's WebKitGTK, and Tab with macOS's keyboard navigation switched off. There Base UI leaves the order to the browser, which may skip buttons.
- Untouched `main` under the same test run. I took its passing from CI.
- `trellis rules check` gave no answer on the branch (`response_too_large`). The architecture guard reported only files of the spike's git-ignored copy of today's app.
- `THIRD-PARTY-NOTICES.txt` wasn't built anew. Its growth is counted from the packages' own license files.
- The 28 and 101 lines are a sketch. They haven't been through the style tests as a change of their own.
