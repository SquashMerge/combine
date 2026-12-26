# Spike: headless primitives or shadcn for the shell's widgets (#314)

**Recommendation: stay with our own widgets and CSS.** The case against shadcn with Tailwind is strong. The case against a primitives library is weaker: it would work, but it brings too little to the dialogs we have. Move what they repeat into one small dialog helper of our own, and take a primitive when we need a widget that is hard to build.

- **shadcn:** about 1,300 copied lines to own, a second styling system beside ours, exceptions in three of our style tests, and the largest bundle.
- **Base UI or Radix:** the palette lost 50 lines with Base UI and none with Radix, and 4 to 7 of its 17 tests would be rewritten. The dialogs already do what these libraries offer.
- **Focus is not the reason.** Base UI and shadcn take the focus some milliseconds late, but no key was lost once the first came 10 ms or more after the shortcut.

## What was compared

The command palette (Cmd+K) was built again in each way, over the same entries, search and actions. The code is on the branch `spike/314-ui` and isn't merged. Versions, as published on 2026-12-25: `@base-ui/react` 1.10.0, `@radix-ui/react-dialog` 1.3.7, shadcn CLI 4.24.1 (Base UI, preset nova) with `cmdk` 1.1.1, `tailwindcss` 4.3.5. All are MIT.

| | Today | Base UI, our CSS | Radix dialog, our CSS | shadcn and Tailwind |
| --- | --- | --- | --- | --- |
| Palette file, lines | 174 | 124 | 175 | 112 |
| Copied code we would own, lines | 0 | 0 | 0 | 603 (components), 691 (CSS) |
| App JS, gzip | 816 KB | +35.8 KB | +18.5 KB | +56.4 KB |
| App CSS, gzip | 16.5 KB | 0 | 0 | +7.4 KB |
| Palette tests passing unchanged, of 17 | 17 | 10 | 13 | 10 |
| Focus is in the field after, median and longest of 20 | 1, 3 ms | 12, 25 ms; 3, 16 ms with our code | 4, 10 ms | 9, 21 ms |
| Focus returns on close | yes | yes | no; yes with our code | yes |
| Active entry scrolls into view | **no** | yes | no (our list) | yes |
| Runs under the app's CSP | yes | yes | yes | yes |

- The sizes are whole production builds with one widget converted, so most of the increase is paid once.
- The Radix file is no shorter because Radix has no combobox: the list and its keys stay ours.
- The test counts include the focus code described below. shadcn's also needs stubs for `ResizeObserver` and `scrollIntoView`, which jsdom lacks.

## Focus

Measured in WebKit 27.2 through Playwright, with the real shell over in-memory hosts, on a busy machine. Each try focuses a space in the rail, presses Cmd+K, types `project-12` and closes the palette. The table counts the tries of 20 that lost characters.

| Pause before the first key, then between keys | Today, Radix | Base UI | Base UI with our code | shadcn |
| --- | --- | --- | --- | --- |
| 0, 0 ms | 0, 0 | 12 | 0 | 11 |
| 0, 30 ms | 0, 0 | 15 (one character each) | 0 | 9 (one each) |
| 10, 30 ms | 0, 0 | 0 | 0 | 0 |
| 30, 30 ms | 0, 0 | 0 | 0 | 0 |
| 60, 60 ms | 0, 0 | 0 | 0 | 0 |
| 100, 80 ms | 0, 0 | 0 | 0 | 0 |

- **What it means:** only keys sent at once were lost, which is a program's pace and not a person's. In Combine they would go to the terminal that had the focus. How late the focus comes while terminals draw a lot wasn't measured.
- **Closing that gap in Base UI** takes a ref that focuses the field as it mounts, and then `finalFocus`, since Base UI no longer knows where the focus was. That is 7 lines, and optional.
- **Giving the focus back:** Base UI and shadcn do it unaided. Radix does it only for a `Dialog.Trigger`, which a shortcut doesn't have, so there `onCloseAutoFocus` is needed.
- **Dialogs that open by themselves** must not take the focus. Both libraries can do it per use: `initialFocus={false}` in Base UI, `onOpenAutoFocus` with `preventDefault()` in Radix. Typing went on in the field behind in both. It must also be `modal={false}`: a modal one hides the field being typed in from assistive technology. The default takes the focus, so each forgotten prop is a bug.
- **Test changes:** the tests of the focus on close and of a click on the backdrop fail in jsdom with all three, though the focus did return in WebKit. They would have to be rewritten.

## Looks

- **At runtime it works.** With shadcn's variables defined from ours on `:root` (`--popover: var(--surface)` and so on), `applyLookToRoot` changed the palette from graphite to paper with no `.dark` class and no rebuild. shadcn's `dark:` rules follow the system's setting or a class, not our look, so each one would have to be removed or tied to the look.
- **With primitives alone** the looks and the CSS stay as they are, and `lookCss`, `styles` and `colours` pass unchanged.
- **With shadcn** those three tests fail on the copied files: 14 colours written in the code, 79 variables they don't know, and nested at-rules. They would need exceptions for the generated code, which is where such mistakes would then hide.
- **Tailwind's reset** changes a computed style on 136 of the shell's 200 elements. None of them moved. Our CSS is outside any layer, so it wins over Tailwind's: the search field showed our focus ring on top of shadcn's.

### A preset as one of our looks

The nova preset (neutral) was converted from `oklch` to hex, since `parseColour` and theme files read only hex, and put through the 52 plain pairs of `themeContrast.test.ts`.

- **Dark:** every pair passes.
- **Light:** 2 of 52 fail: `--text-muted` on `--raised` (4.35, needs 4.5) and `--danger` on `--raised` (4.38). Both need a slightly darker colour by hand.
- **What it lacks:** the preset gave 19 of our 42 named colours. The 16 ANSI colours, terminal text, cursor, selection and the agent states (working, done, idle, unknown) came from graphite and paper. A preset is therefore a starting point for a look, and needs no shadcn code to be used as one.

### Token mapping

| Ours | shadcn |
| --- | --- |
| `--ink` | `background`, `primary-foreground` |
| `--surface` | `card`, `popover` |
| `--raised` | `secondary`, `muted`, `accent` |
| `--text` | `foreground` and the `-foreground` of card, popover, secondary and accent |
| `--text-muted` | `muted-foreground` |
| `--amber` | `primary` |
| `--danger` | `destructive` |
| `--control-border` | `border`, `input` |
| `--lavender` | `ring` |
| `--chrome` | `sidebar` |
| `--series-0` to `--series-5` | `chart-1` to `chart-5` (one short) |

- **Ours with no shadcn name:** `--success`, `--purple`, `--chrome-danger`, `--terminal-background`, `--selection`, `--scrim` and the `--diff-*` colours.
- **shadcn's with no name of ours:** the `radius` scale, the other `sidebar-*` colours, and a difference between `secondary`, `muted` and `accent`, and between `border` and `input`.

## Content security policy

- The app's CSP was served with each build. None of them broke it.
- Without `'unsafe-inline'` in `style-src`, Radix's dialog is blocked from adding a `<style>` element (its scroll lock). Base UI's dialog and the shadcn palette add none. Base UI's documentation names Select, the scroll area and the password field as the ones that do, with a nonce or a switch to turn it off.

## Moving the rest

11 files draw a dialog, 3,594 lines in all at the commit the spike started from (b2aae840): the `.tsx` files under `app/web/src` with an element that has `role="dialog"` or `role="alertdialog"`. Most of those lines are what the dialog is about, not how it opens. Menus and popovers without that role aren't counted. The palette suggests what a move would bring: 50 lines fewer with Base UI and none with Radix, against 4 to 7 of 17 tests to rewrite for that one widget. shadcn would also put two styling systems side by side until the last widget is moved.

## What to do instead

1. **A bug the comparison found is fixed** in the pull request that adds this file: the arrow keys moved the palette's active entry out of view and the list didn't scroll. The table shows the palette as it was.
2. **One dialog helper of our own,** next to `dialogFocus.ts`: focus on open (or none, for a dialog that opens by itself), Tab kept inside, focus back on close, Escape and a click outside. Move a dialog to it when it is changed anyway.
3. **Look again** if we need a widget that is hard to get right, such as nested menus, a date picker or a select with typeahead. Then take the primitive for that widget alone. Base UI is the first to try: it has comboboxes and menus, and gives the focus back unaided. Radix has no combobox.

## Not measured

The installed Tauri app, VoiceOver, Linux's WebKitGTK, and the other shadcn presets. The memory use and start-up time of the larger bundles weren't measured either.
