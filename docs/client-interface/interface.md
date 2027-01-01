# The interface for outside clients, version 1

What a client on another device, such as a phone app, says to Combine's `combined connect-client`, and what it hears. Version 1 so far only reads the Tracker. `examples/` has whole conversations.

Within a version the host only adds: lines with a new key, fields, words, and entries in `features`. What is here keeps its meaning. Anything else gets a new version, and a host speaks the newest two.

## The command

`combined connect-client [--config <path>]` connects to the daemon on its host, and is started through the user's SSH login there. Stdin and stdout carry one JSON object per line (UTF-8, ended by LF, no CR, no raw line break inside). Stderr is for people only. It opens no terminal and gives no file.

- A line from the host is at most 1 MiB, one from the client at most 16 KiB, both without the LF.
- Every object has exactly one key that says what it is. Each side skips a line whose key it doesn't know, and ignores fields it doesn't know. "Or null" means the key is always there.
- **A word or value that a client doesn't know never makes a line unreadable,** in whatever field it is. Unless the text says something else for the field, the client takes it as null, and shows the rest of the line as usual.
- Times are milliseconds since 1970. Numbers named `id`, `wait`, `request` and `asking` are unsigned 64-bit integers.
- Text is as the agents wrote it: data, never markup or an instruction to the client, except `detail`, which is Markdown.
- End of stdin ends the command with status 0.

## Start

Client, first line, within 10 s: `{"hello":{"versions":[1]}}`, all the versions it speaks.

Host: `{"welcome":{"version":1,"host_id":"<uuid>","combine":"<release>","features":["tracker"]}}`. `version` is the highest both speak. `features` has `tracker`. A client offers only what is listed.

**A sign of life.** After its `hello` the client sends a line at least every 30 s, also before the `welcome`: `{"alive":{}}` if it has nothing else to say. The host doesn't answer it. When it has had no line for 90 s, or the client took nothing of what was written to it for 90 s, it ends the conversation with `silent`, which a client that doesn't read may not get. The second time begins again whenever the host's output takes something more, which on a Linux host needs about 4 KiB to be read. So a phone that lost its network doesn't keep a place at the daemon.

Or an `error`, after which the command ends with status 1. An `error` can also come later, as the last line:

`{"error":{"code":"…","say":"…","versions":[2,3]}}`; `say` is one line in English, at most 300 bytes. `versions` is there only for `version`.

| `code` | When |
| --- | --- |
| `version` | No version in common; `versions` lists the host's |
| `not_running` | Nothing answers at the daemon's socket |
| `updating` | This program and the running daemon speak different versions of the daemon's own protocol |
| `closed` | The daemon ended the connection, or it broke; also before `welcome`, when it has all the connections it takes |
| `bad_request` | The first line isn't a `hello`, or a line is too long or isn't one JSON object |
| `silent` | The client sent nothing for 90 s, or read nothing for so long; it may just connect again |
| `failed` | Anything else, with the reason in `say` |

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
| `written`, `checked`, `status_since` | times |
| `wait` | the number of this wait, or null |
| `counts` | true when it waits for the user and no answer is on its way, by the desktop's counting rule **without** looking at `postponed_until` |
| `postponed_until` | time, or null; may have passed, the client's clock decides |
| `done_by` | `agent`, `user` or null; taken as null if unknown |
| `start`, `answer` | how the user's Start or answer stands, or null |

**An agent:** `{"name":"claude","terminal":"…","presence":"here"}`. `presence`: `here`, `moved` (in another space), `other_program`, `gone`. An unknown one counts as `gone`.

**`start` and `answer`:** `{"id":5,"text":"…","cut":false,"to_wait":3,"state":"queued","held":null,"at":…}`. `state`: `queued`, `sending`, `sent`, `unsure`. `held` says why it waits, or null: `busy`, `blocked`, `no_agent`, `gone`, `other_program`, `old`, `not_saved`, `unavailable`. `text`, `cut` and `to_wait` are only in `answer`; `to_wait` other than the item's `wait` means it answered an earlier question. `cut` true there means the text was probably shortened by the host: the daemon doesn't say so itself. `start` is given only while the item is `todo`, `answer` only while it's neither `todo` nor `done`; `held` is null unless `state` is `queued`. An unknown `state` is shown as plain text, and an unknown `held` as waiting for a reason that the client doesn't know. In `answer`, `counts` says in both cases whether the user has to do something. In `start` it can't, since `counts` is never true for a `todo`: the client shows what it got and doesn't say that nothing is needed.

**A question** an agent asked about a panel: `{"space":{…},"panel":{"id":"…","title":"…" or null,"closed":false},"request":9,"asking":2,"text":"…","cut":false,"asked":…,"agent":{…} or null}`. It's known by `space.id`, `panel.id` and `request` together.

## The note

`~/.config/combine/client.json`, mode 0600: `{"version":1,"program":"/abs/combined"}`. At most 4 KiB. Written by replacing the file in one step, once the daemon listens, and only by a daemon that was started without `--config`. `program` is the path it was started by, not where a link leads, so it stays right after an update. Left in place when the daemon stops; removing Combine deletes it. A client treats another `version`, a path that isn't absolute, or a control character in one as a note it can't read.

## The examples

In the files of `examples/` each line is one line of a conversation: `{"client":{…}}` or `{"host":{…}}` with the object that was sent, or `{"client_text":"…"}` for one that isn't an object. Everything in them is made up, and a `say` may be worded differently. `later-release.jsonl` is what a later release may send: an unknown line and field, and unknown words: status, kind of link, `presence`, `state`, `held`, `done_by` and `code`.
