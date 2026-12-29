//! Where the user had scrolled to, kept over a reload. A script of Combine's in a world of its
//! own, which no script of the page can reach, says where the page and what scrolls in it are, and
//! puts the same places back in the view that follows. A page can still decide what those places
//! are called, so what the script says is read as plain numbers and short names.

use serde::{Deserialize, Serialize};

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

  const moved = new Set();
  let waits = false;
  const now = () => {
    const spots = [...moved].filter((element) => element.isConnected)
      .map((element) => ({ at: nameOf(element), x: element.scrollLeft, y: element.scrollTop }))
      .filter(({ at }) => at.length <= __NAME__);
    return JSON.stringify(spots);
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
  let until = Date.now() + 2000;
  const stop = () => { until = 0; };
  for (const kind of ["wheel", "pointerdown", "keydown"]) {
    addEventListener(kind, stop, { capture: true, passive: true, once: true });
  }
  const left = new Map(before.map((spot) => [spot.at, spot]));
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
