# Combine logo files

The Combine mark is two branching stems side by side: warm on the left, cool on the right, with two hollow rings per stem. In the master, the stems are one stroke-width apart, the ring outer and inner diameters are 3 and 1.3 stroke-widths, and the viewBox preserves two stroke-widths of clear space on all sides. The gaps and holes are transparent.

| File | Use it for |
| --- | --- |
| `combine-mark.svg` | The four-ring master in colour. Headers, about screens, docs. |
| `combine-mark-ink.svg` | The same mark in one dark ink (`#0B0C10`), for light backgrounds or where colour can't be used. |
| `combine-mark-white.svg` | The same mark in white (`#F7F7FB`), for dark backgrounds. |
| `combine-icon.svg` | The same four-ring geometry as the master, for general icon placement. |
| `combine-icon-small.svg` | The optically adjusted four-ring mark for the in-app rail and the 28–32 px website slots. Keep the rail copy byte-identical. |
| `combine-icon-micro.svg` | The 16–24 px standalone icon: four solid terminals in flat amber and lavender. |
| `combine-app-icon.svg` | The macOS app icon, 1024 × 1024: the compact mark on a dark rounded tile (`#1D1E2A`), inset to Apple's icon grid. |
| `combine-app-icon-small.svg` | `combine-app-icon.svg` with the small-size mark. |
| `combine-social-preview.png` | The approved 1280 × 640 repository link graphic for GitHub Settings → Social preview. This is separate from the org avatar. |

## Colours

Both gradients run top to bottom.

| Gradient | Top | Bottom |
| --- | --- | --- |
| Warm (left stem) | `#FFC20A` | `#FF7A00` |
| Cool (right stem) | `#ABA5FF` | `#5D55C8` |

## Small sizes

Use the optical-small SVG where the mark itself occupies 28–32 px; its four holes remain open. At 16–24 px use the micro SVG. The macOS tile adds padding around the mark, so use `combine-app-icon-small.svg` for its slots at 32 physical pixels or less and `combine-app-icon.svg` from 64 physical pixels up.

## Gradient IDs

Each gradient SVG uses a distinct `cb-` prefix for its two user-space gradients. Keep the prefixes distinct across different assets when inlining them into the same document.

## The app icon

`app/src-tauri/icons/icon.png` (1024 px) and `icon.icns` are the two files `app/src-tauri/tauri.conf.json` lists. `icon.png` and the `.icns` slots from `32x32@2x` (64 px) up are renders of `combine-app-icon.svg`; the `16x16`, `16x16@2x` and `32x32` slots are renders of `combine-app-icon-small.svg`. To rebuild the `.icns`, render each slot into an `icon.iconset` folder (`icon_16x16.png`, `icon_16x16@2x.png`, … `icon_512x512@2x.png`) and run `iconutil -c icns icon.iconset`. `app/web/node_modules/.bin/tauri icon <svg>` renders one SVG at every size, so it can't mix the two files by itself.
