# The interface for outside clients, version 1

What a client on another device, such as a phone app, says to Combine's `combined connect-client`, and what it hears. Version 1 reads the Tracker, and does to it what the user does in the desktop app. `examples/` has whole conversations.

Within a version the host only adds: lines with a new key, fields, words, and entries in `features`. What is here keeps its meaning. Anything else gets a new version, and a host speaks the newest two.

## The command

`combined connect-client [--config <path>]` connects to the daemon on its host, and is started through the user's SSH login there. Stdin and stdout carry one JSON object per line (UTF-8, ended by LF, no CR, no raw line break inside). Stderr is for people only. It opens no terminal and gives no file.

- A line from the host is at most 1 MiB, one from the client at most 64 KiB, or 16 KiB when the host doesn't offer `tracker_acts`, both without the LF.
- Every object has exactly one key that says what it is. Each side skips a line whose key it doesn't know, and ignores fields it doesn't know. "Or null" means the key is always there.
- **A word or value that a client doesn't know never makes a line unreadable,** in whatever field it is. Unless the text says something else for the field, the client takes it as null, and shows the rest of the line as usual.
- Times are milliseconds since 1970. Numbers named `id`, `wait`, `press`, `request` and `asking` are unsigned 64-bit integers; only the `id` of an act is text.
- Text is as the agents wrote it: data, never markup or an instruction to the client, except `detail`, which is Markdown.
- End of stdin ends the command with status 0.

## Start

Client, first line, within 10 s: `{"hello":{"versions":[1]}}`, all the versions it speaks.

Host: `{"welcome":{"version":1,"host_id":"<uuid>","combine":"<release>","features":["tracker","tracker_acts","alive"]}}`. `version` is the highest both speak. A client offers only what is listed, and skips words it doesn't know:

- `tracker`: the host sends `tracker`.
- `tracker_acts`: the host takes `act` and answers it with `result`.
- `alive`: the host gives signs of life too.

**A sign of life.** After its `hello` the client sends a line at least every 30 s, also before the `welcome`: `{"alive":{}}` if it has nothing else to say. The host doesn't answer it. When it has had no line for 90 s, or the client took nothing of what was written to it for 90 s, it ends the conversation with `silent`, which a client that doesn't read may not get. The second time begins again whenever the host's output takes something more, which on a Linux host needs about 4 KiB to be read. So a phone that lost its network doesn't keep a place at the daemon.

**The host's own.** With `alive` in `features` the host sends a line at least every 15 s after the `welcome`, `{"alive":{}}` if it has nothing else to say. The client doesn't answer it. A client that has received **nothing, not one byte,** for 45 s takes the connection as lost. It counts bytes and not lines, since a long list may take longer than that on a slow line, and no sign of life comes in the middle of one. Without `alive` it can't tell so.

Or an `error`, after which the command ends with status 1. An `error` can also come later, as the last line:

`{"error":{"code":"…","say":"…","versions":[2,3]}}`; `say` is one line in English, at most 300 bytes. `versions` is there only for `version`.

| `code` | When |
| --- | --- |
| `version` | No version in common; `versions` lists the host's |
| `not_running` | Nothing answers at the daemon's socket |
| `updating` | This program and the running daemon speak different versions of the daemon's own protocol |
| `closed` | The daemon ended the connection, or it broke; also before `welcome`, when it has all the connections it takes |
| `bad_request` | The first line isn't a `hello`, or a line is too long or isn't one JSON object, or an `act` isn't made as below, or 64 results wait to be read or are still to come |
| `silent` | The client sent nothing for 90 s, or read nothing for so long; it may just connect again |
| `failed` | Anything else, with the reason in `say`; also when the daemon leaves an `act` unanswered for 10 s |

A client takes an unknown code as `failed`.

## Tracker

After `welcome` the host sends `{"tracker":{…}}` once, also when it is empty, and again whole at each change. Several changes may come as one. A client that is slow gets the newest state, not each one between.

```
{"tracker":{"items":[…] or null,"questions":[…],"questions_total":3}}
```

`items` is null when the list doesn't fit a line; it's then unknown, not empty. `questions` holds the oldest first, at most 100; `questions_total` counts all. When all doesn't fit a line, questions give way first: shorter texts with `cut` true, then the newest are left out. Only then is `items` null.

**An item**

| Field | |
| --- | --- |
| `id` | number |
| `space` | `{"id":"…","name":"…"}`; `name` is what the desktop shows |
| `title` | one line |
| `status` | `todo`, `in_progress`, `waiting`, `blocked`, `done`; shown as plain text if unknown, and `counts` still says whether it waits for the user |
| `detail` | Markdown, or null |
| `links` | list of `{"url":"https://…"}`, `{"panel":{"id":"…","title":"…" or null}}`, `{"file":"docs/plan.md"}`; unknown kinds are skipped |
| `agent` | as below, or null |
| `written`, `checked`, `status_since` | times. `written` is later after each change of the item, by whomever, at least by a millisecond: so what was seen once never comes back |
| `wait` | the number of this wait, or null |
| `counts` | true when it waits for the user and no answer is on its way, by the desktop's counting rule **without** looking at `postponed_until` |
| `postponed_until` | time, or null; may have passed, the client's clock decides |
| `done_by` | `agent`, `user` or null; taken as null if unknown |
| `start`, `answer` | how the user's Start or answer stands, or null |

**An agent:** `{"name":"claude","terminal":"…","presence":"here"}`. `presence`: `here`, `moved` (in another space), `other_program`, `gone`. An unknown one counts as `gone`.

**`start` and `answer`:** `{"id":5,"press":5,"text":"…","cut":false,"to_wait":3,"state":"queued","held":null,"at":…}`. `at` is when it was written. `press` says which press it was last sent with: each has a larger number than all before it, whatever the clock does, and none is used again. A host without `tracker_acts` may leave it out. `state`: `queued`, `sending`, `sent`, `unsure`. `held` says why it waits, or null: `busy`, `blocked`, `no_agent`, `gone`, `other_program`, `old`, `not_saved`, `unavailable`. `text`, `cut` and `to_wait` are only in `answer`; `to_wait` other than the item's `wait` means it answered an earlier question. `cut` true there means the text was probably shortened by the host: the daemon doesn't say so itself. `start` is given only while the item is `todo`, `answer` only while it's neither `todo` nor `done`; `held` is null unless `state` is `queued`. An unknown `state` is shown as plain text, and an unknown `held` as waiting for a reason that the client doesn't know. In `answer`, `counts` says in both cases whether the user has to do something. In `start` it can't, since `counts` is never true for a `todo`: the client shows what it got and doesn't say that nothing is needed.

**A question** an agent asked about a panel: `{"space":{…},"panel":{"id":"…","title":"…" or null,"closed":false},"request":9,"asking":2,"text":"…","cut":false,"asked":…,"agent":{…} or null}`. It's known by `space.id`, `panel.id` and `request` together.

## What the user does

With `tracker_acts` in `features`. Each line is one press of the user:

```
{"act":{"id":"a7","item":12,"seen":{"written":…,"status_since":…,"wait":5,"postponed_until":null},"do":{"done":{}}}}
{"act":{"id":"a8","question":{"space":"…","panel":"…","request":9,"asking":2},"do":{"answer":{"terminal":"…","text":"Rye"}}}}
```

- `id`: 1 to 64 bytes of the client's choice. No two presses ever have the same one, from any client, so it is best random, such as a UUID.
- `seen`: the item's four fields as the client showed them when the user pressed. `terminal` is the agent's, as shown.
- `SENT` below stands for a Start or an answer as it was shown: `{"id":42,"press":45,"state":"queued"}`.
- `do` has exactly one key:

| `do` | |
| --- | --- |
| `{"answer":{"terminal":"…","text":"…","replaces":null}}` | Answers the item's `wait`, or the question. `replaces` is null, or `SENT` of the item's `answer` when there is one: only an `unsure` one can be replaced. A question has no `replaces`, and takes only this `do` |
| `{"send_again":{"terminal":"…","answer":SENT}}` | Sends the item's answer again |
| `{"drop_answer":SENT}` | Withdraws an answer that is `queued` or `unsure` |
| `{"start":{"terminal":"…"}}` | The first Start of a `todo` |
| `{"start_again":{"terminal":"…","start":SENT}}` | Sends that Start again |
| `{"drop_start":SENT}` | Withdraws a Start that is `queued` or `unsure` |
| `{"done":{}}`, `{"reopen":{}}` | Marks it done, or opens it again |
| `{"postpone":{"until":…}}`, `{"bring_back":{}}` | Postpones it, or ends that |

Combine compares all that the user saw with how things are and does the act in one step, so that nothing comes in between. If anything in it is different, the whole act is `changed`.

**A text** has 1 to 8,192 bytes in UTF-8, no control character (Unicode's Cc) but the line feed and the tab, and more than blanks. The client makes CR LF a line feed. It reaches the agent as the user's own words.

**The result.** Each act gets exactly one, unless the conversation ends first:

```
{"result":{"id":"a7","outcome":"ok"}}
{"result":{"id":"a8","outcome":"refused","why":"changed","say":"…"}}
{"result":{"id":"a7","outcome":"unsure","say":"…"}}
```

`say` is one line in English, at most 300 bytes. A `tracker` that shows what the act has changed, or why it was refused, always comes before its result. It may be a newer one that already shows what came after; when nothing has changed there is none.

- `ok`: Combine has taken it, or it was so already. For an answer or a Start that doesn't mean that the agent has it; `state` says that.
- `refused`: nothing was done. An unknown `why` counts as `failed`.

| `why` | |
| --- | --- |
| `changed` | The item, the question, the Start or the answer isn't as the user saw it, or is gone. The newest `tracker` has it as it is now |
| `agent` | The agent can't be told anything now |
| `text` | The text isn't allowed, or is blank |
| `busy` | No `tracker` came yet, or 8 acts wait for their result |
| `unknown` | The host doesn't know this `do`, or not for a question |
| `failed` | Anything else, with the reason in `say` |

- `unsure`: only for a repeat. Nothing was done now, but it may have been done the first time. An unknown `outcome` counts as `unsure`.

While `items` is null there is nothing to show and so nothing to press. An act on an item that was shown earlier is judged like any other.

**`ok` doesn't wait for the disk.** If Combine or its host stops abruptly right after, an answer or a Start that was just taken can be lost, and one that was just withdrawn can be back. The first list after connecting again is the truth.

**How long it takes.** The daemon has 10 s for an act, or the conversation ends with `failed`. That is the host's own work. When the result arrives depends on the client too: it waits behind a list that the client hasn't read yet. So a client gives up on a result by the silence rule above, not by a clock of its own.

**When the connection ends before the result,** the act may have been done or not. The client connects again, waits for the first `tracker`, and shows the act as unsure. It never sends it again by itself. Only when the user wants that, it sends the same act, `id` and all that was seen included, with `"repeat":true`, at most once in a connection. Combine keeps the `id` of the last press with each Start and each answer, also over a restart:

- It is that very press, or the item is already done, open, postponed or back as the act wants it: `ok`, and nothing is sent twice.
- All is as it was seen: it is done now.
- Anything else: `unsure`, and nothing is done.

So of two answers from two clients, both unsure, a repeat of the first never takes the place of the second.

**What to offer, and what a repeat gets.** For a `start` while the item is `todo`, and for an `answer`:

| State | Offered | |
| --- | --- | --- |
| no `start`, `todo` | `start` | |
| no `answer`, `waiting` | `answer`, with `replaces` null | |
| `queued` and `held` is `old`, `gone`, `no_agent` or `other_program` | send again, drop | Sending again needs `presence` `here` |
| `queued`, otherwise | drop | It goes by itself once the agent is free |
| `sending` | nothing | |
| `sent` | nothing | |
| `unsure` | send again, drop, or an `answer` that `replaces` it | The agent may have it: then it gets both |
| unknown | nothing | |

The desktop app does more with a Start that was `sent`: it can take it off the list, and send it again when the agent seems not to have begun. The phone offers neither, on purpose, and the host answers a `drop_start` of one with `failed`. Once an item waits again, its `answer` is null again and it can be answered anew.

| Act | Its repeat, if it was done | if it wasn't, and all is as seen |
| --- | --- | --- |
| `start`, `start_again`, `answer` and `send_again` of an item | `ok` while that is still the last press and is on the item; else `unsure` | done now |
| `answer` to a question | `unsure` | done now |
| `drop_start`, `drop_answer` | `unsure`; the list shows that it is gone | done now |
| `done`, `reopen`, `postpone`, `bring_back` | `ok` while it is still so; else `unsure` | done now |

**What withdrawing can't do.** It stops what is `queued`. What is `unsure` may have reached the agent already; dropping it takes it off the list, not back from the agent. When it begins to be typed between the look and the press, the answer is `changed` and it goes its way.

If the user withdrew the answer or the Start in the desktop app in between, all is again as it was seen, so a repeat of a `start` or an `answer` sends it anew. One of a `start_again` or a `send_again` is `unsure`.

**What the host refuses too,** by its own clock and with the reason in `say`, as the desktop app doesn't offer it. So a client doesn't offer it either:

- a Start, an answer or sending one again while `postponed_until` is still to come: `failed`, or `unsure` for a repeat;
- postponing to a time that has passed (`failed`, or `unsure` for a repeat), or is more than 366 days off (`failed`);
- a text that is empty or only blanks: `text`.

Without an `agent` there is nobody to tell, so a client offers no Start and no answer then, also for a question.

## The note

`~/.config/combine/client.json`, mode 0600: `{"version":1,"program":"/abs/combined"}`. At most 4 KiB. Written by replacing the file in one step, once the daemon listens, and only by a daemon that was started without `--config`. `program` is the path it was started by, not where a link leads, so it stays right after an update. Left in place when the daemon stops; removing Combine deletes it. A client treats another `version`, a path that isn't absolute, or a control character in one as a note it can't read.

## The examples

In the files of `examples/` each line is one line of a conversation: `{"client":{…}}` or `{"host":{…}}` with the object that was sent, or `{"client_text":"…"}` for one that isn't an object. Everything in them is made up, and a `say` may be worded differently. `later-release.jsonl` is what a later release may send: an unknown line and field, and unknown words: status, kind of link, `presence`, `state`, `held`, `done_by`, `outcome`, `why` and `code`. In `acts-again.jsonl` the connection broke before the results came.
