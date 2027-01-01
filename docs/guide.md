# Combine user guide

This guide covers everyday use of Combine 0.3 once it is running. To install Combine from scratch, start with [install.md](install.md). To write your own plugin, see [plugins.md](plugins.md).

## Spaces and hosts

Combine puts all of your machines in one window. The left column is the **rail**, grouped by host in the order of your `hosts.json` file (for example `my-mac` and `build-box`).

- Each host runs its own `combined` daemon over a local Unix socket. The desktop app connects locally over that socket and remotely over OpenSSH (`ssh -T -o BatchMode=yes -o ClearAllForwardings=yes <host> <combined_path> connect`). The daemon opens no network port.
- Under each host, Combine lists **spaces**, one per project folder:
  - Terminals managed by the herdr app carry a `herdr.space` label and stay grouped together as one space (whose folder is the git root or directory most of its foreground tabs are in).
  - Terminals started outside the herdr app join the git root of their starting directory (or that directory itself outside git). A git worktree has its own root, so it gets its own space.
- Picking a space swaps the whole window to that space's tiles, tabs and active terminal, restored as you left it on this machine. Switching spaces never stops a terminal; the app only detaches while you are away.

### Organizing the rail

- **Reorder spaces:** drag a space row up or down within its host, or focus it and press `Alt+↑` / `Alt+↓`. Order is saved per client and host.
- **Collapse a host:** click the disclosure arrow beside a host name. A collapsed host still shows its connection status and a combined attention summary, so blocked or errored agents stay visible.
- **Attention badges and notices:** each space shows counts for agents that are `blocked`, in `error`, or `done`. Viewing a terminal clears only its `done` count; `blocked` and `error` follow the agent's status. When an agent becomes `blocked` or `error` outside the focused tile, or while the Combine window isn't focused (or is already in that state when a host connects), Combine shows an in-app notice at the top of the rail (up to 3 slots; past 3, the newest 2 appear with a `+N more` button). `done` raises no notice. On macOS, the dock icon shows the total number of `blocked` agents across connected hosts, plus the [Tracker](#the-tracker) items and questions that wait for you.

### The Tracker

Agents can leave you a note of what they need: a decision, a review, or work they suggest. Combine lists these for all your hosts in the **Tracker**, at the bottom of the rail above **Settings**. It appears with the first item. The number beside its name is how many items wait for you, in all spaces.

- **By space:** a flag with a number on a space's row says how many wait for you there. Click it to select the space and open what has waited longest. **Next** and **Previous** go through the others. The list shows **This space** or **All**; when this space has nothing, it says how many wait in others.
- **Groups:** **Waiting for you** and **To do** are open at first; **In progress**, **Blocked**, **Postponed** and **Done** are closed. Click a group's name to open or close it.
- **Read an item:** click it to open it in a popup, with its details, links and buttons. Drag the popup by its header, or resize it at an edge. It follows the item while it is open. Web links open in your browser. A link to a panel shows that panel, and a link to a Markdown file opens it as **Open file…** does, in the item's space.
- **Answer:** open an item or a question that waits for you, write in the box under it, and press **Send answer** or `Cmd+Enter`. `Enter` starts a new line. Combine keeps what you wrote if you close the popup or go to another item, but not when you quit. If **Send answer** is dimmed, the line under it says why. If the agent asks something else while you write, the box says that the question has changed and keeps your text.
  - **An item's answer** goes to its agent. The item shows how it stands and no longer counts as waiting while the answer is on its way. **Drop answer** takes it back while it waits. If it may not have arrived, the item counts again and has **Send again**.
  - **A question's answer** goes to its panel, which shows how it stands. **Answer on the panel** takes you there instead. In a tile, a click on the question goes there at once.
- **Go to the agent:** press **Go to terminal** in the popup, or click the line under the title in a tile. It shows the agent's terminal, or the space if the terminal is gone. Nothing is sent.
- **Start** (on a to-do) tells the agent to begin. The item then shows whether the message has arrived; **Drop request** takes it back while it waits, or stops following it. If **Start** is dimmed, point at it to see why.
- **Done** finishes an item and closes its window, unless you wrote an answer that isn't sent yet. **Reopen** in the **Done** group brings it back.
- **Postpone** puts an item away until later: in 1 hour, tomorrow or Monday at 9:00, or a date and time of your own, at most a year ahead. It waits in **Postponed**, isn't counted in the list or on the dock icon, and returns by itself at its time, without a sound or a notice. **Bring back** returns it at once. Questions can't be postponed.
- **In a tile:** click a tile's `+` and pick **Tracker**, or run **Show the tracker here** in the command palette, to have the list beside your terminals. While it is empty, it says what shows up there. Above it, **Show** picks all items, those of this space, or those of the selected agent, the one whose terminal is active. The rail has its own choice.

A new item never takes the keyboard, opens anything or moves the row you are pointing at. While your pointer is in the rail the list keeps its size: scroll it to see what has come in, or move the pointer away.

### Adding and closing spaces

Two actions in the rail manage the herdr spaces that herdr-core keeps on a connected host:

- **New space…** asks for an existing folder: type its path, which may start with `~/`, or click **Browse** to pick one, starting in your home folder. The space gets the folder's name unless you type another. If you have more than one host, choose the host first. **Create** checks the folder, adds the space and tries to start one shell in that folder. If the shell doesn't start, Combine tells you and leaves the space in place; inspect it from **Manage…** to start a shell later.
- **Manage…** (Manage spaces) lists every herdr space on the host, including empty ones. **Close space…** previews every terminal session that will end — both sessions in that space and dependent sessions started from a terminal in it (with their own space names) — and closes only after you confirm. Your project files on disk are not touched.
- **Rename a space or a terminal:** double-click its name in the rail. Or right-click it, or click its **⋯**, and pick **Rename…** (also in the command palette). Edit the name in the row: Enter keeps it, Escape cancels. A terminal with an empty name goes back to the name it had without yours. The herdr app shows the new name of a space too.
- **Close a space from its row:** right-click the space in the rail, or click its **⋯**, and pick **Close space…** (also in the command palette for the space in view). It asks the same question as **Manage…**; afterwards the space's finished terminals leave the rail with it. If herdr no longer has the space and only finished terminals keep it in the rail, the entry is **Remove from the list…**.
- If herdr-core can't confirm whether a create, start or close succeeded, Combine reports the outcome as unknown and never retries automatically. Open **Manage…** and click **Refresh** to check the current list.

## Agent terminals

[herdr-core](https://github.com/herdrdev/herdr-core) owns every terminal's PTY, scrollback and lifetime underneath Combine. Combine streams output live without polling.

### Terminal tabs

A tile can hold two kinds of terminal tab:

- **Follow-active (`.active-terminal`):** the default tab in a fresh space. It follows whichever terminal you pick in the rail or command palette. A layout tab holds at most one follow-active tab.
- **Pinned terminal (`.terminal/<instance>/<id>`):** stays fixed to one specific terminal. Click a tile's `+` button (or split a tile) and pick **Herdr terminal** to pin an existing terminal or start a new one in that tile.

### Input ownership

Several windows or `hc attach` sessions can watch the same terminal, but only one viewer owns keyboard input and sets the PTY size at a time. Other viewers see the terminal letterboxed at the owner's size. Typing in a terminal panel, picking it from a space click, tab dropdown or tile chooser, or clicking **Take input** claims ownership.

### Starting, ending and pasting

- **Add a terminal to the space:** click `+` on the selected space in the rail (or run **Add terminal** from the command palette) to start a plain shell or a project terminal template from `.workspace/panels/<id>/panel.json`. The menu shows the exact `env`, `argv` and `cwd`; picking an entry approves and runs that exact definition.
- **Ask an agent from a tile:** click a tile's `+` (or split) and pick **Describe…** to send a panel request directly to the last-focused running agent in that space. Combine types it into the terminal of Claude Code, Codex, OpenCode (`--standalone` too) or Antigravity. Codex takes it only while its message box is open and empty: close its menu or clear your draft first. For an agent it can't reach, **Describe…** is disabled and says why. If the agent doesn't start on the request, the box says so and keeps your text; look at the terminal before you send it again.
- **Menus in the rail:** right-click a space or a terminal, click the **⋯** on its row, or press `Shift+F10` on it, for what you can do with it: add a terminal, move or collapse a space, show a terminal or take its input, copy its folder or address, end it.
- **End or remove terminals:** use the terminal's menu in the rail, or open the command palette (`Cmd+K` on macOS, `Ctrl+K` on Linux) to run **End terminal…** on a running terminal, **Remove terminal** on an exited one, or **Stop events** on a terminal or agent session subscribed to space events in the selected space.
- **Image paste (macOS):** pasting an image with no plain text (`Cmd+V`, or `Ctrl+V` when the clipboard holds only an image) uploads it to that terminal's host folder and types the path into the terminal. On Linux there is no image paste and `Ctrl+V` always sends `^V`.
- **Inline images:** when a program such as Claude Code previews an image in the terminal, Combine draws it in place, as Ghostty does. This needs the kitty graphics protocol's Unicode placeholders; images sent another way (sixel, iTerm2, or placed directly) aren't drawn. They come back when you switch away and return. An image sent while the terminal wasn't shown stays blank, or shows an older picture the program replaced, until the program sends it again.
- **Modified keys:** while a TUI enables kitty keyboard protocol flag 1, modified `Enter` (`Shift+Enter`, `Ctrl+Enter`, `Alt+Enter`), modified `Tab`/`Backspace`, and `Escape` are sent in disambiguated form so agent TUIs can tell them apart from plain keys.

## Layout tabs

A space can hold up to 16 layout tabs, each with its own split layout of tiles. They sit above the tiles.

- **Add:** the **+** after the tabs (**+ New tab** while there is one), or **New tab** in the command palette.
- **Switch:** click a tab, or press `Enter` or `Space` on it. As a click on a space does, this puts the keyboard in the tab's focused terminal and takes its input. **Go to tab** in the command palette switches without doing either. `Cmd+Shift+[` and `Cmd+Shift+]` step to the previous and next tab; a step never takes a terminal from another viewer.
- **Reorder:** drag a tab along the strip, or press `Alt+←` or `Alt+→` on it.
- **Move a panel or a tile to another tab:** drag it onto the tab's label to put it in that tab's focused tile. Hold it over the label to switch to the tab and drop it exactly; `Escape` cancels and leaves you on the new tab. **Move panel to…** and **Move tile to…** in the palette list every tab. A terminal isn't moved to a tab that already shows it.
- **Rename:** double-click a tab, press `F2` on it, or choose **Rename tab…** in the palette. An empty name returns it to **Tab N**.
- **Close:** the tab's **×**, `Delete` on it, or **Close tab…** in the palette. Combine asks first if the tab holds a panel or a pinned terminal. Panels can be shown again from the palette and terminals keep running. The tab goes away in every window that shows the space.

The tabs are shared by every window on the space; which one a window shows is its own.

When an agent adds a panel to a tab you aren't looking at, the tab says **new** until you show it. Combine doesn't switch to it. If there are more tabs than fit, the `‹` and `›` arrows scroll to the others.

## Panels

Beside terminals, tiles can hold panels created by you or by agents in that space. Each tile is a tab stack; use the tile bar's icon buttons to add a panel (`+`), split right, split down or close a tile (hover one for its name). A tab's × appears when you point at the tab or give it keyboard focus. Drag split dividers to resize (double-click resets to 50/50). An agent asks you where to put a panel before making it, unless you asked for it from a tile with **Describe…**: name the tab and the place, such as "top right of Review".

To rearrange, drag a tab, or a whole tile by the empty part of its bar, onto another spot. Drop it on a tile's edge to make a new tile on that side, on the middle of a tile to add it there, or among the tabs to put it at that place. A tile that a move leaves empty closes, unless it is its tab's only tile, and `Escape` cancels a drag. From the keyboard, use **Move panel to…** (the focused tab) or **Move tile to…** (the focused tile) in the command palette.

### Panel lifetimes

- **Persistent panels** live in `<project>/.workspace/panels/<id>/` and survive restarts. Closing one removes its tab from the layout without deleting its files; reopen it from the command palette.
- **Scratch panels** live in the daemon's own data directory and are deleted when closed, or 7 days after their last change. Pin a scratch panel to move it into `.workspace/panels/<id>/` and keep it.

### What panels can show

| Type | How it's created | What it draws |
| --- | --- | --- |
| **Mermaid diagram** | Agent (`show_diagram` or `create_panel`) or `.workspace/panels/` | Mermaid 12.1.0 diagrams rendered with Pele, checked headless by the daemon before display |
| **Markdown note** | Agent (`create_panel`) or `.workspace/panels/` | Sanitized CommonMark (no raw HTML) with tables, read-only task lists (`- [x]`), clickable `http(s)` URLs, syntax-highlighted fenced code blocks, and `mermaid` blocks drawn as diagrams |
| **Static records** | Agent (`create_panel` with `renderer: "records"`) | Always scratch; opens in a popup over the app until you close or pin it. Draws tables (`row`, `issue`, `pull_request`, `check`), logs (`log`), charts (`series`) or the labelled fields of one thing (`object`) |
| **Plugin panel** | Panel picker (`+` → **Plugin**) or agent (`create_panel` with `plugin`) | Live data fetched by a JS loader in the daemon, drawn through a kind's View or a built-in records renderer (tables, details, diffs, logs, charts, labelled fields) |
| **Events panel** | Panel picker (**Built-in → Events**) or `create_panel` with `combine@1/events` | A live log of what happens in the space (see [The Events panel](#the-events-panel)); runs no loader and needs no approval |
| **Project file** | **Open file…** in the command palette, or agent (`show_file`) | A Markdown file of your project, in the same form as a note. The panel follows the file as it is saved; closing or removing the panel never changes the file |
| **Web page** | Agent (`create_panel` with `renderer: "web"`) or `.workspace/panels/` | A page of your project's own HTML, CSS and JavaScript files (Linux, or macOS 14 or later). See [Web pages](#web-pages) |
| **Local changes** | Panel picker (**Built-in → Local changes**) or `create_panel` with `combine@1/changes` | The diff of the project's files against a branch or commit, read by the daemon with `git`; needs no approval |

### Web pages

An agent can build a page for you: an explainer, a small tool, a dashboard. It opens in the tile you chose. To see all pages of a space in one place, click a tile's `+` and pick **Web**, or run **Show the web pages here** in the command palette.

Web pages need the app on Linux or on macOS 14 or later. On macOS they have been tried on macOS 27 only: an older version may lack a control Combine needs to hold a page to its sites, and then the page doesn't open and says why. On Linux a page also gets WebKit's sandbox where the system allows it. Elsewhere the line under the page says **without sandbox**; the page is held to its sites all the same.

- **What it may reach:** the button above the page names its sites. `any site` means the whole internet. A page can't reach Combine, your terminals or your files. A web page has no WebSocket: the engine follows a socket's redirect to sites the page didn't name.
- **Approval:** a page an agent made on that host opens by itself. One that came with a repository asks first: check who made it and its sites, then press **Open page**, which takes a press once the card has been there for a second. Tick **Allow changes** to let later versions open too. To take it back, choose **Stop allowing this page** in the `⋯` menu.
- **Keyboard:** click the page to type in it, or press `Enter` on its tab. `Escape` leaves it, and Combine's own shortcuts keep working. If a page closes while you type in it, the rest of what you type goes nowhere, not into a terminal.
- **Links** in a page don't open by themselves. Combine shows the address with **Open in browser**.
- **Changes:** when an agent changes the page, it reloads by itself and stays where you had scrolled. While you or an agent use the page, and for 10 seconds after, it waits; `New version.` then stands above it, and **Reload** loads it at once.
- **Data:** what you make in a page can be saved with the project, in `saved.json` in the panel's folder on that machine. It survives reloads and changes of the page, and is deleted with the panel. If you save from two windows, the last save counts. If `saved.json` is damaged, the page is told that loading failed, not that nothing was saved. What a page keeps only in the app stays on your Mac until you choose **Clear page data…**.
- **Colours:** a page can follow Combine's theme.
- **Checked first:** before an agent tells you a page is ready, it can load it in a hidden copy in your app and look at the result. You see nothing of that. The copy starts with no saved data and never touches yours, but it talks to the same sites as the page. The agent can also use that copy, to see whether its buttons and fields work.
- **An agent in your page:** an agent may click and type in the page you have open, to show you something. The line over the page then says which agent uses it, with **Stop**. Your own click or key in the page ends it too. For half a minute after you last clicked or typed there, no agent uses the page. What you type elsewhere, such as in a terminal, is never touched.

### Your running app as a tab

If your project runs a local server, its page can be a fixed tab in **Web**. Press **Add app URL…** there, and enter a name and the address as you would on the machine the project is on, such as `http://localhost:3000`.

This needs the app on Linux or on macOS 14 or later too. On macOS it has been tried on macOS 27 only, so a page may not open on an older version.

- **Another machine:** `localhost` is the machine the space is on. The page works as if you sat there, live reload included. Combine doesn't start the app: when nothing answers, the tab says so and opens the page once the app runs.
- **Other ports:** if the page itself calls another port, such as an API on 4000, add it under **Other ports**.
- **Port in use:** for an app on another machine, Combine needs the same port on your Mac. If a program has it, the tab names the program. Two machines' apps with the same port can't be open at the same time.
- **Who else can reach it:** while the page of another machine's app is open, programs and websites on your Mac can reach that app on `localhost` too, as with `ssh -L`. **Stop the page** in the `⋯` menu ends this.
- **Shared:** the list is in `.workspace/settings.json`. An app URL that came with a repository opens only after you press **Open**. One you remove in Combine waits for **Open** again if the repository brings it back.
- **Tested by agents:** an agent can open an app URL you approved in a hidden page, to see whether it works. That page isn't signed in and never has what your tab stores, and no agent clicks in your tab. But it is the same running app: what an agent adds or deletes in a test is really added or deleted. On Linux, your app sees the header `X-Combine-Step` on a page that an agent went to by its address: a number that only tells the agent's steps apart. For an app on another machine, the app's ports are taken on your Mac meanwhile, as they are for your own tab, until 2 minutes after the agent's last step. A program of yours that wants one of them can't start until then. Your own tabs go first: open an app of another machine at the same port, and the agent's page closes and stays away until you close that tab.
- **Not yet:** `https` with a certificate your Mac doesn't trust.

### How panels update

When an agent updates a Markdown note, the block you are reading stays where it is, and the blocks that changed get a bar on their left for 2 seconds. A note you left at the top stays at the top. Switch tabs or spaces and come back, and the note is where you left it, until you quit the app.

A fenced code block with the language `mermaid` is drawn as a diagram, in a note and in a project file. Press **Source** above it to see its code, and **Diagram** to go back. A diagram wider than the tile shrinks a little, and then scrolls sideways. If one can't be drawn, the note shows its code with the reason and the line to fix. A very large diagram, or a note with more than 50, also stays code and says why: ask the agent for a Mermaid panel instead.

To open a Markdown file of your project, run **Open file…** from the command palette. Type part of its name and press `Enter`, or type a path that isn't in the list, such as one in a hidden folder. The file opens in the focused tile; if it is open already, Combine shows it where it is.

To find text in a Markdown note, click the note and press `Cmd+F` (macOS) or `Ctrl+F` (Linux). Every match is marked, and the search starts from the part you are reading. Press `Enter` for the next match, `Shift+Enter` for the previous one, and `Escape` to close. The search ignores case. If the note changes while you search, the matches are updated and the note doesn't move.

To comment on a Markdown note or a project file, select some of its text and press **Comment**. With the keyboard, find the words with `Cmd+F` / `Ctrl+F` and use **Comment** in the find bar. **Add comment** keeps the comment as a draft until you send it, and **Send now** sends it to an agent, with the file, the lines and the words you selected.

- **Marks:** a mark at the right edge of the note stands for each comment: a bubble while it is open, `?` when the agent is waiting for your answer, and a tick once it is finished. Comments that start on the same line share a mark that shows how many there are.
- **The answer:** click a mark to open its card, with your words, the agent's last answer, and buttons to edit, send, answer or drop the comment. `Escape` closes the card. The card lies over the text, and an answer that arrives never moves the note.
- **When the text changes:** a comment moves with its words. If they were rewritten, the card says **Changed since** and shows what they were. If they can't be found any more, the comment has no mark and is only in the list under the panel, marked **No longer in the text**.
- **Issues and pull requests:** in a detail panel or the detail popup, select text in the description, a comment or a review and press **Comment**. The comment stays with that text: when the text is gone, or its words are, it is only in the list. The agent gets the words, who wrote them and the link. Text without a **Comment** button, such as a comment whose source gives no ID, can't be commented on by itself; use **Ask about this panel**.
- **Diagrams:** in a Mermaid diagram, also one in a note, click a node or a group and press **Comment**. Its marks and cards work the same way. Arrows, notes and nodes that are links can't be commented on by themselves; use **Ask about this panel** for those, or if you don't use a mouse. In a note's diagram, you can also press **Source** and select its code. The comment stays on its own diagram when the note changes. If that diagram has an error for the moment, the list says so.

To see what changed in a project file, press **Changes** (the ± button) in its tile's bar. The text stays as it is drawn: new words are tinted, words that are gone are struck through before them, and paragraphs, list items and table rows that are gone stand struck through where they were. A bar at the left edge marks each changed part.

- The line above the text says which commit it is compared with. Press it to choose another base, as in [Local changes](#seeing-local-changes); the choice holds for both.
- The arrows go to the previous and the next change.
- Struck-through text isn't part of the file: you can't select it, and find and comments pass over it.
- The marks follow the file as it is saved, and your commits within a few seconds. If you rename a file, its old text isn't found.

A link to lines of code shows them when it stands alone on its line or list item and is a GitHub permalink such as `https://github.com/owner/repo/blob/<full commit ID>/src/main.rs#L10-L20`. To get one, open the file on GitHub, press `y` and select the line numbers. A commit your project has is read from its own repository. For any other, the GitHub plugin asks GitHub with your `gh` login, after you approve that with the box's **Review sources** button.

#### The Events panel

Click a tile's `+`, pick **Plugin**, then **Built-in → Events**. Tick what you want to see: agents' status and turns, messages between agents, terminals, panels, layout changes, issues and pull requests, or plugins' events. The first two are ticked for you, so you can press **Place** at once.

To follow single events, tick **Specific topics…** and type their names with a space between them, such as `terminal.finished`, or `agent/build.*` for every name that starts the same way. A panel takes up to 16 names or prefixes (a start with `.*` or `/*` at its end), counting those behind the boxes you ticked. One prefix can stand for any number of events. **Events to keep** is how many lines stay, from 1 to 200. To change what a panel shows, close it and add another.

A line about an agent or a terminal starts with its name as it was then. Look for **blocked** in amber: that agent needs you. Click the name to go to the terminal, if it is still in this space. When two terminals have names that look the same, their IDs stand behind it.

The times are in your own time zone, and a date stands over the first line of a day unless the log starts today. Point at a time to see all of it, with its offset and the time as it was sent. Lines that you copy have that original time. All log panels work this way.

Text between quotation marks comes from another program: what an agent says it is doing, the start of a message one agent sent the others, a panel's ID, or an issue's title. Combine doesn't check it.

### Seeing local changes

Open a tile's `+` → **Plugin** → **Built-in → Local changes** to see what has changed in the project's files: committed on this branch or not, staged or not, new files included. Files that git ignores aren't shown. The panel follows the folder while you look at it, usually within a few seconds and less often in a large repository. **Refresh** reads it at once. Your place, your folds and your **Viewed** marks stay, but a file that changes loses its mark.

The line at the top starts with the folder shown: **Space's folder**, or the branch of another worktree. Agents often work in worktrees of their own. Press it to see all worktrees of the repository, wherever they are, with their folder, the agents and terminals in each, when each last changed and how many files differ. The last changed is on top: the menu looks for the newest edits while it is open, and moves the rows until you point at them or type. Type part of a branch, a folder or an agent's name to find one. Those without changes are dimmed.

The choice is this panel's own, so two Local changes panels can show two worktrees, and the tab says which. An agent can also open one of its own worktree: ask it to. Comments, **Viewed** marks and folds stay with the worktree they were made in, and what you ask an agent there names that folder. If a worktree is removed, the panel says so and keeps your choice until you make another. In a space that is a subfolder of the repository, you see the same subfolder of the other worktree.

Next to it the line says what the files are compared with. Press it to choose:

- **Where the branch began (automatic):** the commit where your branch left the default branch. Combine never fetches, so `origin/main` is as old as your last fetch.
- **Last commit (uncommitted changes only)**
- **Another branch or commit…:** type a branch, a tag or a commit. The files are compared with the commit where your branch left it.

The choice is the space setting `git.base`, so every Local changes panel of the space follows it, whichever worktree it shows. Next to it you see the commit, a merge or rebase under way with its conflicts, and how many files aren't shown. Combine only reads the repository: it never writes to it, and runs none of its hooks or filters. The host needs [git 2.38 or newer](install.md#requirements), or 2.45 for a partial clone.

**Reviews** in that line puts the review comments on your branch's open pull request on the files here. Press it, and approve it the first time; the menu on it turns it off again. A comment sits under the lines it was written on if they are here exactly once, together with the lines just above them and near the same place; otherwise it is at the top of its file, with its code, as **Not in these changes**. With a base you chose yourself, none of those lines may be one the changes add or remove. In a folder below the top of the repository, comments on other folders are counted in the line and not shown. **Address this** works as on a pull request's diff. The panel type behind it, GitHub's **Branch reviews**, can also be opened on its own. The choice is the space setting `git.reviews`. A panel that shows another worktree has the comments on the pull request of the branch checked out there, without asking you again, for at most four other worktrees of a space at a time. The line says so when no branch is checked out there, or when its branch has no open pull request or no comments.

### Working with tables

Records tables and kind View tables support:

- **Sorting:** click a sortable column header (or press `Enter` on it) to toggle ascending, descending and original order. In a View table, only columns whose kind defines a `sort` are sortable.
- **Filtering:** type in the free-text filter box, or open a column's funnel button for per-column text and value filters. Records tables put a funnel on every column; a View table only on columns its kind marks `filter: true` (the starter issue and pull request kinds don't). Filters and sorting apply to loaded rows only.
- **Coming back:** a table remembers its columns, sorting, filters and your place, and a list your place. In a detail popup they last through a reload and a switch of tabs, until you close the popup.
- **Columns:** open **Columns** in the toolbar to show, hide, reorder or rename columns, and drag column separators (or use `←`/`→` on a focused separator) to resize. Double-click or press `Enter` on a separator to fit width.
- **Paging:** paged kind Views show **Load more** below the View when more records are available (infinite-paging Views also fetch the next page when you scroll to the end). Direct records tables show only their first page, with no **Load more**. While an app is connected, an interval or event refresh with unchanged inputs reloads the first page and up to 16 of the later pages you loaded, then swaps them in at once. A refresh you ask for, or a changed input, goes back to the first page. If no app is connected when the first page finishes, the refresh publishes just that page. Private detail views also refresh only the first page.
- **Copy:** press `Cmd+C` / `Ctrl+C` on a focused row to copy its visible columns, tab-separated.

### Following a log

A log follows its newest line. Scroll up, or press **Pause**, to stop it where you are: new lines wait, and the button says how many. Press it again (**Resume**), or scroll back to the end, to follow the log again. A log that keeps growing holds up to its newest 5,000 lines, fewer when they are long.

### Seeing all of a record

A panel shows only some of what its source sent. To see every field of one record, focus its row and press `Cmd+I` (macOS) or `Ctrl+I` (Linux), or right-click the row and choose **Show all fields** (**Copy as JSON** is there too). It works on tables and lists, on the files of a diff, on a log's lines, in detail panels and popups, and as **Show all fields** in the command palette. For a plugin's author it answers "did my loader send it?".

- **Moving on:** the sheet stays open while you move through the rows, and shows the one you are on. `Tab` goes into it.
- **Closing:** press `Escape`, `Cmd+I` / `Ctrl+I` again, or click the × in its corner.
- **Copying:** **Copy as JSON** copies the whole record, also the parts the sheet shows closed.
- **After a refresh** the sheet shows the record's new values. If the record is gone, it keeps the last ones and says so.
- **Names and values** are the source's own, and nothing is hidden, so look at who sees your screen when a source sends something private.
- **Numbers:** a whole number above 9,007,199,254,740,991 is shown rounded, and names that are whole numbers come first. A source that needs such an ID should send it as text.

In a log, `Cmd+I` / `Ctrl+I` takes the newest line in sight and pauses the log. **Previous** and **Next** go through the lines. Press **Resume** in the log's toolbar to follow it again. Charts don't have it, nor do panels that show labelled fields, which hide nothing.

### Retrying a failed panel

When a plugin panel (placed or in a detail popup) shows **Failed** or **Last run failed**, fix the cause named in the error line. If **Retry** is offered below it, click it to run the loader again; you don't need to remove and re-add the panel. A configuration problem (such as a lockfile mismatch, or a missing or invalid parameter or setting) offers no **Retry** when the panel has no result, because no loader ran. Fix the file or setting instead.

While a retry is running, the status line shows `· retrying…` until a new result or failure arrives, or for about 15 seconds (an app estimate, because the wire doesn't report in-progress runs). On a **Failed** panel with no result yet, a repeat failure ends `· retrying…` immediately even if the message is the same. On **Last run failed**, a repeat failure with the same message waits out the 15 seconds before offering **Retry** again.

### Asking about a panel

Press the speech bubble on a tile (**Ask about this panel**), or **Ask** in a records popup, write what you want to know or change, pick the agent and press **Send** or `Cmd+Enter` (`Ctrl+Enter` on Linux). `Enter` alone starts a new line, and `Escape` closes the box and keeps what you wrote. Combine types the request into that agent's terminal. If it can't be typed yet, or no agent is chosen, the request waits and says why.

Under the panel, one line says where the request that needs you most stands, such as **Working**, **claude-code asks** or **Done**. **Show** lists the requests with their answers, and there you can **Answer**, **Drop request** or send one again. Dropping a request doesn't stop the agent. **May not have arrived** means it may already have been typed: look at the agent's terminal before pressing **Send again**. Nothing opens or takes the keyboard by itself when an answer arrives.

In a records popup, the popup stays on its panel while the box is open. If the panel is removed while you are writing, the popup keeps your text for you to copy.

Closing a scratch panel drops its unfinished requests, and Combine says how many before it does. Requests belong to their panel: when a panel's folder disappears from the project, for example because you switch to a git branch without it, its requests are gone too.

## Plugins and kinds

A **kind** is a shared data contract and declarative View — for example, an issue list or a pull request diff. Several plugins can fill the same kind, so GitHub, Jira and Linear issues look and behave the same way.

Combine ships seven built-in kinds:

| Kind | What it shows | Selection |
| --- | --- | --- |
| `combine@1/issue-list` | Issue table (ID, Title, State, Assignees, Labels, Updated) | Sets `selected_issue` |
| `combine@1/issue-detail` | Issue fields, Markdown body, comments with coverage, links | Reads `selected_issue` |
| `combine@1/pr-list` | Pull request table (ID, Title, State, Author, Assignees, Checks, Review, Updated) | Sets `selected_pr` |
| `combine@1/pr-detail` | Pull request fields, Markdown body, reviews with their verdict, comments, links | Reads `selected_pr` |
| `combine@1/checks` | Check runs table (Name, State, Subject, Finished) | Reads `selected_pr` |
| `combine@1/diff` | Files with their changes, in one or two columns | Reads `selected_pr` |
| `combine@1/branch-review` | Review comments of the checked-out branch's pull request, by file | None |

### Reading a diff

Each file has a header with its path, status and line counts. It stays at the top while you read the file; click it to fold the file. Added, removed and changed lines have their own background and sign (`+`, `−`, `~`), and on a changed line the words that differ are marked. A wide panel shows old and new side by side; a narrow one shows one column.

- **Long diffs:** large files start folded, and an open one shows 500 lines at a time, with a button for more.
- **Long lines:** scroll them sideways, or turn on **Wrap long lines** in the toolbar.
- **Changed files:** a wide panel lists the files as a tree beside the diff, and marks the one you are reading. Click a file to go to it. In a narrower panel, open the tree with the **Changed files** button at the left of the toolbar; a very narrow one has no room for it.
- **Viewed:** press the dot at the right of a file's header or in the tree, or `V` on the file, once you have read it. The file folds and the dot becomes a tick. When the file changes, the tick goes and the file opens again. That includes a rebase onto a `main` that changed the same file. In a popup the ticks last until you quit Combine.
- **Copying:** select code and copy it. Line numbers and signs are left out, and in two columns you get the side you started on. A long selection holds every line between its ends, folded files too. A line starting with `⋯` stands for lines the diff doesn't have. Select-all also picks up headers and notes, and only the lines near the screen.
- **Comments:** click a line's number, drag over several, or press `C` on a line to comment on it. **Add comment** keeps the comment as a draft until you send it, and **Send now** sends it to an agent.
  - **Under its lines:** each comment sits under the lines it is about, with where it stands and what the agent answered. You can edit, send, answer or drop it there. **Show all** opens the list under the panel, which has the whole text.
  - **Counts:** a file's header and its row in the tree show how many comments aren't finished. A `?` means the agent is waiting for your answer. A folded file stays folded.
  - **Going to one:** in the list, click a comment's file and lines to see them in the diff.
  - **When the code changes:** a comment moves with its lines. If they are gone, it sits under the file's header with the code it was about, marked **Outdated**. In **Local changes** the same happens when the files are compared with another commit than before, as after you commit, and the file was edited since. Once it is finished too, it is only in the list.
- **Reviewers' comments:** the diff of a GitHub pull request shows what its reviewers wrote on lines, as **Review** with the reviewer's name. Combine only reads them.
  - **Under its line:** you see the first comment and the latest reply. **Show all** opens the whole thread, and **Open in browser** goes to it. A resolved thread is one line; click it to open it.
  - **Address this:** hands the thread to an agent. It opens the comment box on the thread's lines with `Address this comment.` in it, which you can replace; **Add comment** keeps it, and leaving it as it is keeps nothing. The agent gets the reviewers' words as a quote. Your comment sits under the thread and says whose comment it is about; click that to go to the thread. The agent answers in Combine, and replies on GitHub only if you ask it to.
  - **At the top of a file:** threads whose line isn't in the diff any more, marked **Outdated** or **Not in the diff shown**, and comments on the whole file. A file that left the diff has an entry at the end of the list with its threads.
  - **Counts:** a person with a number, in a file's header and in the tree, says how many threads are open.
  - **Hiding them:** press **Reviews** in the toolbar, which also says how many are open. Press it again to bring them back.
- **Colour:** code is coloured by the file's type. It is added as you reach each part; extremely long lines stay plain, and code that begins partway through a comment or a string can be coloured wrongly.
- **Coming back:** a panel showing a list of files remembers your place, what you folded or marked viewed, the wrap setting, whether the tree is open and whether reviewers' comments are hidden. A popup remembers the wrap setting, the tree and the ticks for every diff you open in one, until you quit Combine. Your place, what you folded and whether reviewers' comments are hidden last until you close the popup.

### The Plugins screen

Click **Plugins…** in the rail and choose a host. The screen lists the plugins installed there and the starter plugins you can add. Every change shows what it will do first, and nothing happens until you click to confirm it.

- **Install a starter:** click **Review** next to it, read what it runs on the host, then click the install button. The button also names how many sources and tools you're approving.
- **Install from a folder:** enter the full path of the folder on that host and click **Review**, then **Install**. This installs for the whole host and approves no source. If the plugin needs sources, click **Review sources** in the notice that follows (or in the list) to approve them.
- **Update or repair:** click **Review update** or **Repair** on the plugin. An update marks what is new and lists what the plugin no longer uses; a source it drops keeps its approval, if it has one.
- **Keep your panels running after an update:** an update makes the plugin's panels ask for your approval again. If the review offers **Also approve the N panels you already use**, tick it to approve them with it. The review names the panels, their folders and anything new they could use. If you updated without it, or with `combine plugin setup`, click **Approve panels** on the plugin. Only panels whose parameters and settings are as you approved them are included; the others ask one by one. So do all of them if `combined` restarted since the update, and any panel that `combined` hadn't found approved since its last start: after an upgrade of Combine, open your spaces once before you update a plugin.
- **Install a missing program:** when a plugin says it needs a program that isn't installed on the host, such as `acli`, install it there, sign in with the command it names, then click **Reload list**. A starter's program is looked for in the same folders as `combine plugin setup` does. If it only moved between them, click **Review setup** to use the new path.
- **Approve sources:** click **Review sources**. A source that isn't set up on the host has to be added there first; the review says how.
- **Uninstall:** click **Uninstall** and confirm. Panels you placed stay and show **Plugin missing** (unless a project can fall back to the whole-host copy, which the review says), and sources and approvals are kept. If a project's folder is gone, its plugin is listed as such and you can uninstall it.

**Show files** in an install or update review lists every file and what changed. To also see panel types, kinds and events, use `combine plugin install <dir> --show-files`.

The review hides the values of environment variables and shows only their names. A secret written into a command argument or a URL is shown, so keep secrets in the environment. If the screen says another plugin change is in progress, try again in a moment. If it says a change may or may not have been made, check the list before doing anything else.

The screen needs `combine` installed next to `combined` on the host, as the release installer does. A new install for a single project is done with `combine plugin install <dir> --project <path>`.

### Starter plugins

The [daemon/CLI archive](install.md#1-install-combined-and-combine) bundles starter plugins for GitHub, Jira and Linear. Install them from the [Plugins screen](#the-plugins-screen), or run `combine plugin setup <provider>` on each agent host as the user who runs `combined`, not on a separate desktop client. Both show the plugin and its source grants and ask once before changing anything. Neither signs in, places panels or approves panel execution or space settings.

For `gh` and `acli`, setup checks a fixed directory rather than your shell's `PATH`: on macOS arm64 it uses `/opt/homebrew/bin`; on macOS x86_64 (including under Rosetta) it uses `/opt/homebrew/bin` if that directory exists and otherwise `/usr/local/bin`; on Linux it checks `/usr/bin` then `/usr/local/bin`.

#### GitHub

1. Install the [GitHub CLI](https://cli.github.com/) and run `gh auth login` for GitHub.com. The detail, checks and diff panels are verified with `gh 2.106.1`.
2. In **Plugins…**, click **Review** next to `github`, check its `gh` definitions and install. Or run `combine plugin setup github` on the host.
3. Place **Issues**, **Pull requests** or **Action runs** from the GitHub plugin in the panel picker. They use the space's GitHub checkout unless you set `github.repo` to `owner/name` in `.workspace/settings.json`. Issues and Pull requests can also filter with `github.assignee`. Select a row to open details, or place **Issue detail**, **Pull request detail**, **Checks** and **Diff** where you want them. **Branch reviews** lists the review comments of your checked-out branch's pull request; [Local changes](#seeing-local-changes) uses it to show them on the files.

#### Jira

1. [Install Atlassian CLI (`acli`)](https://developer.atlassian.com/cloud/acli/guides/install-acli/) and `gh`. Run `acli jira auth login` to sign in to Jira Cloud, then `acli jira auth status` to verify the site. Run `gh auth login` for GitHub.com if you haven't already; the Jira detail panel uses `gh` for pull request lookup.
2. In **Plugins…**, click **Review** next to `jira`, check the definitions for both programs and install. Or run `combine plugin setup jira` on the host.
3. From an issue URL like `https://acme.atlassian.net/browse/ENG-123`, use `acme.atlassian.net` (the `*.atlassian.net` host, without `https://` or a path) for `jira.site`, and `ENG` (the project key before `-123`) for `jira.project`. Set both in the panel picker or add them to `<project>/.workspace/settings.json`:

   ```json
   {"version":1,"settings":{"jira.site":"acme.atlassian.net","jira.project":"ENG"}}
   ```

4. Place **Open issues** and **Issue detail** from the Jira plugin in the panel picker. When you select a GitHub.com pull request in this space, the placed Jira detail panel shows the issue for the first matching project key in the PR's title, branch, then body. Separately, a GitHub issue whose title contains a matching key gets a typed Jira `relates` link in the Issues panel when `jira.site` and `jira.project` are valid. That link doesn't require fetching the Jira issue.

#### Linear

1. In your Linear account's **Security & access** settings, create a personal API key. Prefer a read-only key restricted to the team you want to use. Put the key in the [daemon's service environment](#linear-api-key-on-the-daemon) and restart the service.
2. In **Plugins…**, click **Review** next to `linear`, check the official Linear MCP server and its three tool grants and install. Or run `combine plugin setup linear` on the host. Neither reads or stores the API key.
3. From an issue URL like `https://linear.app/acme/issue/ENG-123/example`, use `acme` (the workspace slug) for `linear.workspace`, and `ENG` (the team key from `ENG-123`) for `linear.team`. Set both in the picker or in `<project>/.workspace/settings.json`:

   ```json
   {"version":1,"settings":{"linear.workspace":"acme","linear.team":"ENG"}}
   ```

4. Place **Linear issues** from the Linear plugin in the panel picker and select a row to open its details. Place **Linear issue detail** too if you want to keep it open beside the list.

#### Placing and approving starter panels

Open a tile's `+` → **Plugin** to place a starter panel. Saving a space setting in the picker approves that value; editing `.workspace/settings.json` directly does not (keep existing keys under `settings` when editing by hand). The picker approves a new panel for you only when every setting value it reads is already approved. Otherwise the panel says **Needs your approval**: click **Review and approve** in it (or in the detail popup). The sheet says in a few lines what the panel runs with, how many commands and tools it may use (open the count to see them) and where it runs. Setting values you haven't approved yet are in a box at the top. Check them, since they may come from the project's files. Approving accepts them too. A value marked "set in this panel's file" may come from the project too. **Details** has the full text, with where each value was set.

#### Linear API key on the daemon

The host's `settings.json` holds `bearer_env: "LINEAR_API_KEY"`, the name only. Don't put the key itself in either the host's `settings.json` or the space's `.workspace/settings.json`. Set it on the `combined` service, not just in the shell that runs setup. Enter the key in a private file only after the permission step succeeds. Use an editor that preserves mode `0600` while writing and doesn't leave backup, swap or history copies of the key. Don't paste the key into a shell command or commit the file.

**macOS (launchd).** Restrict the installed plist before editing it:

```sh
plist="$HOME/Library/LaunchAgents/com.squashmerge.combined.plist"
chmod 0600 "$plist"
```

Once `chmod` succeeds, edit that plist. Add this inside the outer `<dict>` (or add the key to the existing `EnvironmentVariables` dictionary), replacing the placeholder with your key:

```xml
<key>EnvironmentVariables</key>
<dict>
    <key>LINEAR_API_KEY</key>
    <string>REPLACE_WITH_LINEAR_API_KEY</string>
</dict>
```

Reload the installed agent; use `bootout` only if it's already loaded:

```sh
launchctl bootout "gui/$(id -u)" "$plist"
launchctl bootstrap "gui/$(id -u)" "$plist"
```

**Linux (systemd user service).** Prepare a private environment file before editing it. This keeps any existing file contents:

```sh
(
  set -eu
  umask 077
  file="$HOME/.config/combine/linear.env"
  mkdir -p "$HOME/.config/combine"
  test ! -L "$file"
  if [ ! -e "$file" ]; then
    (set -C; : >"$file")
  fi
  test -f "$file"
  chmod 0600 "$file"
)
```

Once preparation succeeds, edit `~/.config/combine/linear.env` and add `LINEAR_API_KEY=REPLACE_WITH_LINEAR_API_KEY`, replacing the placeholder with your key. Run `systemctl --user edit combined.service` and create a drop-in that holds only the path, not the key:

```ini
[Service]
EnvironmentFile=%h/.config/combine/linear.env
```

After saving, reload and restart:

```sh
systemctl --user daemon-reload
systemctl --user restart combined.service
```

## Selection and the detail popup

Panels in a space coordinate through **selection keys** such as `selected_issue` and `selected_pr`, held per client connection and space.

- **With a detail panel in sight:** clicking or pressing `Enter` on a row in an issue or pull request list updates every placed detail panel in the space that follows that key, regardless of tile or plugin. For example, clicking a GitHub PR updates placed GitHub **Pull request detail**, **Checks** and **Diff** panels, and updates a placed Jira **Issue detail** panel if it finds a matching Jira key.
- **Without a detail panel in sight (detail popup):** if you can't see a detail panel that follows that selection, clicking or pressing `Enter` on a list row opens a **detail popup** with the matching View. A detail panel behind another tab of its tile, or in another layout tab, follows the selection too, but the popup opens all the same:
  - GitHub, Jira and Linear issue lists open that plugin's issue detail.
  - GitHub pull requests open a three-tab popup: **Detail**, **Checks** and **Diff**. A pull request over GitHub's limit of 20,000 changed lines shows its files 50 at a time, with **Load more**. A file GitHub sends no changes for, such as a binary or very large one, has a link to them. This needs one more approval of the GitHub plugin's sources, which **Plugins…** asks for when you update the plugin.
  - **Comments:** select text on the **Detail** tab, or lines on a pull request's **Diff** tab, and comment as in a panel. The comments stay as drafts in the popup until you press **Send**, which types all of them into the agent you chose, as one message. The answer comes in that agent's terminal. Nothing is posted to GitHub.
  - **Closing with comments not sent** asks first: **Keep open**, or **Discard and close**. If the popup goes for another reason, such as a related link or another space, the comments stay: open the pull request again, or press **Show** on the line in the space.
  - **Quitting** (`Cmd+Q`), closing the window and reloading also ask while a popup's comments aren't sent. Quitting from the Dock or the app switcher, and logging out, don't ask, and drop them. If the window has hung, quit again after 2 seconds.
  - If Combine can't tell whether a message arrived, it says so. Look in the agent's terminal before you press **Send again**.
  - **Move and resize:** drag the popup by its header, and its edges or corners to resize it, for example to give a side-by-side diff the whole window. It opens again where you left it. Double-click the header for the standard size. See [Popups](#moving-and-resizing-popups).
  - Dismiss with the × in its corner, `Escape`, or a click on the backdrop. Dismissing keeps the row selected and writes no project files or tiles.
  - If the popup says **Needs your approval**, click **Review and approve** right inside the popup. On a pull request's popup one approval covers all the tabs that wait: the sheet names them and says once what they may do. If a tab changed while you were reading, the others are approved and the sheet asks about that one again. The sheet's **Runs in** says where the approval counts. For GitHub's popup that is every space on the host, also projects you add later, until the plugin changes. For Jira's and Linear's issue popup, which read the space's settings, it is this space.
- Press `Escape` on a focused list row to clear the selection, where the list's View supports clearing it.

### Moving and resizing popups

The detail popup and the records popup each remember one place and size on this machine, for all your spaces.

- **Move:** drag the header. **Resize:** drag an edge or a corner. `Escape` while you drag puts the popup back.
- **Standard size:** double-click the header.
- **With the keyboard:** press `Tab` until the grip in the lower right corner shows (`Shift+Tab` from the × of the detail popup gets there at once). The arrow keys resize, `Alt` with an arrow key moves, `Shift` takes bigger steps, and `Home` restores the standard size.

A popup always stays inside the window. In a smaller window it shrinks, and it gets its size back when the window grows. Until you resize it, it is as large as what it shows.

## Clickable related links

Issue and pull request details include **Detail links** and **Record links** sections (for example, Jira issue keys extracted from a GitHub issue's title when `jira.project` and `jira.site` are configured).

Each link entry can offer up to two separate controls:

- **Open in browser:** opens an `http://` or `https://` URL in your system browser (Combine's webview never navigates).
- **Open detail:** follows a related issue or pull request reference inside Combine. Offered from the built-in issue and pull request detail Views, it reaches GitHub issues and pull requests on `github.com`, Jira issues on the space's resolved Jira site, and Linear issues in its resolved workspace and team through the starter plugins. If you can see a matching detail panel, that panel updates; otherwise the detail popup opens or updates with the related item. Works from both placed detail panels and inside the detail popup.

## Approvals and trust

Repository files, agent-built panels, CLI output and MCP tool responses are **untrusted data**. Nothing checked into a repository runs on its own. Static Mermaid diagrams, Markdown notes and static records run no code, so they render sanitized without approval.

When a panel runs code or reaches an external tool on your host, Combine enforces four separate gates. Approving one never grants another, with one exception: installing a starter plugin, from the app or with `combine plugin setup`, also approves the sources its review names, in one step.

1. **CLI allowlist (`combine approvals`):** `~/.config/combine/settings.json` defines each allowed executable (absolute path), fixed argument template and typed argument slots. Loaders can call only labels you approved, with **Review sources** in the app or in a terminal on the host:
   ```sh
   combine approvals list
   combine approvals approve <label>
   combine approvals revoke <label>
   ```
   Editing an entry changes its hash and suspends it (`changed`) until you approve it again.
2. **MCP sources (`combine approvals mcp`):** scheduled plugin loaders can call MCP tools only on servers and exact tool names you approved for the host, with **Review sources** in the app or on the host. On the host you can inspect proposals from Claude Code or OpenCode configs, approve a proposal or stored definition, and approve each tool separately:
   ```sh
   combine approvals mcp list --project ~/projects/your-repo
   combine approvals mcp approve <name> --proposal --project ~/projects/your-repo
   combine approvals mcp approve-tool <label> <tool>
   ```
   For HTTPS servers, `settings.json` stores only `bearer_env` (the variable name), never the secret. Stdio MCP servers are supported on macOS; HTTPS works on both macOS and Linux.
3. **Plugin installs (the Plugins screen or `combine plugin install <dir>`):** nothing is installed until you confirm a summary of the plugin, its panels and its sources. The command asks `Approve? [y/N]` on `/dev/tty`, and `--show-files` adds every file and its SHA-256 hash (or what changed), panel types, kinds, event declarations and capabilities; reinstalling an unchanged plugin skips the prompt. For the three shipped starters only, the app and `combine plugin setup` install and approve the named sources in one step.
4. **Panel execution manifests (`combine trust` or the app):** every plugin panel has a hashed execution manifest covering the space folder, plugin hash, panel type, declared capabilities, resolved parameters, space settings read, and kind contract/selection reads. Until approved, the panel shows **Needs your approval** and runs nothing. Approve with **Review and approve** in the panel, or on the host:
   ```sh
   combine trust list
   combine trust approve <manifest hash>
   ```
   A panel's approval counts in its space. A **detail popup** is the exception: one approval counts in every space on that host when the plugin is installed for the whole host and the popup takes nothing from the space's settings or the list's own file, as with GitHub's. A project you clone later then opens the popup, and runs the plugin's approved commands in its folder, without asking. To take that back, delete its entry from `popups` in `trust.json` on the host; the popup then asks again in every space, except where you approved it, or a panel with the same setup, for that space alone. Uninstalling the plugin stops the popup too, but installing the same files again doesn't ask.
   After a plugin update, the [Plugins screen](#the-plugins-screen) can approve the panels you already use together.
   The sheet in the app is a summary; its **Details** say exactly when Combine asks again and hold the same text as `combine trust approve`. Approving a panel also approves the space-setting values it reads. It doesn't approve the panel's sources: those need their own approval (1 and 2 above). Combine asks again when the plugin's files or anything else in the manifest changes. If only the value of one of those settings changes, and you already approved it or save it in Combine, it doesn't ask. Selecting something else doesn't ask either. Placing a panel from the picker — or an agent creating one with `create_panel` — auto-approves its initial manifest only when every setting value it reads is already user-approved; otherwise it waits as **Needs your approval**.
5. **Web pages:** a page an agent makes on a host with `create_panel` may load there, with its later changes, for the sites its `panel.json` names. Any other page, such as one that came with a repository or a copy, waits for you. You approve or stop one in its tile. On the host, `combine trust list` also names the saved approvals of pages, and this takes one back; a running daemon closes the page when it sees the change:
   ```sh
   combine trust revoke <panel> [--project <path>]
   ```

## The agents' MCP server

Register `combine mcp` once per host, or per project, as shown in [install.md](install.md#register-the-mcp-server). When an agent connects, `combined` matches it to its space using `HC_TERMINAL_ID` and `HC_TERMINAL_SOCKET` (set by herdr-core), or falls back to the nearest listed space containing its working directory.

### Available MCP tools

| Group | Tools | What agents can do |
| --- | --- | --- |
| **Panels** | `show_diagram`, `create_panel`, `show_file`, `update_panel`, `panel_status`, `list_panels`, `list_tiles`, `remove_panel`, `refresh_panel` | Draw and fix Mermaid diagrams, write Markdown notes, show a Markdown file of the project and follow its saves, pop up scratch records tables/logs/charts, find the tile you named, place or refresh plugin panels, and remove panels |
| **Web pages** | `page_check` | Load a page of the space, or an app URL you approved, in a hidden copy in your app, and get its errors, its console and a picture |
| | `page_read`, `page_act` | Read the page, or click, type and scroll in it: in the hidden copy, or in the page you have open, where Combine says so |
| **Requests** | `respond` | Answer the requests you write on a panel, which reach the agent as a `[combine request]` prompt |
| **Tracker** | `tracker_add`, `tracker_update`, `tracker_remove`, `tracker_list` | Register what you have to do or decide while you are elsewhere, keep its status right, take it off, and list the space's items |
| **Loaders & sources** | `run_loader`, `list_sources` | Test a loader in the sandbox against approved CLI sources and inspect which CLI and MCP sources exist on the host |
| **Kinds** | `list_kinds`, `get_kind` | Discover built-in and installed kinds available in the space and read their definitions |
| **Space events** | `emit_event`, `list_event_topics`, `subscribe_events`, `unsubscribe_events` | Coordinate across agents and panels on `agent/<name>` or plugin topics, and opt in to receiving matching events (see [Events sent to agents](#events-sent-to-agents)) |

Modern MCP clients (protocol `2026-07-28`) also receive:

- **Built-in skills:** `skill://combine/panels/SKILL.md`, `skill://combine/loaders/SKILL.md` (with `references/streaming.md`), `skill://combine/space-events/SKILL.md`, `skill://combine/web-pages/SKILL.md` and `skill://combine/plugins/SKILL.md` (with `references/view-language.md`, `references/pages.md` and the record JSON schemas).
- **Events extension:** `events/list`, `events/poll` and `events/stream` for polling or streaming space events without typing prompts into the terminal.

A shared OpenCode or Codex service runs the agents of many terminals, so `combine mcp` doesn't trust the terminal ID it inherits from one, and matches that agent by its folder instead. An MCP server inside a Claude Code, Antigravity or `opencode --standalone` terminal is matched to the terminal.

No MCP tool can approve CLI entries, MCP servers or tools, plugin installs, repo panels, or space settings, or uninstall a plugin.

### Events sent to agents

An agent asks for a space's events with `subscribe_events`. What happens depends on the agent:

| Agent | Events |
| --- | --- |
| Claude Code | Go to its session's inbox (macOS). When Combine can't use the inbox, or the session was started with an option that bypasses permission prompts, they are typed into its terminal. |
| OpenCode | Queued in its session's inbox, when it runs OpenCode's shared service. Never typed. |
| `opencode --standalone`, Antigravity | Refused. |
| Codex | Refused for now. |

You have nothing to set up for Claude Code, or for an OpenCode that runs its shared service. Combine adds no hook or plugin to either. For OpenCode, Combine reads OpenCode's own local service file and sends its password only to that service on the same machine.

Claude Code doesn't answer when Combine writes to its inbox, so Combine can't tell that the agent read the events; Claude Code may hold them for your approval. It shows them as a message from another Claude session, labelled `[combine events]`. The agent doesn't need to reply to them.

A terminal with a subscription has a mark in the rail that says which way events go. An OpenCode session that Combine can't match to a terminal has its own row under the space's terminals. To stop events, select the space and run **Stop events** from the command palette, or have the agent call `unsubscribe_events`. Subscriptions don't survive a daemon restart.

## Keyboard basics

| Context | Shortcut | Action |
| --- | --- | --- |
| **App** | `Cmd+K` (macOS) / `Ctrl+K` (Linux) | Open or close the command palette (spaces, terminals, panels, actions such as **Move panel to…** and **Move tile to…**, retry hosts, settings) |
| **App** | `Cmd+,` (macOS) / `Ctrl+,` (Linux) | Open **Settings** (theme, Follow herdr, fonts) |
| **Markdown notes** | `Cmd+F` (macOS) / `Ctrl+F` (Linux) | Find text in the focused note (`Enter` / `Shift+Enter` for the next or previous match, `Escape` to close) |
| **Markdown notes** | `Tab` to a comment's mark, then `Enter`; `Escape` | Open the comment's card; close it |
| **Request box** | `Cmd+Enter` (macOS) / `Ctrl+Enter` (Linux), `Escape` | Send the request; close the box and keep the draft |
| **Rail** | `Alt+↑` / `Alt+↓` | Move the focused space up or down within its host |
| **Rail** | Menu key or `Shift+F10` | Open the menu of the focused space or terminal |
| **Layout tabs** | `←` / `→` / `Home` / `End`, then `Enter` or `Space` | Move along the tabs, then show one |
| **Layout tabs** | `F2`, `Delete` or `Backspace` | Rename or close the focused tab |
| **Layout tabs** | `Alt+←` / `Alt+→` | Move the focused tab |
| **App** | `Cmd+Shift+[` / `Cmd+Shift+]` (macOS) / `Ctrl+Shift+[` / `Ctrl+Shift+]` (Linux) | Previous / next layout tab |
| **Split divider** | `←`/`→` or `↑`/`↓` (`Shift` for 10%, `Home`/`End` to limits) | Resize a focused split divider |
| **Tables & lists** | `↑` / `↓` / `Home` / `End` / `PageUp` / `PageDown` | Move focus across rows (in kind View tables, type-ahead also matches the first visible text column; in View lists, the first text in each item) |
| **Tables & lists** | `Enter` | Records table: open the row's URL. View table or list: run the row's click actions (in the starter lists, select the row) |
| **View tables & lists** | `Escape` | Clear the selection, where the View supports clearing it |
| **Data panels** | `Cmd+I` (macOS) / `Ctrl+I` (Linux), `Escape` | Show all fields of the focused record; close them |
| **Tables** | `Cmd+C` / `Ctrl+C` | Copy the focused row's visible columns (tab-separated) |
| **Diffs** | `←` / `→` on a file, or `Enter` / `Space` | Fold or unfold the file |
| **Diffs** | `V` on a file | Mark the file viewed, or not |
| **Changed files** | `↑` / `↓` / `Home` / `End` | Move through the tree |
| **Changed files** | `→` / `←` | Open or close a folder, or go into it or out to it |
| **Changed files** | `Enter` / `Space` | Go to the file, or open or close the folder |
| **Changed files** | `V` | Mark the file viewed, or not |
| **Diffs** | `Tab`, then `↓` or `↑` | Go into the file's lines |
| **Diffs** | `↑` / `↓` / `Home` / `End` on a line | Move by line |
| **Diffs** | `←` / `→` on a line | Scroll long lines sideways |
| **Diffs** | `C` on a line | Comment on it |
| **Diffs** | `Shift+C` on a line | Comment on its old side |
| **Diffs** | `Escape` on a line | Go back to the file (a popup stays open) |
| **Detail popup** | `←` / `→` / `Home` / `End`, then `Enter` or `Space` | Switch tabs (**Detail**, **Checks**, **Diff**) |
| **Popup's grip** | Arrow keys (`Alt` to move, `Shift` for bigger steps, `Home` for the standard size) | Resize or move the detail or records popup |
| **Dialogs & popups** | `Escape` | Close the active dialog, picker, palette or detail popup |
| **Terminals (macOS)** | `Cmd+V` or `Ctrl+V` | Paste an image from the clipboard into the host terminal folder when no plain text is on the clipboard |

On Linux, a focused terminal keeps `Ctrl+K` for its program (in a shell it deletes to the end of the line), so open the palette from outside the terminal.

## About Combine

**About Combine** shows the version, commit and protocol version of the app, how each host is connected, the versions of its daemon and of herdr-core, and what the license allows. Open it from the **Combine** menu on macOS, from the command palette, or from the end of **Settings**.

- **Copy for a bug report** copies the version, commit, protocol and system, and nothing about your hosts.
- **Read the LICENSE** and **Third-party notices** show the whole texts, also offline. On an agent host, `combine license` prints the LICENSE and says where the notices are.
- The versions of a host show while it is connected. One the host doesn't tell shows as `version unknown`: run `combined --version` or `herdr-core --version` there.

At its first start, and again when the license changes, Combine shows a short notice of the license at the top of the rail. It never takes the keyboard. **OK** closes it.

## Where settings and files live

### Client machine (desktop app)

- **macOS:** `~/Library/Application Support/com.squashmerge.combine/`
- **Linux:** `~/.local/share/com.squashmerge.combine/` by default, or `$XDG_DATA_HOME/com.squashmerge.combine/` when `XDG_DATA_HOME` is set to an absolute path

| File | Purpose |
| --- | --- |
| `hosts.json` | Configured hosts, SSH destinations or local socket path, rail order, and recorded `host_id`s |
| `settings.json` | App-wide theme and font settings, including **Follow herdr** (enabled by default; reads `$HERDR_APP_HOME` or `~/.config/herdr-app/`) |
| `hosts/<host-id>.json` | Per-client UI state: last space, space order, collapsed state, active tabs, active terminal, selection state, table view state, and the shown layout tab with each tab's focused tile |
| `popups.json` | Where you left the detail popup and the records popup, and their sizes |
| `license-notice.json` | Which license's notice you closed |

### Agent host (daemon and CLI)

- **Daemon config:** `~/.config/combine/` (or the directory of `--config <daemon.json>`)
- **Daemon data:** `~/Library/Application Support/com.squashmerge.combined/` (mode `0700`, same default on macOS and Linux; override `data_dir` in `daemon.json`)

| File | Purpose |
| --- | --- |
| `<daemon config>/daemon.json` | Optional startup config (`herdr_core_socket`, `data_dir`, `socket`) |
| `<daemon config>/settings.json` | CLI allowlist, stored MCP servers, and their approvals |
| `<daemon config>/trust.json` | Installed plugins, panel execution manifest approvals, detail popups approved for every space, space-setting value approvals, and the web pages that may load |
| `<daemon config>/plugins/<hash>/` | Installed plugin files, stored by content hash |
| `<daemon data>/host.json` | Stable host UUID (written once on first start) |
| `<daemon data>/combined.sock` | The daemon's Unix socket |
| `<daemon data>/tracker.json` | The Tracker's items, of every space |
| `<daemon data>/threads/` | What you asked and commented on each panel, with the agents' answers |
| `<daemon data>/scratch/` | Scratch panels (expired 7 days after last change) |
| `<daemon data>/spaces/<sha256>/layout.json` | Fallback layout used when a project's `.workspace/` isn't writable |

### Project folder (on the agent host)

`<project>/.workspace/`:

| File | Commit to git? | Purpose |
| --- | --- | --- |
| `layout.json` | No (host-specific) | This space's layout tabs, their split trees and tile tabs (version 2 once there is more than one tab or a named one, which 0.1.0 can't read) |
| `panels/<id>/` | Optional | Persistent panel files (`panel.json`, `diagram.mmd`, `content.md`, `records.json`) |
| `settings.json` | Yes | Space settings (for example `github.repo`, `jira.site`, `linear.team`, and `git.base` for what changes are compared with) |
| `plugins.lock.json` | Yes | Pinned plugin `release` and `hash` expected by this project |

Combine never writes a `.gitignore` file for `.workspace/`. When it creates the folder inside a git repository, it adds `.workspace/` to that repository's local exclude file (`.git/info/exclude`), which is never committed or shared, so the folder stays out of `git status`. To commit a file from it, such as `settings.json`, use `git add -f .workspace/settings.json`; once committed, its changes show in `git status`, and are staged with `git add -f <path>` or `git add -u`.

Combine adds the line only when it creates the folder. For a space whose `.workspace/` was made before Combine did this, or a clone that arrives with a committed `.workspace/settings.json`, add it yourself, from anywhere in the repository:

```sh
d="$(git rev-parse --git-common-dir)" && mkdir -p "$d/info" && printf '\n.workspace/\n' >> "$d/info/exclude"
```

## Known limits

- **Closing a space and last-moment terminals:** **Close space…** previews the terminals currently in the space and their dependents, then closes only after you confirm. If another terminal is started from a session in that space at the last moment, closing the space can end that terminal too.
- **Direct records tables don't page in the app:** only kind panels with a View show **Load more**; direct `produces` tables show only their first page.
- **Linux differences:** no dock badge, no terminal image paste (`Ctrl+V` sends `^V`), and a Linux daemon cannot launch stdio MCP servers for plugin loaders (HTTPS MCP servers work).

## Troubleshooting

Start from what you see on screen.

### On a panel

- **Needs your approval** (`This panel won't run until you approve it.`; `untrusted` in the MCP tools)
  - **What it means:** you haven't approved this panel yet, or its plugin, parameters, capabilities or read space settings changed since it was approved.
  - **What to do:** click **Review and approve** in the panel (or detail popup) to inspect and approve it, or run `combine trust list` and `combine trust approve <manifest hash>` on the host.
- **CLI source not approved** (under **Failed** or **Last run failed**, with `"the loader called a CLI source that isn't approved on this host and didn't catch the refusal"` or `"the CLI source isn't on this host's allowlist or isn't approved…"`; for MCP, `"MCP tool is not approved"`)
  - **What it means:** the loader tried to call a CLI entry or MCP server/tool that isn't allowlisted on the host, hasn't been approved, was revoked, or changed definition since approval.
  - **What to do:** if the panel has a **Review sources** button, click it and approve the sources. The button means a source the plugin declares isn't approved, so it can show even when the panel failed for another reason; it goes away once they are all approved (after an approval in a terminal it can stay until the panels in that space next update; pressing **Retry** or reopening the space does it). Otherwise, on the host, run `combine approvals list` (or `combine approvals mcp list`) to see which entry is `pending`, `changed`, or missing, approve it with `combine approvals approve <label>` (or `combine approvals mcp approve <label>` and `combine approvals mcp approve-tool <label> <tool>`), and press **Retry** on the panel if it's offered. For a shipped starter, you can also rerun `combine plugin setup <provider>` (note that setup won't re-approve an unchanged revoked grant — approve that manually).
- **Failed** or **Last run failed** (other error messages)
  - **What it means:** the loader run failed or the panel configuration has a problem. On **Last run failed**, Combine keeps the previous result greyed out while showing the new error. Common causes in the error text:
    - `auth_required` or `MCP server authentication is required`: the CLI isn't signed in on the host, or an HTTPS MCP server's `bearer_env` variable is unset or rejected. Sign in on the host (`gh auth login`, `acli jira auth login`) or set the variable in the daemon's service environment and restart `combined`.
    - `rate_limited` or `MCP source is backing off`: the source failed or timed out recently and is in exponential backoff (10 s up to 10 min). Fix the cause and wait for backoff to clear.
    - `lockfile_mismatch`: the installed plugin doesn't match `.workspace/plugins.lock.json`. Install the pinned release or update the pin to the installed release and hash.
    - `invalid_params` or `settings_unusable`: a required parameter is missing or invalid, or `.workspace/settings.json` isn't valid JSON. Fix the setting and approve if prompted.
  - **What to do:** fix the cause shown in the message, then press **Retry** if it's offered (see [Retrying a failed panel](#retrying-a-failed-panel)). Configuration problems such as `lockfile_mismatch`, `invalid_params` and `settings_unusable` may offer no **Retry**; correct the file or setting.
- **Plugin missing** (`This panel needs <reference>, which isn't installed on this host.`)
  - **What it means:** the plugin isn't installed on this host, the installed plugin is a different major version (`plugin_wrong_major`), or it no longer defines that panel type.
  - **What to do:** install the plugin from **Plugins…**, or on the host with `combine plugin setup <provider>` or `combine plugin install <dir>`. After a major-version upgrade (such as `@1` → `@2`), place the new panel type from the picker instead of editing saved panel files.
- **Kind missing**
  - **What it means:** a kind the panel fills or follows can't be resolved (the kind's plugin isn't installed at that major, failed its lockfile or View check, or lacks the kind).
  - **What to do:** read the reason on the panel, then check the named plugin's install and `.workspace/plugins.lock.json` pin.

### Hosts, daemon and spaces

- **Host won't connect (SSH error under the host name):** Combine runs `ssh -T -o BatchMode=yes -o ClearAllForwardings=yes <host> <combined_path> connect`, so it can't answer prompts. Run `ssh <host>` in a terminal to accept the host key, load your key with `ssh-add`, and verify `combined_path` in `hosts.json` is an absolute path. Then click **Retry** under the host name if the host shows as failed. A dropped connection shows a countdown and reconnects by itself.
- **`Combine on <host> is older than this app`, or newer; up to 0.3.0 `protocol version mismatch: client <c>, daemon <d>`:** the app and every daemon must run the same protocol version (33 in 0.3.0, 29 in 0.2.0 and 0.2.1, 23 in 0.1.0). If it is newer, install the newer app. If it is older and is the Mac you sit at, click **Update this Mac…** below its name. On another host, upgrade `combined` and `combine` and restart the daemon service (see [Upgrading](install.md#upgrading)), then click **Retry**.
- **Host ID mismatch:** if you deleted `host.json` or pointed an existing `hosts.json` entry at a different machine, the app refuses it. Remove the stale `host_id` from `hosts.json` only after confirming you are reaching the intended machine.
- **Daemon won't start or keeps restarting:** check the log (`~/Library/Logs/combined.log` on macOS, `journalctl --user -u combined.service -n 50` on Linux).
  - **Exit 3:** `combined` couldn't reach or start `herdr-core`; the log says why. Check `~/.local/bin/herdr-core server status` and verify `herdr_core_socket` in `daemon.json` if you use a non-default session.
  - **Exit 2:** bad `daemon.json`, unreadable `host.json` / `ids.json`, or another `combined` already holding the socket or data directory lock.
- **An app URL's port is taken by `ssh` on your Mac:** Combine's own connection opens no ports of your ssh config, but herdr-core on your Mac also keeps an `ssh` link to each machine you added with `hc machine add`, and that link opens the ports of any `LocalForward` lines for the host in `~/.ssh/config`. Remove those lines, or end that link (`hc machine rm <machine>` if you don't need the machine there).
- **Agent MCP calls fail with `unknown_caller`:** `combine mcp` must run from a herdr-core terminal or with its working directory inside a space listed by the host's daemon.
- **Space marked `read-only` in the rail:** `.workspace/` couldn't be written, so Combine saved the layout under `<daemon data>/spaces/<sha256>/layout.json`. Once that fallback file exists it takes priority; delete it to return to `<project>/.workspace/layout.json`.
