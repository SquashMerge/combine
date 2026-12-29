//! What a page may ask of Combine: `combine.save`, `combine.load` and `combine.theme`, and for a
//! plugin's page its data, `combine.data` and `combine.refresh`, and what is selected,
//! `combine.selection`, and the user's request box, `combine.ask`, in words of neither the engine nor
//! the platform. A page's script asks in short texts and gets a text back. It can ask by hand too, so
//! nothing but a text of the right shape and size is taken, and none names a page: whose data it is
//! follows from the view that asked.

use std::collections::BTreeMap;

use combine_protocol::{mention, Dollar, PAGE_STORE_MAX};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The loads and saves of a view that may wait for an answer.
pub const WAITING_MAX: usize = 4;
/// What a view may ask in a second.
pub const ASKS_PER_SECOND: u32 = 20;
/// The most UTF-16 units of what a page asks: a save's mark, and a text of only ASCII.
pub const ASK_MAX: usize = 1 + PAGE_STORE_MAX;

/// The most bytes of JSON a selection holds, as the daemon has it.
pub const SELECTION_MAX: usize = 4_096;

/// The most bytes and lines of what a page puts in the user's request box.
pub const LABEL_MAX: usize = 128;
pub const TEXT_MAX: usize = 4_096;
pub const TEXT_LINES_MAX: usize = 20;

/// Something about the page's own data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Load,
    /// The JSON text to save. The host checks that it is JSON.
    Save(String),
}

/// Something a page may do only, or may do more of, just after the user's input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// To select something. The call with this number waits for its answer.
    Select { call: u64, pick: Pick },
    /// To have its panel's loader run again.
    Refresh,
    /// To fill the user's request box. The call with this number waits for its answer.
    Ask { call: u64, about: About },
}

/// What a request the user may write is about, in the page's words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    pub label: String,
    pub text: String,
}

impl About {
    /// The same with what could attach a file or call a skill written as in any text the user didn't
    /// write, by the daemon's rules. Which agent gets it isn't known yet.
    pub fn escaped(&self) -> About {
        let [label, text] = [&self.label, &self.text].map(|text| {
            let mut out = String::new();
            let mut before = ' ';
            let mut rest = text.chars();
            while let Some(c) = rest.next() {
                // The box leaves out what can't be seen, so a letter behind that comes after the `$`.
                let next = |c: &char| matches!(c, ' '..='~' | '\t' | '\n');
                let seen: String = match c {
                    '$' => rest.clone().filter(next).collect(),
                    _ => String::new(),
                };
                match mention(before, c, &seen, Dollar::CallsSkill) {
                    Some(escape) => out.push_str(escape),
                    None => out.push(c),
                }
                before = c;
            }
            out
        });
        About { label, text }
    }

    /// Why it can't go in the box. It is never cut.
    pub fn problem(&self) -> Option<Refusal> {
        let About { label, text } = self;
        if label.trim().is_empty() {
            return Some(Refusal::new("empty", "A request needs a label."));
        }
        let text = if label.len() > LABEL_MAX || label.contains('\n') {
            format!("A label is one line of at most {LABEL_MAX} bytes.")
        } else if text.len() > TEXT_MAX || text.lines().count() > TEXT_LINES_MAX {
            format!("A text has at most {TEXT_LINES_MAX} lines and {TEXT_MAX} bytes.")
        } else {
            return None;
        };
        Some(Refusal::new("too_large", text))
    }
}

/// A value for a key of the space's selection, as JSON; None clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub key: String,
    pub value: Option<String>,
}

impl Pick {
    fn read(text: &str) -> Option<Pick> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Said {
            key: String,
            value: Box<RawValue>,
        }
        let Said { key, value } = serde_json::from_str(text).ok()?;
        let value = Some(value.get().to_owned()).filter(|value| value != "null");
        Some(Pick { key, value })
    }
}

/// What a page's text asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Data(Ask),
    /// The theme, once it isn't the one with this number.
    Theme(u64),
    /// What the page's panel loaded, once it isn't the one with this number.
    News(u64),
    /// What is selected, once it isn't the one with this number.
    Selection(u64),
    Select(Pick),
    Ask(About),
    /// Its panel's loader is to run again.
    Refresh,
}

/// Why a load or save came to nothing. `code` is for the page's script, `text` for its author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub text: String,
}

impl Refusal {
    pub fn new(code: &'static str, text: impl Into<String>) -> Refusal {
        let text = text.into();
        Refusal { code, text }
    }

    pub fn too_large() -> Refusal {
        let text = format!("A page saves at most {PAGE_STORE_MAX} bytes of JSON.");
        Refusal::new("too_large", text)
    }

    pub fn too_many() -> Refusal {
        Refusal::new("too_many", "The page loads or saves too often.")
    }

    pub fn offline() -> Refusal {
        Refusal::new("offline", "The page's host isn't connected.")
    }

    /// The connection ended while the host had the request.
    pub fn lost(saving: bool) -> Refusal {
        Refusal::new(
            "offline",
            if saving {
                "The connection was lost, so it isn't known whether this was saved."
            } else {
                "The connection was lost."
            },
        )
    }

    pub fn ended() -> Refusal {
        Refusal::new("ended", "The page was ended.")
    }
}

/// How an ask ended: the text loaded, or None when nothing is saved or a save is done.
pub type Answer = Result<Option<String>, Refusal>;

/// The answer as the page's script takes it: `=` and the text, `-` for none, or `!`, the code, a
/// space and the reason.
pub fn reply(answer: &Answer) -> String {
    match answer {
        Ok(Some(text)) => format!("={text}"),
        Ok(None) => "-".to_owned(),
        Err(Refusal { code, text }) => format!("!{code} {text}"),
    }
}

/// What `text` asks for. None for one the script doesn't make.
pub fn said(mut text: String) -> Option<Said> {
    match text.chars().next()? {
        'l' if text.len() == 1 => Some(Said::Data(Ask::Load)),
        's' => {
            text.remove(0);
            Some(Said::Data(Ask::Save(text)))
        }
        't' => text[1..].parse().ok().map(Said::Theme),
        'd' => text[1..].parse().ok().map(Said::News),
        'k' => text[1..].parse().ok().map(Said::Selection),
        'p' => Pick::read(&text[1..]).map(Said::Select),
        'a' => serde_json::from_str(&text[1..]).ok().map(Said::Ask),
        'r' if text.len() == 1 => Some(Said::Refresh),
        _ => None,
    }
}

/// Where a page's saves go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saves {
    /// To the page's folder on its host.
    Host,
    /// Nowhere: the view starts with nothing saved, and what it saves is gone with it. For a copy of
    /// a page that isn't the one the user sees. None of it leaves the engine.
    InView,
}

/// Whether a page has the data of a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feed {
    /// It has none: only a plugin's page has.
    None,
    Panel,
    /// It is an agent's copy of a plugin's page, which runs no loader.
    Copy,
}

impl Feed {
    fn name(self) -> &'static str {
        match self {
            Feed::None => "none",
            Feed::Panel => "panel",
            Feed::Copy => "copy",
        }
    }
}

/// The colours a page is told, by the names it knows them by.
pub const COLOURS: [&str; 12] = [
    "background",
    "surface",
    "raised",
    "text",
    "muted",
    "border",
    "accent",
    "accent-text",
    "red",
    "green",
    "yellow",
    "blue",
];

/// How Combine looks now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Theme {
    pub light: bool,
    pub colors: BTreeMap<String, String>,
    /// The colours it has when Combine is dark instead of light, or the other way round.
    #[serde(default)]
    pub other: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Told<'a> {
    rev: u64,
    mode: &'static str,
    colors: BTreeMap<&'a str, &'a str>,
}

impl Theme {
    /// How Combine looks when it is light, or dark.
    pub fn in_mode(&self, light: bool) -> Theme {
        let mut theme = self.clone();
        if theme.light != light {
            theme.light = light;
            std::mem::swap(&mut theme.colors, &mut theme.other);
        }
        theme
    }

    /// The theme with the number `rev`, as the page's script takes it. Only known names with a hex
    /// colour are in it, so the text can go into a script and a style sheet.
    pub fn told(&self, rev: u64) -> String {
        let is_hex = |value: &str| {
            value.strip_prefix('#').is_some_and(|digits| {
                matches!(digits.len(), 6 | 8) && digits.bytes().all(|d| d.is_ascii_hexdigit())
            })
        };
        let colors = COLOURS
            .iter()
            .filter_map(|name| Some((*name, self.colors.get(*name)?.as_str())))
            .filter(|(_, value)| is_hex(value))
            .collect();
        let mode = if self.light { "light" } else { "dark" };
        serde_json::to_string(&Told { rev, mode, colors }).unwrap_or_default()
    }
}

/// The name of the message handler the script asks through.
pub const HANDLER: &str = "combinePage";

/// How the script's texts get to the message handler, and the answers back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// To the handler itself: the engine says which frame asks.
    Handler,
    /// By events that [`bridge`] passes on, for an engine that doesn't say who asks.
    #[cfg(any(target_os = "linux", test))]
    Bridge,
}

impl Way {
    /// The function that sends a text and gives a promise of the answer.
    fn post(self) -> String {
        match self {
            Way::Handler => HANDLER_POST.replace("__HANDLER__", HANDLER),
            #[cfg(any(target_os = "linux", test))]
            Way::Bridge => with_events(BRIDGE_POST),
        }
    }
}

/// The script that makes `window.combine`, before any of the page's own. `theme` is what
/// [`Theme::told`] gives.
pub fn script(theme: &str, feed: Feed, way: Way) -> String {
    SCRIPT
        .replace("__POST__", &way.post())
        .replace("__MAX__", &PAGE_STORE_MAX.to_string())
        .replace("__FEED__", feed.name())
        .replace("__THEME__", theme)
}

const HANDLER_POST: &str =
    "((bridge) => bridge.postMessage.bind(bridge))(window.webkit.messageHandlers.__HANDLER__)";

/// The events between a page's side and the bridge, on the main document itself. Its window would by
/// then be the next document's, for an answer that comes after this one was replaced. What they
/// carry is a text: the call's number, always this many digits, and the ask or the answer.
#[cfg(any(target_os = "linux", test))]
const ASK_EVENT: &str = "combine-ask";
#[cfg(any(target_os = "linux", test))]
const TOLD_EVENT: &str = "combine-told";
#[cfg(any(target_os = "linux", test))]
const DIGITS: usize = 20;

#[cfg(any(target_os = "linux", test))]
fn with_events(script: &str) -> String {
    script
        .replace("__ASK__", ASK_EVENT)
        .replace("__TOLD__", TOLD_EVENT)
        .replace("__DIGITS__", &DIGITS.to_string())
}

/// The page's side. It is among the page's own scripts, so the page can spoil it, for itself alone.
#[cfg(any(target_os = "linux", test))]
const BRIDGE_POST: &str = r#"(() => {
    const send = document.dispatchEvent.bind(document);
    const calls = new Map();
    let last = 0;
    const tell = (number, text) => send(new CustomEvent("__ASK__", { detail: number + text }));
    document.addEventListener("__TOLD__", ({ detail }) => {
      if (typeof detail !== "string") return;
      if (detail === "") {
        // The bridge is there only now, and heard nothing so far.
        for (const [number, { text }] of calls) tell(number, text);
        return;
      }
      const number = detail.slice(0, __DIGITS__);
      const call = calls.get(number);
      if (call === undefined) return;
      calls.delete(number);
      if (detail.length > __DIGITS__) call.resolve(detail.slice(__DIGITS__));
      else call.reject(new Error("no answer"));
    });
    return (text) => new Promise((resolve, reject) => {
      last += 1;
      const number = String(last).padStart(__DIGITS__, "0");
      calls.set(number, { text, resolve, reject });
      tell(number, text);
    });
  })()"#;

/// The other side, for the main document alone and in a world of its own. Only there is the
/// handler, so no frame, worker or script of the page's gets at it. The page can send the events by
/// hand, and then asks what it may ask anyway.
///
/// The engine runs the scripts of different worlds in any order, and [`script`] asks at once. So the
/// bridge says with an empty text that it is there, and the page asks again what it asked before.
///
/// A text that is too long goes no further. An ask the handler doesn't answer is told with the
/// number alone.
#[cfg(any(target_os = "linux", test))]
pub fn bridge() -> String {
    let too_large = reply(&Err(Refusal::too_large()));
    with_events(BRIDGE)
        .replace("__HANDLER__", HANDLER)
        .replace("__ASK_MAX__", &ASK_MAX.to_string())
        .replace(
            "__TOO_LARGE__",
            &serde_json::Value::from(too_large).to_string(),
        )
}

#[cfg(any(target_os = "linux", test))]
const BRIDGE: &str = r#"(() => {
  const handler = window.webkit.messageHandlers.__HANDLER__;
  const here = document;
  here.addEventListener("__ASK__", async ({ detail }) => {
    if (typeof detail !== "string") return;
    const number = detail.slice(0, __DIGITS__);
    if (!/^[0-9]{__DIGITS__}$/.test(number)) return;
    let reply;
    if (detail.length > __DIGITS__ + __ASK_MAX__) {
      reply = __TOO_LARGE__;
    } else {
      try {
        reply = await handler.postMessage(detail.slice(__DIGITS__));
      } catch {
        reply = "";
      }
    }
    here.dispatchEvent(new CustomEvent("__TOLD__", { detail: number + reply }));
  });
  here.dispatchEvent(new CustomEvent("__TOLD__", { detail: "" }));
})();"#;

const SCRIPT: &str = r#"(() => {
  const post = __POST__;
  const { stringify, parse } = JSON;
  const has = Object.hasOwn;
  const failure = (code, text) => Object.assign(new Error(text), { name: "CombineError", code });
  const ask = async (text) => {
    let reply;
    try {
      reply = await post(text);
    } catch {
      throw failure("ended", "The page was ended.");
    }
    if (reply[0] !== "!") return reply;
    const at = reply.indexOf(" ");
    throw failure(reply.slice(1, at), reply.slice(at + 1));
  };

  // One save is on its way at a time. Of those made meanwhile only the last is sent.
  let running = null;
  let next = null;
  const send = (text) => {
    const done = ask(`s${text}`).then(() => undefined);
    running = done;
    const then = () => {
      running = null;
      if (next === null) return;
      const { text, resolve, reject } = next;
      next = null;
      send(text).then(resolve, reject);
    };
    done.then(then, then);
    return done;
  };
  const save = async (value) => {
    const text = stringify(value);
    if (text === undefined) throw new TypeError("combine.save takes a value that JSON can hold.");
    if (text.length > __MAX__) {
      throw failure("too_large", "A page saves at most __MAX__ bytes of JSON.");
    }
    if (running === null) return send(text);
    if (next === null) {
      next = {};
      next.done = new Promise((resolve, reject) => Object.assign(next, { resolve, reject }));
    }
    next.text = text;
    return next.done;
  };
  const load = async () => {
    // What was saved before is there to be loaded.
    const before = next === null ? running : next.done;
    if (before !== null) await before.catch(() => {});
    const reply = await ask("l");
    if (reply[0] !== "=") return undefined;
    try {
      return parse(reply.slice(1));
    } catch {
      throw failure("failed", "What is saved isn't JSON any more.");
    }
  };

  let now = __THEME__;
  const sheet = new CSSStyleSheet();
  const paint = () => {
    const lines = Object.entries(now.colors).map(([name, value]) => `--combine-${name}:${value};`);
    // Any rule of the page's own wins over it.
    sheet.replaceSync(`:where(:root){${lines.join("")}}`);
  };
  paint();
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  const theme = new EventTarget();
  Object.defineProperties(theme, {
    mode: { get: () => now.mode, enumerable: true },
    colors: { get: () => ({ ...now.colors }), enumerable: true },
  });
  // Asks for the next of something, again and again. Each answer comes when there is a newer one.
  const follow = async (next, take) => {
    for (;;) {
      let reply;
      try {
        reply = await post(next());
      } catch {
        return;
      }
      if (typeof reply !== "string" || reply === "-") return;
      if (reply[0] !== "=") {
        // Too often just now.
        await new Promise((resolve) => setTimeout(resolve, 1000));
        continue;
      }
      take(parse(reply.slice(1)));
    }
  };
  follow(() => `t${now.rev}`, (told) => {
    now = told;
    paint();
    theme.dispatchEvent(new Event("change"));
  });

  const own = { save, load, theme };
  const feed = "__FEED__";
  let combine = Object.freeze(own);
  if (feed !== "none") {
    // Its data is a plugin's page's own, so it isn't frozen, but it can't be set.
    let data = Object.freeze({ value: null, at: null, stale: false, error: null });
    let number = 0;
    const log = console.info.bind(console);
    const warn = console.warn.bind(console);
    const refresh = () => {
      if (feed === "copy") log("combine.refresh() does nothing in an agent's copy of the page.");
      else post("r").catch(() => {});
    };
    // What came of it is the script's to know, and its author's to read.
    const told = (name, done) => {
      done.catch(({ message }) => warn(`${name}: ${message}`));
      return done;
    };
    const about = async (what) => {
      const { label, text } = Object(what);
      if (typeof label !== "string" || typeof text !== "string") {
        throw new TypeError("combine.ask takes a label and a text.");
      }
      await ask(`a${stringify({ label, text })}`);
    };
    let selected = {};
    let selectedNumber = 0;
    const select = async (key, value) => {
      const text = stringify({ key: String(key), value });
      if (value === undefined || !has(parse(text), "value")) {
        throw new TypeError("combine.selection.set takes a value that JSON can hold. null clears the key.");
      }
      // The answer has what is selected now, so that `get` gives it by the time this is done.
      const reply = await ask(`p${text}`);
      if (reply[0] === "=") hear(parse(reply.slice(1)));
    };
    const selection = new EventTarget();
    const hear = ({ number: told, values }) => {
      // What came another way meanwhile may be newer.
      if (told <= selectedNumber) return;
      selectedNumber = told;
      selected = values;
      selection.dispatchEvent(new Event("change"));
    };
    Object.defineProperties(selection, {
      // Null while nothing is selected, and undefined for a key it isn't told of.
      get: { value: (key) => (has(selected, key) ? selected[key] : undefined), enumerable: true },
      set: { value: (key, value) => told("combine.selection.set", select(key, value)), enumerable: true },
    });
    follow(() => `k${selectedNumber}`, hear);
    combine = new EventTarget();
    const more = { refresh, selection, ask: (what) => told("combine.ask", about(what)) };
    for (const [name, value] of Object.entries({ ...own, ...more })) {
      Object.defineProperty(combine, name, { value, enumerable: true });
    }
    Object.defineProperty(combine, "data", { get: () => data, enumerable: true });
    follow(() => `d${number}`, ({ number: told, ...news }) => {
      number = told;
      data = Object.freeze(news);
      combine.dispatchEvent(new Event("data"));
    });
  }

  // It can be replaced, so that a page with a `combine` of its own still works.
  Object.defineProperty(window, "combine", {
    value: combine,
    configurable: true,
    writable: true,
  });
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_scripts_own_texts_ask_for_something() {
        let of = |text: &str| said(text.to_owned());
        assert_eq!(of("l"), Some(Said::Data(Ask::Load)));
        assert_eq!(of("s[1]"), Some(Said::Data(Ask::Save("[1]".to_owned()))));
        assert_eq!(of("s"), Some(Said::Data(Ask::Save(String::new()))));
        assert_eq!(of("t7"), Some(Said::Theme(7)));
        assert_eq!(of("d0"), Some(Said::News(0)));
        assert_eq!(of("r"), Some(Said::Refresh));
        assert_eq!(of("k3"), Some(Said::Selection(3)));
        for other in [
            "", "l1", "t", "t-1", "tx", "x", "ü", "L", "d", "d-1", "r1", "k", "p",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
        let pick = |key: &str, value: Option<&str>| {
            let (key, value) = (key.to_owned(), value.map(str::to_owned));
            Some(Said::Select(Pick { key, value }))
        };
        assert_eq!(
            of(r#"p{"key":"file","value":{"a": 1.0}}"#),
            pick("file", Some(r#"{"a": 1.0}"#))
        );
        assert_eq!(of(r#"p{"key":"file","value":null}"#), pick("file", None));
        for odd in [
            r#"p{"key":"file"}"#,
            r#"p{"key":1,"value":1}"#,
            r#"p{"key":"file","value":1,"view":2}"#,
            r#"p{"key":"file","value":}"#,
            "p[]",
        ] {
            assert_eq!(of(odd), None, "{odd}");
        }
    }

    #[test]
    fn what_goes_in_the_box_is_never_cut() {
        let about = |label: &str, text: &str| About {
            label: label.to_owned(),
            text: text.to_owned(),
        };
        let asks = |text: &str| said(text.to_owned());
        assert_eq!(
            asks(r#"a{"label":"save","text":"a\nb"}"#),
            Some(Said::Ask(about("save", "a\nb")))
        );
        for odd in [
            "a",
            r#"a{"label":"save"}"#,
            r#"a{"label":"s","text":"","panel":"q"}"#,
        ] {
            assert_eq!(asks(odd), None, "{odd}");
        }
        let code = |label: &str, text: &str| about(label, text).problem().map(|why| why.code);
        let lines = |count| vec!["a"; count].join("\n");
        assert_eq!(code(&"l".repeat(LABEL_MAX), ""), None);
        assert_eq!(code("l", &"t".repeat(TEXT_MAX)), None);
        assert_eq!(code("l", &lines(TEXT_LINES_MAX)), None);
        assert_eq!(code(" ", "t"), Some("empty"));
        for (label, text) in [
            (&*"l".repeat(LABEL_MAX + 1), ""),
            (&*"\u{fc}".repeat(LABEL_MAX / 2 + 1), ""),
            ("two\nlines", ""),
            ("l", &*"t".repeat(TEXT_MAX + 1)),
            ("l", &*lines(TEXT_LINES_MAX + 1)),
        ] {
            assert_eq!(code(label, text), Some("too_large"));
        }
    }

    #[test]
    fn what_goes_in_the_box_mentions_nothing() {
        let escaped = |text: &str| {
            let about = About {
                label: text.to_owned(),
                text: text.to_owned(),
            };
            let About { label, text } = about.escaped();
            assert_eq!(label, text);
            text
        };
        for (text, by) in [
            ("@Component\n@src/x.ts", "\\u0040Component\n\\u0040src/x.ts"),
            ("me@example.org", "me@example.org"),
            ("$deploy $1 ${x} a$9_b", "\\u0024deploy $1 ${x} a\\u00249_b"),
            // What the box leaves out.
            (
                "$\u{34f}deploy a\u{200b}@b",
                "\\u0024\u{34f}deploy a\u{200b}\\u0040b",
            ),
            ("$\ndeploy", "$\ndeploy"),
        ] {
            assert_eq!(escaped(text), by);
        }
    }

    #[test]
    fn an_answer_is_one_text() {
        assert_eq!(reply(&Ok(Some("[1]".to_owned()))), "=[1]");
        assert_eq!(reply(&Ok(None)), "-");
        let refused = reply(&Err(Refusal::new("offline", "a b")));
        assert_eq!(refused, "!offline a b");
    }

    #[test]
    fn a_theme_holds_only_known_names_with_plain_colours() {
        let colours = [
            ("background", "#101112"),
            ("border", "#ffffff14"),
            ("text", "red;} body{display:none"),
            ("muted", "#12345"),
            ("secret", "#101112"),
        ];
        let own = |(name, value): (&str, &str)| (name.to_owned(), value.to_owned());
        let theme = Theme {
            light: false,
            colors: colours.into_iter().map(own).collect(),
            other: BTreeMap::from([own(("text", "#222222"))]),
        };
        assert_eq!(
            theme.told(3),
            r##"{"rev":3,"mode":"dark","colors":{"background":"#101112","border":"#ffffff14"}}"##
        );
        assert_eq!(theme.in_mode(false), theme);
        assert_eq!(
            theme.in_mode(true).told(3),
            r##"{"rev":3,"mode":"light","colors":{"text":"#222222"}}"##
        );
        let light = Theme {
            light: true,
            ..Theme::default()
        };
        assert_eq!(light.told(0), r#"{"rev":0,"mode":"light","colors":{}}"#);
        for way in [Way::Handler, Way::Bridge] {
            let script = script(&light.told(0), Feed::Panel, way);
            assert!(script.contains(r#"let now = {"rev":0,"#) && !script.contains("__"));
        }
    }

    #[test]
    fn the_two_ways_differ_in_one_line_of_the_script() {
        let [handler, bridge] = [Way::Handler, Way::Bridge].map(|way| {
            let script = script("{}", Feed::None, way);
            let post = format!("  const post = {};\n", way.post());
            assert_eq!(script.matches(&post).count(), 1);
            script.replace(&post, "")
        });
        assert_eq!(handler, bridge);
        assert!(Way::Handler.post().contains(HANDLER));
    }

    #[test]
    fn a_page_and_its_bridge_agree_on_names_and_form() {
        let (page, bridge) = (Way::Bridge.post(), bridge());
        for script in [&page, &bridge] {
            assert!(!script.contains("__"), "{script}");
            // The window outlives the document.
            assert!(!script.contains("window.addE") && !script.contains("window.dispatch"));
        }
        let hears = |event: &str| format!(r#".addEventListener("{event}", "#);
        let sends = |event: &str| format!(r#"new CustomEvent("{event}", {{ detail: number + "#);
        for (from, to, event) in [(&page, &bridge, ASK_EVENT), (&bridge, &page, TOLD_EVENT)] {
            assert_eq!(from.matches(&sends(event)).count(), 1, "{event}");
            assert_eq!(to.matches(&hears(event)).count(), 1, "{event}");
            assert!(!from.contains(&hears(event)) && !to.contains(&sends(event)));
        }
        // Both take the number from the same place, and the page makes it that long.
        assert!(page.contains(r#"padStart(20, "0")"#));
        for script in [&page, &bridge] {
            assert!(script.contains("const number = detail.slice(0, 20);"));
            assert!(script.contains("detail.slice(20)"));
        }
        // The handler is the bridge's alone, and hears of no text that is too long.
        assert!(!page.contains(HANDLER) && !page.contains("webkit"));
        let handler = format!("window.webkit.messageHandlers.{HANDLER};");
        assert_eq!(bridge.matches(&handler).count(), 1);
        let limit = bridge.find(&format!("detail.length > 20 + {ASK_MAX}"));
        assert!(limit.unwrap() < bridge.find("postMessage").unwrap());
        assert!(bridge.contains(r#"reply = "!too_large "#));
    }
}
