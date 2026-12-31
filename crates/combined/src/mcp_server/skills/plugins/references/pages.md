# Pages of a plugin

A panel type with `page` is drawn by your own HTML, CSS and JavaScript, which come with the plugin. Its loader fetches the data, and the page draws it. Use one when no record type, kind or View can show it, such as a board, a map or a layer tree. The skill `skill://combine/web-pages/SKILL.md` says how pages look and behave; this file says what is different for a plugin's page.

The app shows pages on Linux and on a Mac with macOS 14 or later. For an older Mac give a plain panel type beside it, as `without_pages` does here.

## A whole example

`plugin.json`:

```json
{
  "version": 1,
  "name": "layers",
  "release": "1.0.0",
  "panels": {
    "tree": {
      "title": "Layers",
      "page": "pages/tree",
      "loader": "layers.js",
      "refresh": { "interval_secs": 120 },
      "selects": ["layer"],
      "follows": ["layer"],
      "without_pages": "table"
    },
    "table": {
      "title": "Layer table",
      "produces": "combine/row@1",
      "loader": "table.js",
      "columns": [{ "id": "name", "label": "Name", "type": "text" }]
    }
  }
}
```

`layers.js`, the page's loader:

```js
import { ok } from "@combine/loader";

const layers = [
  { id: "app", name: "App" },
  { id: "core", name: "Core" },
  { id: "store", name: "Storage" },
];

export default function load() {
  return ok("combine/page@1", { layers });
}
```

`table.js`, the loader of the plain table:

```js
import { ok } from "@combine/loader";

const layers = [
  { id: "app", name: "App" },
  { id: "core", name: "Core" },
  { id: "store", name: "Storage" },
];

export default function load() {
  return ok("combine/row@1", layers.map(({ id, name }) => ({ key: id, cells: { name } })));
}
```

`pages/tree/index.html`:

```html
<!doctype html>
<meta charset="utf-8">
<title>Layers</title>
<style>body { color: var(--combine-text, #222); background: var(--combine-background, #fff); }</style>
<p id="note" role="status"></p>
<div id="layers"></div>
<script type="module" src="app.js"></script>
```

`pages/tree/app.js`, which keeps its buttons, so that the user keeps their place in them:

```js
const note = document.querySelector("#note");
const list = document.querySelector("#layers");
const buttons = new Map(); // by the layer's id

function buttonOf(id) {
  if (!buttons.has(id)) {
    const button = document.createElement("button");
    button.onclick = () =>
      combine.selection.set("layer", { id }).catch((why) => { note.textContent = why.message; });
    buttons.set(id, button);
  }
  return buttons.get(id);
}

function draw() {
  const { value, stale, error } = combine.data;
  note.textContent = error ? error.message : stale ? "This may be out of date." : "";
  if (value === null) return;
  const selected = combine.selection.get("layer");
  const there = new Set(value.layers.map((layer) => layer.id));
  for (const [id, button] of buttons) {
    if (!there.has(id)) { button.remove(); buttons.delete(id); }
  }
  value.layers.forEach((layer, at) => {
    const button = buttonOf(layer.id);
    button.textContent = layer.name;
    button.setAttribute("aria-pressed", String(selected?.id === layer.id));
    // One that is in its place stays there, and keeps the keyboard.
    if (list.children[at] !== button) list.insertBefore(button, list.children[at] ?? null);
  });
}

combine.addEventListener("data", draw);
combine.selection.addEventListener("change", draw);
draw();
```

The data is written into the loaders here, so it runs on any host. Yours read it from a source the user approved: declare it in `capabilities` and call it with `ctx.cli.run` or `ctx.mcp.call`.

## The manifest

- A panel type has exactly one of `kind`, `produces` and `page`. `page` is a folder of the plugin with an `index.html` in it. Two types may share a folder. No loader and no kind file may lie in it.
- With `page` you can't set `min_minor`, `paging`, `columns`, `x_axis`, `y_axis` or `reads`. `params`, `refresh` and `time_limit_secs` work as in any panel type.
- `selects` are the selection keys the page may set, `follows` those it is told of: at most 4 each, `[a-z][a-z0-9_]{0,63}`.
- `loads_for` are those of `follows` for which the loader runs again, with the values in `ctx.state`. It can't go with `refresh.on_event`. The loader also runs with nothing selected: `ctx.state` is then `{}` and `ctx.selection.last` is `null`. Return something to choose from.
- `without_pages` names another panel type of the plugin, one without `page`. Combine offers it where it can't show pages, such as on an older Mac. Give one if you can.
- A file of a page has at most 1 MiB, and all page files of the plugin 3 MiB. They count among the plugin's 64 files.
- A page can't be a tab of the detail popup (`detail_panels`).

## The loader

It returns one value, any JSON, at most 983,040 bytes as the whole result: `ok("combine/page@1", value)`. `run_loader` with `type` "combine/page@1" tests it. Never a bare value or a bare array: wrap it with `ok`.

## The page

A plugin's page has no network at all, and no `hosts`: `fetch` works for its own files only. Copy libraries and fonts into its folder. Everything else comes through the loader. Name files with relative paths.

`window.combine` has what every page has (`save`, `load`, `theme`), and:

- **`combine.data`** is `{ value, at, stale, error }`, frozen. `value` is what the loader returned, `at` when, in milliseconds since 1970. Both are `null` before the first result, and may be while your script starts, so draw at the event `data` too. After a failed run the old value stays, with `stale` true and `error` as `{ code, message }`.
- **`combine.refresh()`** asks for a new run. Just after the user's click it is the panel's Refresh. By itself it runs the loader only when the panel's interval is over, so don't use a timer. It returns nothing: the new data comes with the event.
- **`combine.selection.get(key)`** gives the value of a key in `follows`, `null` when nothing is selected, and `undefined` before the first `change` and for any other key.
- **`combine.selection.set(key, value)`** selects for every view in the space that follows the key; `null` clears it. At most 4,096 bytes of JSON. If a kind also sets the key, the value must fit its schema.
- **`combine.ask({ label, text })`** fills the panel's request box, and the user sends it to an agent or not. The label is one line of at most 128 bytes, the text at most 20 lines and 4,096 bytes. An `@` or `$` that could name a file or a skill is written `\u0040` or `\u0024` there, and counts as those 6 bytes. One click gives one ask.

## The user's input

`selection.set`, `ask` and a refresh at once work only within 1 second after the user's click or key in the page. Call them straight from the event handler, before you wait for anything slow. A page that loads or a timer can't do them.

Make everything one can click a real `<button>`, `<a>`, `<input>` or `<select>`, or give it `tabindex="0"`, a `role` and a key handler for Enter and Space. Such a key counts as the user's input. The press command of VoiceOver (VO-Space) doesn't count yet; with the element focused, Space or Enter does.

A call that is refused rejects with an `Error` that has a `code`, and is a line in the page's console:

| `code` | Why |
|---|---|
| `no_gesture` | no click or key of the user's in the last second |
| `not_declared` | the key isn't in `selects` |
| `too_large`, `empty` | over the limits above, or an ask without a label |
| `refused` | the host or Combine said no: the message says why |
| `busy` | the user has something open or unsent in the panel's request box, or went on to something else |
| `dropped` | the page was closed or loaded anew meanwhile |
| `offline`, `unsettled`, `unknown` | the host is away, can't say now whether the page may run, or didn't answer; after `unknown` a selection may have been made all the same |
| `copy` | an ask in an agent's test copy |

## Try it

1. Test the loader with `run_loader`.
2. The user installs the plugin with `combine plugin install <dir>`. After each change it has to be installed again: files in your folder change nothing until then.
3. Make the panel with `create_panel`. It may wait for the user's approval, as after each install of changed files.
4. When `panel_status` says that the loader ran, call `page_check` with the panel's ID, then use your copy, as for any page:

```
page_check {"panel": "panel-3"}
page_read {"panel": "panel-3", "target": "test"}
page_act {"panel": "panel-3", "target": "test", "steps": [{"do": "click", "on": "Core"}]}
```

- For `page_check` the user must have the panel's space open in Combine: a page gets its data there. Else it says `space_not_open`. The copy stays when they open another. The panel itself needn't be in sight.
- Your copy gets what the user's Combine has for this panel, and starts with what the user has selected. The first line of `console` says so. That doesn't change while you use the copy: check again for newer data.
- In the copy your clicks count as the user's. What it selects stays in the copy: no other panel hears of it and no loader runs. So `loads_for` can't be tried there; ask the user to click. A line says what was selected. Only the key and the size are checked: in the user's page the host may still refuse the value.
- `combine.refresh()` runs nothing in the copy, and `combine.ask` rejects with `copy` and a line with its label. What it saves stays in it.
- With `target` "shown" your click in the user's own page doesn't count as theirs: it can't select, ask or run the loader.

## Approval and updates

The page is approved with its panel, with the exact files that were installed. An update closes the page and starts it anew once it may run. What it saved with `combine.save` stays, for the same plugin, major and panel type, so keep reading what an older release saved.
