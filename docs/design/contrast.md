# Contrast (WCAG 2.x AA)

Ratios come from the colours in `app/web/src/model/tokens.ts` (the brand defaults) and are checked by `app/web/test/contrast.test.ts`; "at 0.85" means the colour composited at 0.85 opacity over `--ink` (the offline layout). A variable that `app/web/src/shell/tokens.css` defines as an alias takes its target's brand value: `--chrome` (the rail) is `--surface`, `--chrome-danger` (danger text on the rail) is `--danger` and `--diff-muted` (comments and line numbers on a diff's tints) is `--text-muted`.

## Pairs in use

| Kind | Foreground | Background | Ratio | Minimum |
| --- | --- | --- | --- | --- |
| text | `--text` | `--ink` | 18.29 | 4.5 |
| text | `--text` | `--surface` | 17.02 | 4.5 |
| text | `--text` | `--raised` | 15.46 | 4.5 |
| text | `--text-muted` | `--ink` | 10.14 | 4.5 |
| text | `--text-muted` | `--surface` | 9.44 | 4.5 |
| text | `--text-muted` | `--raised` | 8.57 | 4.5 |
| text | `--text-muted at 0.85` | `--surface at 0.85` | 7.08 | 4.5 |
| text | `--ink` | `--amber` | 10.25 | 4.5 |
| text | `--ink` | `--purple` | 4.78 | 4.5 |
| text | `--danger` | `--surface` | 7.97 | 4.5 |
| text | `--danger` | `--raised` | 7.24 | 4.5 |
| text | `--danger` | `--ink` | 8.56 | 4.5 |
| text | `--lavender` | `--surface` | 8.28 | 4.5 |
| text | `--text` | `--chrome` | 17.02 | 4.5 |
| text | `--text-muted` | `--chrome` | 9.44 | 4.5 |
| text | `--chrome-danger` | `--chrome` | 7.97 | 4.5 |
| ui | `--control-border` | `--surface` | 4.29 | 3 |
| ui | `--control-border` | `--raised` | 3.90 | 3 |
| ui | `--control-border` | `--ink` | 4.62 | 3 |
| ui | `--purple` | `--surface` | 4.45 | 3 |
| ui | `--purple` | `--ink` | 4.78 | 3 |
| ui | `--purple` | `--raised` | 4.04 | 3 |
| ui | `--lavender` | `--surface` | 8.28 | 3 |
| ui | `--lavender` | `--raised` | 7.52 | 3 |
| ui | `--lavender` | `--ink` | 8.90 | 3 |
| ui | `--amber` | `--surface` | 9.53 | 3 |
| ui | `--amber` | `--raised` | 8.66 | 3 |
| ui | `--success` | `--surface` | 10.06 | 3 |
| ui | `--success` | `--raised` | 9.13 | 3 |
| ui | `--control-border` | `--chrome` | 4.29 | 3 |
| ui | `--purple` | `--chrome` | 4.45 | 3 |
| ui | `--lavender` | `--chrome` | 8.28 | 3 |
| ui | `--amber` | `--chrome` | 9.53 | 3 |
| ui | `--success` | `--chrome` | 10.06 | 3 |
| text | `--text` | `--diff-added` | 11.08 | 4.5 |
| text | `--text` | `--diff-removed` | 11.22 | 4.5 |
| text | `--text` | `--diff-changed` | 11.62 | 4.5 |
| text | `--text` | `--diff-mark` | 7.21 | 4.5 |
| text | `--text` | `--changed` | 8.33 | 4.5 |
| text | `--diff-muted` | `--diff-added` | 6.15 | 4.5 |
| text | `--diff-muted` | `--diff-removed` | 6.22 | 4.5 |
| text | `--diff-muted` | `--diff-changed` | 6.44 | 4.5 |
| text | `--lavender` | `--diff-added` | 5.39 | 4.5 |
| text | `--lavender` | `--diff-removed` | 5.46 | 4.5 |
| text | `--lavender` | `--diff-changed` | 5.65 | 4.5 |
| text | `--success` | `--raised` | 9.13 | 4.5 |
| text | `--amber` | `--surface` | 9.53 | 4.5 |
| text | `--lavender` | `--raised` | 7.52 | 4.5 |
| text | `--amber` | `--raised` | 8.66 | 4.5 |
| ui | `--success` | `--diff-added` | 6.55 | 3 |
| ui | `--text-muted` | `--diff-removed` | 6.22 | 3 |
| ui | `--lavender` | `--diff-changed` | 5.65 | 3 |
| ui | `--lavender` | `--diff-mark` | 3.51 | 3 |

## Pairs never used

| Kind | Foreground | Background | Ratio | Minimum |
| --- | --- | --- | --- | --- |
| text | `--text` | `--purple` | 3.83 | 4.5 |
| text | `--text-muted` | `--purple` | 2.12 | 4.5 |
| text | `--control-border` | `--surface` | 4.29 | 4.5 |
| text | `--control-border` | `--raised` | 3.90 | 4.5 |
| ui | `--lavender` | `--purple` | 1.86 | 3 |
| ui | `--lavender` | `--amber` | 1.15 | 3 |

## Exempt

- Disabled controls (`:disabled` at `--disabled-opacity`) are exempt under WCAG 2.x.
- The stale screen at opacity 0.4 is inactive and sits under the overlay.
- `--raised` dividers and resting tile borders (1.10) are decorative and carry no meaning.
- `--line` (`--control-border` at 35%), the line between rows and sections and the edge of a badge or chip, is decorative too: the words beside it say what it parts. The frame of a control or a popup is `--control-border` itself.
- A row under the pointer is `--raised`, which is near `--surface`; it carries no state, and the row with the keyboard has the focus ring.
- On a light theme (paper), muted text in the offline layout (both at 0.85 over `--ink`) is 3.99:1; the offline tile is inactive. `app/web/test/model/themeContrast.test.ts` pins it at that ratio.

## Themes

`app/web/test/model/themeContrast.test.ts` checks, for each preset (`graphite`, `ink`, `moss`, `paper`) with the variables the look sets:

- every pair in "Pairs in use" above against its minimum, with the one paper exemption under Exempt;
- `--lavender`, `--success` and `--text-muted` text at 4.5:1 on `--ink`;
- the state-glyph colours (`--amber`, `--lavender`, `--text-muted`, `--control-border`, `--danger`, `--success`) at 3:1 on `--surface`, `--raised`, `--ink` and `--chrome`;
- a link's resting underline, 70% of `--lavender`, at 3:1 on `--surface`, `--raised` and `--ink`, and all of `--lavender` in a row tinted with `--selection`;
- the ground of a value that changed, `--changed`: words in 50% of `--lavender`, `--success`, `--amber` or `--danger` and 50% of `--text` at 4.5:1 on it, and the ground itself apart from a row's, a hovered row's and a chosen row's;
- the six chart series as distinct, and each at 3:1 on `--surface`.

The presets are herdr's colours and aren't tuned. Danger text on the rail is `--chrome-danger`, not `--danger`, and the look measures it as painted: `--chrome` composited over `--ink`, and the text composited over that. `--ink` is the page background the rail sits on, and the look always emits it opaque: a translucent `canvas` is composited over black on a dark theme and white on a light one, so what is measured is what is painted. It is `--danger` when that reaches 4.5:1; else the composited `--danger` mixed toward the composited `--text` in 0.05 steps until one does; else black or white, whichever contrasts more with the rail (always at least 4.58:1). On paper, `--danger` on `--chrome` is 4.45:1, and `--chrome-danger` is 4.78:1; on the dark presets it is `--danger`. The diff's tints are the painted `--surface` mixed toward `--success` (`--diff-added`), `--text-muted` (`--diff-removed`) and `--lavender` (`--diff-changed`) by 20% on a dark theme and 12% on a light one, and toward `--lavender` by 40% or 30% (`--diff-mark`). All are opaque. `--diff-muted` is the painted `--text-muted`, mixed toward `--text` in 0.05 steps until it reaches 4.5:1 on the three line tints.

A theme the user makes, and one followed from herdr, keeps its colours as they are written: nothing tunes them, so none of the pairs above is promised for them but the two the look works out, `--chrome-danger` and `--diff-muted`. The minimums hold for the brand defaults and the presets.

The test also checks custom colours as painted: a transparent `--danger`, a transparent `--chrome` over a dark `--ink`, a transparent or translucent `canvas` on light and dark themes, and colours where no mix reaches 4.5:1.
