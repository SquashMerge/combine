//! Where an app's page is, and whose load is under way. WebKitGTK tells of loads without saying who
//! asked for one, so an agent's `go` puts a number in its request, which is seen again wherever the
//! engine shows that request, also after a redirect. The page's own loads have none, but
//! Back and Reload may send an older one again, which is no step's any more.
//!
//! The number says which `go` it is and nothing else: the program sees it too, so it proves nothing.

use super::super::engine::Led;

/// The request header with the number.
pub const HEADER: &str = "X-Combine-Step";

/// How a load failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fails {
    /// It gave way to another one.
    Cancelled,
    /// It was refused here.
    Refused,
    Broke,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Asked,
    /// The engine asked whether it may go there. It is a load of its own next, unless it leads to a
    /// part of the document that is there.
    Decided,
    Started,
    /// Its document came. The next that is whole is where it led, though a page may have sent it on
    /// by a script.
    Came,
}

/// One [`super::super::engine::AppEngine::lead`].
struct Lead {
    step: u64,
    number: String,
    /// As the engine writes it, once it is known.
    address: String,
    stage: Stage,
    /// Something else happened since it was decided.
    passed: bool,
}

#[derive(Default)]
pub struct Going {
    lead: Option<Lead>,
    /// A load is under way that brought no document yet.
    loading: bool,
    failed: Option<Fails>,
}

impl Going {
    pub fn lead(&mut self, step: u64, number: String) {
        self.lead = Some(Lead {
            step,
            number,
            address: String::new(),
            stage: Stage::Asked,
            passed: false,
        });
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    fn is_lead(&self, number: Option<&str>) -> bool {
        let lead = self.lead.as_ref();
        number.is_some_and(|number| lead.is_some_and(|lead| lead.number == number))
    }

    fn ends(&mut self, there: bool) -> Option<Led> {
        let step = self.lead.take()?.step;
        Some(Led { step, there })
    }

    fn stage(&self) -> Option<Stage> {
        self.lead.as_ref().map(|lead| lead.stage)
    }

    /// The engine asked whether something, the page or a frame, may go to `address`, with this
    /// number in its request. Says whether it is the lead's.
    pub fn decided(&mut self, number: Option<&str>, address: &str) -> bool {
        let is_lead = self.is_lead(number);
        if let Some(lead) = &mut self.lead {
            if is_lead && lead.stage == Stage::Asked {
                lead.stage = Stage::Decided;
                address.clone_into(&mut lead.address);
            } else if !is_lead {
                lead.passed = lead.stage == Stage::Decided;
            }
        }
        is_lead
    }

    pub fn started(&mut self) {
        self.loading = true;
        self.failed = None;
    }

    /// The page's document is asked for, with this number.
    pub fn requested(&mut self, number: Option<&str>) -> Option<Led> {
        if self.is_lead(number) {
            if let Some(lead) = &mut self.lead {
                lead.stage = Stage::Started;
            }
            return None;
        }
        // One that was on its way before the lead was even decided says nothing of it.
        (self.stage() == Some(Stage::Decided))
            .then(|| self.ends(false))
            .flatten()
    }

    pub fn committed(&mut self) {
        self.loading = false;
        if let Some(lead) = &mut self.lead {
            if lead.stage == Stage::Started {
                lead.stage = Stage::Came;
            }
        }
    }

    /// The view shows another address.
    pub fn moved(&mut self) {
        if let Some(lead) = &mut self.lead {
            lead.passed |= lead.stage == Stage::Decided;
        }
    }

    /// `early` when nothing of it was shown.
    pub fn failed(&mut self, how: Fails, early: bool) -> Option<Led> {
        self.loading = false;
        self.failed = Some(how);
        match how {
            // Said as a failure, which ends the step too.
            Fails::Broke => {
                self.lead = None;
                None
            }
            _ if early && self.stage() == Some(Stage::Started) => self.ends(false),
            Fails::Refused | Fails::Cancelled => None,
        }
    }

    /// A load ended. Says whether the page is whole now, and what came of the lead.
    pub fn finished(&mut self) -> (bool, Option<Led>) {
        self.loading = false;
        let failed = self.failed.take();
        // A document that was sent elsewhere by its script, and refused, is still there.
        let stands = matches!(failed, None | Some(Fails::Refused));
        let came = stands && self.stage() == Some(Stage::Came);
        (failed.is_none(), came.then(|| self.ends(true)).flatten())
    }

    /// The document that is there says that it is at `address`, and nothing is loading.
    pub fn looked(&mut self, address: &str) -> Option<Led> {
        let lead = self
            .lead
            .as_ref()
            .filter(|lead| lead.stage == Stage::Decided)?;
        if lead.address == address {
            // A part of what is there: nothing is loaded for it.
            return self.ends(true);
        }
        lead.passed.then(|| self.ends(false)).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THERE: Option<Led> = Some(Led {
        step: 7,
        there: true,
    });
    const NOT: Option<Led> = Some(Led {
        step: 7,
        there: false,
    });
    const OURS: Option<&str> = Some("50");
    const TO: &str = "http://localhost:3000/a";

    fn led() -> Going {
        let mut going = Going::default();
        going.lead(7, "50".to_owned());
        going
    }

    /// A load up to its request.
    #[track_caller]
    fn starts(going: &mut Going, number: Option<&str>) -> Option<Led> {
        going.decided(number, TO);
        going.started();
        going.requested(number)
    }

    #[test]
    fn it_is_there_once_its_document_is_whole() {
        let mut going = led();
        assert_eq!(starts(&mut going, OURS), None);
        assert!(going.is_loading());
        // A redirect.
        assert!(going.decided(OURS, "http://localhost:3000/b"));
        going.committed();
        assert!(!going.is_loading());
        assert_eq!(going.finished(), (true, THERE));
        // It is told once.
        assert_eq!(going.finished(), (true, None));
    }

    #[test]
    fn the_pages_own_load_of_the_same_address_isnt_it() {
        // It was on its way before.
        let mut going = Going::default();
        going.decided(None, TO);
        going.lead(7, "50".to_owned());
        going.started();
        assert_eq!(going.requested(None), None);
        assert_eq!(going.failed(Fails::Cancelled, true), None);
        assert_eq!(going.finished(), (false, None));
        assert_eq!(starts(&mut going, OURS), None);
        going.committed();
        assert_eq!(going.finished(), (true, THERE));

        // It took the lead's place before that began.
        let mut going = led();
        going.decided(OURS, TO);
        assert_eq!(starts(&mut going, None), NOT);
        going.committed();
        assert_eq!(going.finished(), (true, None));

        // Or after.
        let mut going = led();
        starts(&mut going, OURS);
        assert_eq!(going.failed(Fails::Cancelled, true), NOT);
        assert_eq!(going.finished(), (false, None));
    }

    #[test]
    fn an_old_number_isnt_it() {
        // Back and Reload ask as the first time.
        let mut going = led();
        assert_eq!(starts(&mut going, Some("49")), None);
        going.committed();
        assert_eq!(going.finished(), (true, None));
    }

    #[test]
    fn a_part_of_the_document_is_there_at_once() {
        let mut going = led();
        assert_eq!(going.looked(TO), None, "not yet asked for");
        going.decided(OURS, TO);
        assert_eq!(going.looked("http://localhost:3000/"), None);
        assert_eq!(going.looked(TO), THERE);
        // The page went to a part of its own instead.
        let mut going = led();
        going.decided(OURS, TO);
        going.decided(None, "http://localhost:3000/#y");
        going.moved();
        assert_eq!(going.looked("http://localhost:3000/#y"), NOT);
    }

    #[test]
    fn a_page_that_is_sent_on_is_there_when_that_is() {
        let mut going = led();
        starts(&mut going, OURS);
        going.committed();
        assert_eq!(going.failed(Fails::Cancelled, false), None);
        assert_eq!(going.finished(), (false, None));
        assert_eq!(starts(&mut going, None), None);
        going.committed();
        assert_eq!(going.finished(), (true, THERE));
        // Sent to another site, which is refused, it stays.
        let mut going = led();
        starts(&mut going, OURS);
        going.committed();
        going.started();
        assert_eq!(going.failed(Fails::Refused, true), None);
        assert_eq!(going.finished(), (false, THERE));
    }

    #[test]
    fn what_is_refused_goes_nowhere_and_what_breaks_is_said_otherwise() {
        let mut going = led();
        starts(&mut going, OURS);
        assert_eq!(going.failed(Fails::Refused, true), NOT);
        let mut going = led();
        starts(&mut going, OURS);
        assert_eq!(going.failed(Fails::Broke, true), None);
        assert_eq!(going.finished(), (false, None));
        assert_eq!(starts(&mut going, None), None);
    }

    #[test]
    fn a_later_lead_takes_the_place_of_the_one_before() {
        let mut going = led();
        going.decided(OURS, TO);
        going.lead(8, "51".to_owned());
        assert_eq!(starts(&mut going, OURS), None);
        assert_eq!(going.failed(Fails::Cancelled, true), None);
        starts(&mut going, Some("51"));
        going.committed();
        let later = Led {
            step: 8,
            there: true,
        };
        assert_eq!(going.finished(), (true, Some(later)));
    }
}
