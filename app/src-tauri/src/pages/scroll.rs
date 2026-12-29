//! Where the user had scrolled to, kept over a reload. A script of Combine's in a world of its
//! own, which no script of the page can reach, says where the page and what scrolls in it are, and
//! puts the same places back in the view that follows. A page can still decide what those places
//! are called, so what the script says is read as plain numbers and short names.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::engine::ViewId;

/// The name of the message handler the script speaks to.
pub const HANDLER: &str = "combinePageScroll";
/// The places kept of a page: itself, and what scrolls in it.
const SPOTS_MAX: usize = 8;
/// In UTF-16 units, as the script counts.
const NAME_MAX: usize = 100;

/// How far something is scrolled. `at` is empty for the page, `#` and an ID, or the way there from
/// the top element: which child, and which child of that.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    at: String,
    x: f64,
    y: f64,
}

/// The places a message holds, or none for one the script didn't make. One place that can't be kept
/// takes none of the others with it.
pub fn spots(message: &str) -> Option<Vec<Spot>> {
    let spots: Vec<serde_json::Value> = serde_json::from_str(message).ok()?;
    let sound = |spot: &Spot| {
        let short = spot.at.encode_utf16().count() <= NAME_MAX;
        short && spot.x.is_finite() && spot.y.is_finite()
    };
    let spots = spots
        .into_iter()
        .filter_map(|spot| serde_json::from_value(spot).ok());
    Some(spots.filter(sound).take(SPOTS_MAX).collect())
}

/// How far the views that ended were scrolled, each until the one that follows it takes that.
#[derive(Default)]
pub struct Left(BTreeMap<ViewId, Vec<Spot>>);

impl Left {
    pub fn put(&mut self, view: ViewId, spots: Vec<Spot>) {
        self.0.insert(view, spots);
    }

    /// `next` follows `view`. It may end before it is made, and then hands this on.
    pub fn pass(&mut self, view: ViewId, next: ViewId) {
        if let Some(spots) = self.0.remove(&view) {
            self.0.insert(next, spots);
        }
    }

    pub fn take(&mut self, view: ViewId) -> Vec<Spot> {
        self.0.remove(&view).unwrap_or_default()
    }
}

/// Asks the script where the page is now.
pub const NOW: &str = "combineScroll()";

const SCRIPT: &str = r##"(() => {
  const before = __SPOTS__;
  const { messageHandlers } = window.webkit;
  const nameOf = (element) => {
    if (element === document.scrollingElement) return "";
    if (element.id) return `#${element.id}`;
    const steps = [];
    for (let at = element; at.parentElement !== null; at = at.parentElement) {
      steps.unshift([...at.parentElement.children].indexOf(at));
    }
    return steps.join("/");
  };
  const find = (name) => {
    if (name === "") return document.scrollingElement;
    if (name[0] === "#") return document.getElementById(name.slice(1));
    let at = document.documentElement;
    for (const step of name.split("/")) at = at?.children[Number(step)];
    return at ?? null;
  };

  // Where it isn't yet, and is still to get to.
  const left = new Map(before.map((spot) => [spot.at, spot]));
  let until = Date.now() + 2000;
  const moved = new Set();
  let waits = false;
  const now = () => {
    const spots = [...moved].filter((element) => element.isConnected)
      .map((element) => ({ at: nameOf(element), x: element.scrollLeft, y: element.scrollTop }))
      .filter(({ at }) => at.length <= __NAME__);
    if (Date.now() >= until) return JSON.stringify(spots);
    return JSON.stringify([...left.values(), ...spots.filter(({ at }) => !left.has(at))]);
  };
  // For Combine, in this world, which the page has no part in.
  window.combineScroll = now;
  const tell = () => {
    waits = false;
    messageHandlers.combinePageScroll.postMessage(now());
  };
  const note = (element) => {
    if (!element) return;
    moved.delete(element);
    moved.add(element);
    if (moved.size > 8) moved.delete(moved.values().next().value);
    if (!waits) setTimeout(tell, 100);
    waits = true;
  };
  addEventListener("scroll", ({ target }) => {
    note(target === document ? document.scrollingElement : target);
  }, { capture: true, passive: true });

  if (before.length === 0) return;
  // A page that builds itself is as tall as it was only after a while. The user goes first.
  const stop = () => { until = 0; };
  for (const kind of ["wheel", "pointerdown", "keydown"]) {
    addEventListener(kind, stop, { capture: true, passive: true, once: true });
  }
  const restore = () => {
    if (until === 0) return;
    for (const [at, { x, y }] of left) {
      const element = find(at);
      if (element === null) continue;
      element.scrollTo({ left: x, top: y, behavior: "instant" });
      note(element);
      const there = Math.abs(element.scrollLeft - x) <= 1 && Math.abs(element.scrollTop - y) <= 1;
      if (there) left.delete(at);
    }
    if (left.size > 0 && Date.now() < until) setTimeout(restore, 50);
  };
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", restore, { once: true });
  else restore();
})();"##;

/// The script for a page that starts at `before`.
pub fn script(before: &[Spot]) -> String {
    let start = serde_json::to_string(before).unwrap_or_else(|_| "[]".to_owned());
    SCRIPT
        .replace("__NAME__", &NAME_MAX.to_string())
        .replace("__SPOTS__", &start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_two_pages_renewed_together_each_goes_on_where_it_was() {
        let at = |y: f64| {
            let at = String::new();
            vec![Spot { at, x: 0.0, y }]
        };
        let [a, b, new_a, new_b, last_a] = [1, 2, 3, 4, 5].map(ViewId);
        let mut left = Left::default();
        // Both have ended before the first of the new ones is made.
        left.put(a, at(10.0));
        left.put(b, at(20.0));
        left.pass(a, new_a);
        left.pass(b, new_b);
        // One is loaded again before its view is made.
        left.pass(new_a, last_a);
        assert_eq!(left.take(new_b), at(20.0));
        assert_eq!(left.take(last_a), at(10.0));
        // One that ended with nothing kept starts anew.
        left.pass(b, new_b);
        assert_eq!(left.take(new_b), []);
        assert!(left.0.is_empty());
    }

    #[test]
    fn only_numbers_and_short_names_are_kept() {
        let one = r##"[{"at":"","x":0,"y":812.5},{"at":"#list","x":1,"y":2}]"##;
        assert_eq!(spots(one).unwrap().len(), 2);
        assert_eq!(spots("[]"), Some(Vec::new()));
        for bad in ["", "1", "{}"] {
            assert_eq!(spots(bad), None, "{bad}");
        }
        // What can't be kept goes alone.
        let long = format!(r#"{{"at":"{}","x":0,"y":0}}"#, "a".repeat(101));
        for bad in [&long, r#"{"at":"","x":null,"y":0}"#, "7"] {
            let kept = spots(&format!(r##"[{bad},{{"at":"#list","x":1,"y":2}}]"##)).unwrap();
            assert_eq!(kept.len(), 1, "{bad}");
            assert_eq!(kept[0].at, "#list");
        }
        // As long as the script lets through, though it is more in bytes.
        let wide = format!(r#"[{{"at":"{}","x":0,"y":0}}]"#, "\u{4e2d}".repeat(100));
        assert_eq!(spots(&wide).unwrap().len(), 1);
        let many = format!("[{}]", [r#"{"at":"","x":0,"y":0}"#; 9].join(","));
        assert_eq!(spots(&many).unwrap().len(), SPOTS_MAX);
        // A name goes back into a script as a JSON text.
        let odd = r##"[{"at":"#\"];alert(1)//","x":0,"y":0}]"##;
        let again = serde_json::to_string(&spots(odd).unwrap()).unwrap();
        assert!(again.contains(r##"#\"];alert(1)//"##), "{again}");
    }
}
