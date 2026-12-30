//! The check that comes before each page: whether the filter with its rules is in force. WebKitGTK
//! doesn't say. So a document of ours, at an address of the page, asks for a name that the rules
//! block, and before and after that for one they let through. The two asks differ in the name alone,
//! and this page's own handler answers both. When it hears of the second and not of the first, it is
//! the filter that made the difference.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::super::address::{PageKey, SCHEME};
use super::super::engine::OpenError;

/// The document of the check. No file of a page starts with a dot.
pub fn address(key: &PageKey) -> String {
    format!("{}/.combine-check", key.origin())
}

/// What the page's rules block, as they do any name but its own.
pub fn blocked_address() -> String {
    format!("{SCHEME}://check/")
}

/// What they let through. Only the page's own handler hears of it, which refuses it after the check.
pub fn control_address() -> String {
    format!("{SCHEME}://control/")
}

/// The page's rules with the one that the check needs. What isn't a list of rules stays as it is,
/// for the engine to refuse.
pub fn with_control(rules: &str) -> String {
    let Ok(mut list) = serde_json::from_str::<Vec<Value>>(rules) else {
        return rules.to_owned();
    };
    list.push(serde_json::json!({
        "trigger": {
            "url-filter": format!("^{}$", control_address()),
            "url-filter-is-case-sensitive": true,
        },
        "action": { "type": "ignore-previous-rules" },
    }));
    Value::Array(list).to_string()
}

/// The policy of that document, which lets it ask: it is the filter that has to refuse it.
pub fn policy() -> String {
    format!("default-src 'none'; connect-src {SCHEME}:")
}

/// Asks, in that document, and says where it ran and what came of each.
pub fn script() -> String {
    let (control, blocked) = (control_address(), blocked_address());
    format!(
        "const said = [location.href];
         for (const address of ['{control}', '{blocked}', '{control}']) {{
           said.push(await fetch(address, {{ cache: 'no-store' }}).then(() => 'answered', () => 'refused'));
         }}
         return said.join(' ');"
    )
}

enum State {
    Runs,
    Passed,
    Failed(OpenError),
}

/// How far the check of a view is. It passes or fails once and for all, and nothing of the page is
/// served before it passed.
pub struct Check {
    address: String,
    until: Cell<Instant>,
    state: RefCell<State>,
    /// What the filter has to block came through.
    blocked_heard: Cell<bool>,
    controls_heard: Cell<u32>,
}

impl Check {
    /// Its document has to be there before `until`.
    pub fn new(key: &PageKey, until: Instant) -> Check {
        Check {
            address: address(key),
            until: Cell::new(until),
            state: RefCell::new(State::Runs),
            blocked_heard: Cell::new(false),
            controls_heard: Cell::new(0),
        }
    }

    /// Its document is there at `now`, so the page's process has started, and from here on it has
    /// `time`. False when that came too late: a busy main loop may tell it before the timer.
    pub fn begin(&self, now: Instant, time: Duration) -> bool {
        if self.is_late(now) {
            self.over(OpenError::Slow);
            return false;
        }
        self.until.set(now + time);
        true
    }

    /// Whether its time is over at `now`.
    pub fn is_late(&self, now: Instant) -> bool {
        now >= self.until.get()
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn has_passed(&self) -> bool {
        matches!(*self.state.borrow(), State::Passed)
    }

    /// The handler was asked for `address`. Says whether it is one of the two. Once the check is
    /// over it is an address as any other that isn't the page's.
    pub fn hears(&self, address: &str) -> bool {
        if !matches!(*self.state.borrow(), State::Runs) {
            return false;
        }
        if address == blocked_address() {
            self.blocked_heard.set(true);
        } else if address == control_address() {
            self.controls_heard.set(self.controls_heard.get() + 1);
        } else {
            return false;
        }
        true
    }

    /// To be called as soon as a failure is seen, whatever is still on its way.
    pub fn fail(&self, why: &str) {
        let text = format!("the page's rules couldn't be checked: {why}");
        self.over(OpenError::NotEnforced(text));
    }

    fn over(&self, error: OpenError) {
        let mut state = self.state.borrow_mut();
        if matches!(*state, State::Runs) {
            *state = State::Failed(error);
        }
    }

    /// Takes what the document said, at `now`, and gives why the page may not be opened, if so. The
    /// first failure stays, whatever is said later.
    pub fn end(&self, said: Result<String, String>, now: Instant) -> Result<(), OpenError> {
        let wanted = format!("{} answered refused answered", self.address);
        if self.blocked_heard.get() {
            self.fail("they are not in force");
        } else if self.is_late(now) {
            self.over(OpenError::Slow);
        }
        match said {
            Err(why) => self.fail(&why),
            Ok(said) if said != wanted || self.controls_heard.get() != 2 => {
                self.fail("the check itself didn't get through");
            }
            Ok(_) => {}
        }
        let mut state = self.state.borrow_mut();
        if let State::Failed(why) = &*state {
            return Err(why.clone());
        }
        *state = State::Passed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::HostId;

    use super::super::super::address::PageRef;
    use super::super::super::serve::PageFolder;
    use super::*;

    struct Rig {
        check: Check,
        start: Instant,
    }

    fn page() -> PageKey {
        let page = PageRef {
            host: HostId("host".to_owned()),
            space: "/space".to_owned(),
            panel: "p".to_owned(),
        };
        PageKey::new(&page, "record")
    }

    impl Rig {
        fn new() -> Rig {
            let start = Instant::now();
            let until = start + Duration::from_secs(15);
            Rig {
                check: Check::new(&page(), until),
                start,
            }
        }

        /// As when the handler heard of the control before and after, and of nothing else.
        fn asked(self) -> Rig {
            for _ in 0..2 {
                assert!(self.check.hears(&control_address()));
            }
            self
        }

        fn good(&self) -> Result<String, String> {
            let address = self.check.address();
            Ok(format!("{address} answered refused answered"))
        }

        fn end(&self, said: Result<String, String>, after: u64) -> Result<(), OpenError> {
            let end = self.start + Duration::from_secs(after);
            let ended = self.check.end(said, end);
            assert_eq!(self.check.has_passed(), ended.is_ok());
            ended
        }
    }

    fn not(why: &str) -> Result<(), OpenError> {
        let text = format!("the page's rules couldn't be checked: {why}");
        Err(OpenError::NotEnforced(text))
    }

    #[test]
    fn it_passes_when_the_rules_alone_made_the_difference() {
        let rig = Rig::new().asked();
        assert!(!rig.check.has_passed());
        assert_eq!(rig.end(rig.good(), 14), Ok(()));
        // What fails later is the page's.
        rig.check.fail("late");
        assert!(rig.check.has_passed());
    }

    #[test]
    fn a_failure_counts_from_when_it_is_seen() {
        // The document's good word was on its way when the engine told of the end.
        let rig = Rig::new().asked();
        rig.check.fail("its process ended");
        for _ in 0..2 {
            assert_eq!(rig.end(rig.good(), 1), not("its process ended"));
        }
    }

    #[test]
    fn a_good_word_after_the_time_counts_for_nothing() {
        // The main loop was busy, and the timer comes only after this.
        let rig = Rig::new().asked();
        assert_eq!(rig.end(rig.good(), 15), Err(OpenError::Slow));
        assert_eq!(rig.end(rig.good(), 1), Err(OpenError::Slow));
    }

    #[test]
    fn its_time_starts_again_once_its_document_is_there() {
        let begins = |after| {
            let rig = Rig::new().asked();
            let now = rig.start + Duration::from_secs(after);
            let begun = rig.check.begin(now, Duration::from_secs(15));
            (rig, begun)
        };
        let (rig, begun) = begins(14);
        assert!(begun && !rig.check.is_late(rig.start + Duration::from_secs(28)));
        assert_eq!(rig.end(rig.good(), 28), Ok(()));
        let (rig, _) = begins(14);
        assert_eq!(rig.end(rig.good(), 29), Err(OpenError::Slow));
        // The document came too late, and is told before the timer: nothing opens the page then.
        let (rig, begun) = begins(15);
        assert!(!begun && rig.check.is_late(rig.start + Duration::from_secs(15)));
        assert_eq!(rig.end(rig.good(), 16), Err(OpenError::Slow));
        // That the rules don't hold is the worse of the two.
        let rig = Rig::new().asked();
        assert!(rig.check.hears(&blocked_address()));
        assert_eq!(rig.end(rig.good(), 15), not("they are not in force"));
    }

    #[test]
    fn a_refusal_that_isnt_the_filters_is_no_proof() {
        let through = not("the check itself didn't get through");
        // Everything is refused, or was before it got anywhere.
        let rig = Rig::new();
        let said = format!("{} refused refused refused", rig.check.address());
        assert_eq!(rig.end(Ok(said), 1), through);
        let rig = Rig::new();
        assert!(rig.check.hears(&control_address()));
        assert_eq!(rig.end(rig.good(), 1), through);
        // It ran elsewhere.
        let rig = Rig::new().asked();
        let said = "about:blank answered refused answered".to_owned();
        assert_eq!(rig.end(Ok(said), 1), through);
        // The rules let it through.
        let rig = Rig::new().asked();
        assert!(rig.check.hears(&blocked_address()));
        assert_eq!(rig.end(rig.good(), 1), not("they are not in force"));
        assert!(!rig.check.hears("combine-page://other/"));
    }

    #[test]
    fn after_the_check_its_addresses_are_refused_and_change_nothing() {
        let rig = Rig::new().asked();
        assert_eq!(rig.end(rig.good(), 1), Ok(()));
        for address in [control_address(), blocked_address()] {
            assert!(!rig.check.hears(&address));
            // So it is asked for as if it were a file of the page, and gets nothing.
            let answer = PageFolder::default().answer(&page(), "GET", &address, None);
            assert_eq!((answer.status, &*answer.body), (403, &b""[..]));
        }
        assert!(rig.check.has_passed());
        // The view that takes the page's place has a check of its own, which starts from nothing.
        let next = Rig::new();
        assert!(!next.check.has_passed());
        assert!(next.end(next.good(), 1).is_err());
    }

    #[test]
    fn the_control_is_one_more_rule_and_lets_that_name_alone_through() {
        let rules = with_control(r#"[{"a":1}]"#);
        let rules: Vec<Value> = serde_json::from_str(&rules).expect("a list");
        assert_eq!(rules.len(), 2);
        let trigger = &rules[1]["trigger"];
        assert_eq!(trigger["url-filter"], "^combine-page://control/$");
        assert_eq!(trigger["url-filter-is-case-sensitive"], true);
        assert_eq!(with_control("{"), "{");
    }
}
