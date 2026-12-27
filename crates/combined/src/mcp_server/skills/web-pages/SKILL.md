---
name: web-pages
description: Make a web page as a Combine panel, with your own HTML, CSS and JavaScript files in the project. Create it with create_panel and renderer web, write its files in the folder the answer names, and list every site it may reach. Use it when a diagram, a note or records can't show what the user needs, such as an interactive explainer, a small tool or a custom dashboard.
---
# Web pages

A web page is a panel whose content is a folder of files that you write: HTML, CSS, JavaScript, images, fonts and data. Prefer a Mermaid or Markdown panel when one says it: see `skill://combine/panels/SKILL.md`.

The app shows a page on a Mac with macOS 14 or later, in the tile you placed it in and in the tab **Web**, which lists the space's pages.

- The page takes the keyboard only when the user clicks it. `focus()` and `autofocus` don't take it from the terminal they type in.
- Combine keeps ⌘K, ⌘, and ⇧⌘[ and ⇧⌘]. Escape goes to the page first, and leaves it if the page doesn't use it (`preventDefault`).
- A link doesn't open in the page: Combine shows its address, with a button that opens it in the browser. Downloads, new windows, `alert` and printing are refused.
- What the page logs, and what Combine refused, is in a line under it that the user can read. You can't read it yourself: ask the user if something doesn't work.
- After you change the files, the user presses Reload to see the new version.

## Make one

1. Ask the user where to put it, unless they told you: `placement` is the ID of a layout tile, as for every panel.
2. Call `create_panel` with `renderer` "web", `placement` and `content`, the text of the first `index.html`. `title`, `id`, `hosts` and `idempotency_key` are optional. A page is always `persistent`.
3. The answer has `page`: `folder`, the page's folder on this host, and `hosts`, the sites it may reach. Write the other files in that folder with your own file tools, and edit `index.html` there too.
4. Look over what you wrote, fix what is wrong, and then tell the user the page is there and what it does.

```
create_panel {"renderer": "web", "title": "Build times", "content": "<!doctype html><title>Build times</title><link rel=stylesheet href=style.css><main id=app></main><script type=module src=app.js></script>", "hosts": ["cdn.example.com"], "placement": "main"}
```

`update_panel` changes the title, `hosts` or `index.html`, whose whole new text goes in `content`. Edit the other files directly.

## Files

- Name the page's own files with relative paths. `index.html` is the page's start; without one the last version stays.
- At most 500 files, 10 MB a file and 20 MB in all. A path is at most 512 bytes and 16 folders deep.
- Only plain files and folders count: a symbolic link or a device refuses the whole version. Names that start with a dot aren't part of the page.
- Combine takes a new version shortly after your last write, so write the files of one change close together.

## Sites

A page reaches only the sites in `hosts`, over HTTPS. With none it uses only its own files.

- Give exact names in lower case, such as `api.example.com`: no `https://`, port, path or IP address, and not `localhost`. A subdomain is another name: `example.com` doesn't cover `www.example.com`.
- A font or a CDN needs each of its names listed. A font service often has two, one for the style sheet and one for the font files. Copying the files into the folder needs none.
- At most 32 names, or `["*"]` alone for every site. Ask for what the page needs and no more: the user sees the list.
- Never put a token, a password or private data of the user in a page's files. They are in the project, and the page can send what it holds to the sites you list.

## Approval

- A page you make with `create_panel` is approved on this host, for the sites you gave, and stays so when you edit its files. To add a site, use `update_panel` with `hosts`: a site added by hand in `panel.json` waits for the user's click.
- A page that came with the repository, or whose folder was copied or deleted and made again, waits for the user. No tool approves it: ask the user to look at it in Combine.
- The user can revoke a page. It then stays closed until they approve it again: don't make a copy of it to get around that.

## Remove

`remove_panel` deletes the page's files. If they changed since Combine last read them, the changed ones stay on disk.
