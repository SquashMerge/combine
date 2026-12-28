# Does a click on a link reach a site that the page doesn't name? (macOS)

Throwaway. Run on 2026-12-28 on macOS 27.2 (arm64, WebKit 22625.2.8.11.9). **Not public until it is fixed.**

## Answer

**Yes, with the rules of 0.2.0.** A click on a link to an unnamed `https` or `http` site opens a connection to it, although the
navigation is refused. A script's `click()` is enough: nobody has to press anything, and the link needn't be in the page. One script
reached five names it had made up. A name can carry data, so a page can send out what it knows.

**Fix: switch off the private feature `LinkPreconnect`**, and demand it like `WebTransportEnabled`. All tries were then 0, and it reads back as off.

## Counts

Tries with a connection, of tries made. Three witnesses: a loopback port of each try's own, port 443 with a name of its own
(`<try>.localhost`, read from the TLS hello), and a proxy in the page's data store that is asked for `<try>.test`.
In every cell all three agreed. A named site has no port of its own, so those rows have two witnesses.

| Rules | `fetch` | `click()` | not in the page | `_blank` | `_blank`, in a frame | press | press, `_blank` | `http` link | five names |
|---|---|---|---|---|---|---|---|---|---|
| none | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 3/3 | 6/6 |
| navigation refused only | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 3/3 | 6/6 |
| **0.2.0** | 0/9 | **9/9** | **9/9** | **9/9** | **9/9** | **9/9** | **9/9** | **3/3** | **6/6** |
| 0.2.0, site named | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | - | 6/6 |
| **0.2.0, `LinkPreconnect` off** | 0/9 | **0/9** | 0/9 | 0/9 | 0/9 | 0/9 | 0/9 | 0/3 | 0/6 |
| the same, site named | 6/6 | 0/6 | 0/6 | 0/6 | 0/6 | 0/6 | 0/6 | - | 0/6 |
| 0.2.0, one more rule in the list | 0/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 9/9 | 3/3 | 6/6 |
| 0.2.0, a script of ours prevents clicks | 0/9 | 0/9 | **9/9** | 0/9 | 0/9 | 0/9 | 0/9 | 0/3 | **6/6** |
| 0.2.0, `_allowedNetworkHosts` (one round) | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/1 | 0/2 |
| 0.2.0, `allowsServerPreconnect` off (one round) | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 | 0/1 | 0/2 |

- **A handler that calls `preventDefault`: 0 in every row**, for `click()` and for a press, the row without rules included. The engine
  connects in the click's default action, which then doesn't run. The button's down alone: 0 everywhere too.
- The five names are made-up ones that the rules don't name, also in the "site named" rows.
- The presses were real to the page (`isTrusted`), made as Combine makes an agent's: events handed to the view.

## Why

`HTMLAnchorElement::handleClick` asks for the navigation and, without waiting for the answer, calls `preconnectTo` for the link's address when
`linkPreconnectEnabled` is set. Neither the policy nor the rule list is asked on that way (the network process has no check there
either), and the navigation delegate answers too late. So a rule can't stop it: `.*` is blocked already.

## What stops it

| | Stops it | Remarks |
|---|---|---|
| Feature `LinkPreconnect` (`_setEnabled:forFeature:`) | yes | The way `switch_off` works already. The name has no `Enabled` at its end |
| `_allowedNetworkHosts` on the configuration | yes | Checked in the page's process, also for loads. Whole names only, so not for "any site" |
| `allowsServerPreconnect` on the private store configuration | yes | Needs the store made by a private call |
| A rule in the list | no | |
| Refusing the navigation | no | |
| A script of ours that prevents clicks | no | Misses a link that isn't in the page |

No public switch was found.

**By version, from the sources only** (the branches `safari-7615` to `safari-7626` on GitHub, read as they stand now; macOS 14 began with 7616,
27.2 has 7625): each has the feature, on by default, the call in `handleClick`, and the two other switches. `_features` lists it, as its
list takes every switch of type bool. Only 27.2 was run. Demanding the switch keeps a page shut where it is missing.

## For the fix

- `LinkPreconnect` in `Needs::features_off`.
- `tests/pages_mac/ways.js`: a click on a link, one not in the page, and one with `_blank`, each counted at the listener. `cases.rs` clicks such
  links already, but only looks at what the page's state says.

## Not settled

- This is a copy in Swift of `rules.rs` and `enforce.rs` as in v0.2.0, not the Combine app.
- Name look-ups weren't seen by themselves. A connection to `<try>.localhost` with that name in its hello implies one. `.local` names showed nothing,
  also without rules: macOS keeps them back for an app without leave for the local network.
- The two single-round rows come from an earlier run of the same program. The three-round run was ended before them, since it held port 443,
  which Combine's own page test needs.

## Run it

`sh run.sh 3` (all), `sh run.sh 1 2,4` (some, by number). Not beside a full check: both take port 443.
