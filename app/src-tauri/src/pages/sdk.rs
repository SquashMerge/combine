//! What a page may ask of Combine: `combine.save`, `combine.load` and `combine.theme`, in words of
//! neither the engine nor the platform. A page's script asks in short texts and gets a text back.
//! It can ask by hand too, so nothing but a text of the right shape and size is taken, and none
//! names a page: whose data it is follows from the view that asked.

use std::collections::BTreeMap;

use combine_protocol::PAGE_STORE_MAX;
use serde::{Deserialize, Serialize};

/// The loads and saves of a view that may wait for an answer.
pub const WAITING_MAX: usize = 4;
/// What a view may ask in a second.
pub const ASKS_PER_SECOND: u32 = 20;
/// The most UTF-16 units of what a page asks: a save's mark, and a text of only ASCII.
pub const ASK_MAX: usize = 1 + PAGE_STORE_MAX;

/// Something about the page's own data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Load,
    /// The JSON text to save. The host checks that it is JSON.
    Save(String),
}

/// What a page's text asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Data(Ask),
    /// The theme, once it isn't the one with this number.
    Theme(u64),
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

/// The script that makes `window.combine`, before any of the page's own. `theme` is what
/// [`Theme::told`] gives.
pub fn script(theme: &str) -> String {
    SCRIPT
        .replace("__MAX__", &PAGE_STORE_MAX.to_string())
        .replace("__THEME__", theme)
}

const SCRIPT: &str = r#"(() => {
  const bridge = window.webkit.messageHandlers.combinePage;
  const post = bridge.postMessage.bind(bridge);
  const { stringify, parse } = JSON;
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
  const follow = async () => {
    for (;;) {
      let reply;
      try {
        reply = await post(`t${now.rev}`);
      } catch {
        return;
      }
      if (typeof reply !== "string" || reply === "-") return;
      if (reply[0] !== "=") {
        // Too often just now.
        await new Promise((resolve) => setTimeout(resolve, 1000));
        continue;
      }
      now = parse(reply.slice(1));
      paint();
      theme.dispatchEvent(new Event("change"));
    }
  };
  follow();

  // It can be replaced, so that a page with a `combine` of its own still works.
  Object.defineProperty(window, "combine", {
    value: Object.freeze({ save, load, theme }),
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
        for other in ["", "l1", "t", "t-1", "tx", "x", "ü", "L"] {
            assert_eq!(of(other), None, "{other}");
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
        let script = script(&light.told(0));
        assert!(script.contains(r#"let now = {"rev":0,"#) && !script.contains("__"));
    }
}
