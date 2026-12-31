//! The data of plugins' pages: what the loader of each page's panel gave last, as the panel lists of
//! the space the app watches announce it. A page is told when that, or what is to be said of it,
//! changes.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    HostId, PanelResult, PanelState, PanelSummary, Panels, RequestId, ResultMark,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::address::{PageRef, Record};

/// How long a page's run may go unanswered before it may ask again: a host that has much to say
/// answers some never. As long as a table's (`hosts/outbound.rs`).
const REFRESH_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 5_000 });

/// What a page is told of its data: a number that goes up with each change, and the JSON text.
pub type News = (u64, Arc<str>);

/// Why a page has no newer data. `code` is for its script, `message` for whoever reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trouble {
    pub code: String,
    pub message: String,
}

impl Trouble {
    fn new(code: &str, message: impl Into<String>) -> Trouble {
        Trouble {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

/// Which result it is. The host counts its results from 1 again when it starts, so the number says
/// nothing without the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResultOf {
    session: u64,
    revision: u64,
    record: Record,
    result: u64,
}

/// What the watched space's list offers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Offer {
    of: ResultOf,
    /// Which of the host's watches offers it, as this file counts them, and for which run.
    watch: u64,
    target: Option<u64>,
    at: u64,
}

struct Got {
    of: ResultOf,
    /// The value, as the loader's JSON has it.
    value: Box<RawValue>,
    at: u64,
    /// Tells it from the ones before.
    number: u64,
}

/// What the last list said beside the offer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Standing {
    stale: bool,
    trouble: Option<Trouble>,
}

/// The data of one page.
#[derive(Default)]
struct PageResult {
    /// It is open, so its result is fetched and kept.
    open: bool,
    /// How many copies of it wait for its result, which is fetched for them too.
    lends: usize,
    /// The page the rest is of.
    record: Option<Record>,
    offer: Option<Offer>,
    got: Option<Got>,
    standing: Standing,
    /// Its loader runs and gave nothing yet.
    first: bool,
    /// The request on its way, and what for. There is one at a time.
    asked: Option<(RequestId, Offer)>,
    /// Why the offer couldn't be had. The next list is reason enough to try again.
    failed: Option<Trouble>,
    /// The run asked for, and until when its answer is waited for.
    refreshing: Option<(RequestId, Instant)>,
    /// The host is away, or can't say whether the page may run.
    away: bool,
    unsettled: bool,
    told: Option<(Face, News)>,
}

/// What a page has, for a copy of it.
#[derive(Debug, Clone, Default)]
pub struct Loaned {
    pub news: Option<News>,
    /// Whether there is a value in it, whether that is an old one, and why there is no newer one.
    pub has: bool,
    pub stale: bool,
    pub trouble: Option<Trouble>,
}

/// All that a page is told by, but for the value itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Face {
    got: Option<u64>,
    stale: bool,
    error: Option<Trouble>,
}

/// A result to be asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub session: u64,
    pub result: u64,
}

/// A run to be asked for, by the result the page has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refresh {
    pub session: u64,
    pub result: u64,
    pub target: Option<u64>,
}

/// A host's watch, as its lists tell of it: the one that answers a watch names its request, and
/// those after it are of the same.
#[derive(Default)]
struct Watch {
    /// Goes up with each, also of the same space.
    number: u64,
    space: String,
    /// The window ended it: the first request after that. What the host says until it answers a
    /// watch sent since is no offer.
    over: Option<RequestId>,
}

#[derive(Default)]
pub struct Results {
    pages: BTreeMap<PageRef, PageResult>,
    watches: BTreeMap<HostId, Watch>,
    /// Counts what pages were told, and the values.
    last: u64,
}

#[derive(Serialize)]
struct Told<'a> {
    number: u64,
    value: Option<&'a RawValue>,
    at: Option<u64>,
    stale: bool,
    error: Option<&'a Trouble>,
}

impl PageResult {
    fn is_used(&self) -> bool {
        self.open || self.lends > 0
    }

    /// Lets go of what nobody has any more.
    fn rest(&mut self) {
        if !self.is_used() {
            (self.got, self.told) = (None, None);
        }
    }

    /// What there is to say of it, as the page's script takes it.
    fn text(&self, number: u64) -> News {
        let (face, got) = (self.face(), self.got.as_ref());
        let told = Told {
            number,
            value: got.map(|got| &*got.value),
            at: got.map(|got| got.at),
            stale: face.stale,
            error: face.error.as_ref(),
        };
        let text = serde_json::to_string(&told).unwrap_or_default();
        (number, text.into())
    }

    /// Forgets all that is of another page than this one.
    fn is_of(&mut self, record: &Record) {
        if self.record.as_ref() != Some(record) {
            self.record = Some(record.clone());
            (self.offer, self.got, self.failed) = (None, None, None);
            self.standing = Standing::default();
        }
    }

    fn face(&self) -> Face {
        let failed = self.failed.as_ref();
        let error = if self.away {
            Some(Trouble::new("offline", "The page's host isn't connected."))
        } else if self.unsettled {
            let why = self.standing.trouble.as_ref();
            let text = "The host can't tell just now whether this page may run.";
            let text = why.map_or(text, |why| &why.message);
            Some(Trouble::new("unsettled", text))
        } else {
            let failed = || failed.cloned();
            self.standing.trouble.clone().or_else(failed)
        };
        let got = self.got.as_ref().map(|got| got.number);
        Face {
            got,
            stale: got.is_some() && (self.standing.stale || error.is_some()),
            error,
        }
    }

    /// Whether a newer result is on its way. What there is to say waits for it.
    fn pulls(&self) -> bool {
        let settled = !self.away && !self.unsettled;
        settled && self.offer.is_some() && self.current().is_none() && self.failed.is_none()
    }

    /// What the result it has is offered as now.
    fn current(&self) -> Option<&Offer> {
        let got = self.got.as_ref()?;
        self.offer.as_ref().filter(|offer| offer.of == got.of)
    }

    /// The offer to fetch now.
    fn wanted(&self) -> Option<&Offer> {
        let free = self.is_used() && self.asked.is_none();
        self.offer.as_ref().filter(|_| free && self.pulls())
    }
}

impl Results {
    /// Takes what a host's list says, over the connection with that number.
    pub fn listed(&mut self, host: &HostId, session: u64, list: &Panels) {
        let watch = self.watches.entry(host.clone()).or_default();
        if list.request.is_some() || watch.space != list.space {
            let since = |first: &RequestId| list.request.is_some_and(|request| request >= *first);
            *watch = Watch {
                number: watch.number + 1,
                space: list.space.clone(),
                over: watch.over.filter(|first| !since(first)),
            };
            // Of the pages elsewhere nothing more is heard. They keep what they have.
            for (page, of) in &mut self.pages {
                if page.host == *host && page.space != list.space {
                    of.offer = None;
                }
            }
        }
        let (watch, over) = (watch.number, watch.over.is_some());
        for panel in &list.panels {
            let page = PageRef {
                host: host.clone(),
                space: list.space.clone(),
                panel: panel.id.clone(),
            };
            let known = self.pages.contains_key(&page);
            if known
                || panel
                    .page
                    .as_ref()
                    .is_some_and(|page| page.plugin.is_some())
            {
                let of = self.pages.entry(page).or_default();
                of.away = false;
                of.listed(session, watch, panel);
                if over {
                    of.offer = None;
                }
            }
        }
        if list.error.is_none() {
            self.pages.retain(|page, of| {
                let here = page.host == *host && page.space == list.space;
                of.is_used() || !here || list.panels.iter().any(|panel| panel.id == page.panel)
            });
        }
    }

    /// The window ended its watch, before the request `next` was sent. Pages keep what they have,
    /// and the next watch offers it anew.
    pub fn unwatched(&mut self, host: &HostId, next: RequestId) {
        self.watches.entry(host.clone()).or_default().over = Some(next);
        for (_, of) in self.pages.iter_mut().filter(|(page, _)| page.host == *host) {
            of.offer = None;
        }
    }

    /// The host can't say, or can again, whether the page may run.
    pub fn unsettled(&mut self, page: &PageRef, unsettled: bool) {
        if let Some(of) = self.pages.get_mut(page) {
            of.unsettled = unsettled;
        }
    }

    /// The page at the panel is this one from now on.
    pub fn is_of(&mut self, page: &PageRef, record: &Record) {
        if let Some(of) = self.pages.get_mut(page) {
            of.is_of(record);
        }
    }

    pub fn opened(&mut self, page: &PageRef) {
        self.pages.entry(page.clone()).or_default().open = true;
    }

    /// Lets go of what a page has that isn't open any more. What was asked for is still answered.
    pub fn closed(&mut self, page: &PageRef) {
        if let Some(of) = self.pages.get_mut(page) {
            of.open = false;
            of.rest();
        }
    }

    /// A copy of the page waits for what it has, until [`Results::lent`].
    pub fn lend(&mut self, page: &PageRef) {
        self.pages.entry(page.clone()).or_default().lends += 1;
    }

    /// What a copy of the page, which is that of `record`, gets. None while its first result or a
    /// newer one is on its way, unless it is `late`.
    pub fn loan(&self, page: &PageRef, record: &Record, late: bool) -> Option<Loaned> {
        let of = self.pages.get(page);
        let Some(of) = of.filter(|of| of.record.as_ref() == Some(record)) else {
            return late.then(Loaned::default);
        };
        let comes = of.pulls() || (of.first && of.got.is_none());
        if comes && !late {
            return None;
        }
        let face = of.face();
        Some(Loaned {
            news: Some(of.text(1)),
            has: face.got.is_some(),
            stale: face.stale,
            trouble: face.error,
        })
    }

    pub fn lent(&mut self, page: &PageRef) {
        if let Some(of) = self.pages.get_mut(page) {
            of.lends = of.lends.saturating_sub(1);
            of.rest();
        }
    }

    /// The connection ended. What a host offered over it is of no use over the next.
    pub fn disconnected(&mut self, host: &HostId) {
        self.watches.remove(host);
        for (_, of) in self.pages.iter_mut().filter(|(page, _)| page.host == *host) {
            (of.offer, of.asked, of.failed, of.refreshing) = (None, None, None, None);
            of.away = true;
            of.unsettled = false;
        }
    }

    /// What to ask the page's host for now, to be told of with [`Results::asked`].
    pub fn pull(&self, page: &PageRef) -> Option<Pull> {
        let offer = self.pages.get(page)?.wanted()?;
        Some(Pull {
            session: offer.of.session,
            result: offer.of.result,
        })
    }

    pub fn asked(&mut self, page: &PageRef, request: RequestId) {
        if let Some(of) = self.pages.get_mut(page) {
            let offer = of.offer.clone();
            of.asked = offer.map(|offer| (request, offer));
        }
    }

    /// A host answered: whose request it was. The answer counts only for what is still offered as it
    /// was when it was asked for.
    pub fn answered(&mut self, host: &HostId, result: &PanelResult) -> Option<PageRef> {
        self.last += 1;
        let number = self.last;
        let (page, of, offer) = self.take_asked(host, result.request)?;
        if of.offer.as_ref() != Some(&offer) || !of.is_used() {
            return Some(page);
        }
        let is_it = result.space == page.space
            && result.panel == page.panel
            && result.result_id == offer.of.result;
        match value(result).filter(|_| is_it) {
            Some(value) => {
                of.failed = None;
                of.got = Some(Got {
                    of: offer.of,
                    value,
                    at: offer.at,
                    number,
                });
            }
            None => {
                let why = Trouble::new("failed", "The host's answer isn't a page's data.");
                of.failed = Some(why);
            }
        }
        Some(page)
    }

    /// A host refused what was asked for, or a run.
    pub fn refused(&mut self, host: &HostId, request: RequestId, message: &str) -> Option<PageRef> {
        if let Some(page) = self.refreshed(host, request) {
            return Some(page);
        }
        let (page, of, offer) = self.take_asked(host, request)?;
        if of.offer.as_ref() == Some(&offer) {
            of.failed = Some(Trouble::new("failed", message));
        }
        Some(page)
    }

    fn take_asked(
        &mut self,
        host: &HostId,
        request: RequestId,
    ) -> Option<(PageRef, &mut PageResult, Offer)> {
        let mut pages = self.pages.iter_mut().filter(|(page, _)| page.host == *host);
        pages.find_map(|(page, of)| {
            let (_, offer) = of.asked.take_if(|(asked, _)| *asked == request)?;
            Some((page.clone(), of, offer))
        })
    }

    /// What `combine.refresh()` asks the page's host for: only a page with the newest result has
    /// something to refresh, once at a time. The host runs the loader only when it is due.
    pub fn refresh(&self, page: &PageRef) -> Option<Refresh> {
        let of = self.pages.get(page)?;
        let waits = |(_, until): &(RequestId, Instant)| *until > Instant::now();
        let free = !of.refreshing.as_ref().is_some_and(waits);
        let offer = of.current().filter(|_| free)?;
        Some(Refresh {
            session: offer.of.session,
            result: offer.of.result,
            target: offer.target,
        })
    }

    pub fn refreshing(&mut self, page: &PageRef, request: RequestId) {
        if let Some(of) = self.pages.get_mut(page) {
            of.refreshing = Some((request, Instant::now() + REFRESH_WITHIN));
        }
    }

    /// The host took a run in, or had none to make.
    pub fn refreshed(&mut self, host: &HostId, request: RequestId) -> Option<PageRef> {
        let mut pages = self.pages.iter_mut().filter(|(page, _)| page.host == *host);
        pages.find_map(|(page, of)| {
            // A late answer is of an earlier one, and ends no wait but its own.
            of.refreshing.take_if(|(asked, _)| *asked == request)?;
            Some(page.clone())
        })
    }

    /// What the page is to be told, if that isn't what it was told last.
    pub fn news(&mut self, page: &PageRef) -> Option<News> {
        let of = self.pages.get_mut(page).filter(|of| of.open)?;
        let face = of.face();
        let same = |(told, _): &(Face, News)| *told == face;
        if of.pulls() || of.told.as_ref().is_some_and(same) {
            return None;
        }
        self.last += 1;
        let news = of.text(self.last);
        of.told = Some((face, news));
        of.told.as_ref().map(|(_, news)| news.clone())
    }

    /// What a page that starts is told first. Nothing while something newer is on its way, which it
    /// is told then: what there is is of before.
    pub fn now(&mut self, page: &PageRef) -> Option<News> {
        if let Some(of) = self.pages.get_mut(page).filter(|of| of.pulls()) {
            of.told = None;
            return None;
        }
        let last = |of: &PageResult| of.told.as_ref().map(|(_, news)| news.clone());
        self.news(page).or_else(|| last(self.pages.get(page)?))
    }
}

impl PageResult {
    fn listed(&mut self, session: u64, watch: u64, panel: &PanelSummary) {
        self.first = panel.state == PanelState::Fetching;
        let error = panel.error.as_ref();
        self.standing = Standing {
            stale: true,
            trouble: error.map(|error| Trouble::new(&error.code, &*error.message)),
        };
        (self.offer, self.failed) = (None, None);
        let Some(plugin) = &panel.plugin else {
            return;
        };
        let page = panel.page.as_ref();
        let Some(record) = page.and_then(|page| {
            Some(Record {
                key: page.key.clone()?,
                edition: Some(page.plugin.as_ref()?.edition.clone()),
            })
        }) else {
            return;
        };
        let standing = std::mem::take(&mut self.standing);
        self.is_of(&record);
        self.standing = standing;
        self.offer = plugin.announcement.as_ref().map(|now| {
            self.standing.stale = now.mark != ResultMark::Current;
            Offer {
                of: ResultOf {
                    session,
                    revision: panel.revision,
                    record,
                    result: now.result_id,
                },
                watch,
                target: now.target_generation,
                at: now.as_of_ms,
            }
        });
    }
}

/// The one value of a page's result.
fn value(result: &PanelResult) -> Option<Box<RawValue>> {
    #[derive(Deserialize)]
    struct Envelope<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        #[serde(borrow)]
        records: [&'a RawValue; 1],
    }
    let envelope: Envelope = serde_json::from_str(result.result.as_str()).ok()?;
    let [value] = envelope.records;
    (envelope.kind == "combine/page@1").then(|| value.to_owned())
}

#[cfg(test)]
pub mod tests {
    use std::time::Duration;

    use combine_protocol::{
        ErrorCode, PanelError, PanelRefresh, RefreshKind, ResultAnnouncement, ResultDescriptor,
        ResultJson,
    };
    use serde_json::{json, Value};

    use super::super::console::ConsoleLine;
    use super::super::engine::{ViewEvent, ViewId};
    use super::super::sdk::{Act, Feed};
    use super::super::service::{FromHost, PageState};
    use super::super::testing::{page, version, Call, Rig};
    use super::*;

    /// Shows a plugin's page `p`, whose panel has no result yet.
    fn shown() -> (Rig, ViewId) {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        (rig, view)
    }

    /// The page asks for newer data without the user.
    fn by_itself() -> ViewEvent {
        ViewEvent::Acts {
            act: Act::Refresh,
            document: 0,
            watch: 0,
            gesture: None,
        }
    }

    pub fn offer(result: u64) -> ResultAnnouncement {
        ResultAnnouncement {
            result_id: result,
            generation: result,
            target_generation: Some(result),
            descriptor_hash: String::new(),
            record_type: "combine/page@1".to_owned(),
            bytes: 9,
            records: 1,
            errors: 0,
            records_capped: false,
            as_of_ms: 1_000 + result,
            finished_ms: 1_000 + result,
            mark: ResultMark::Current,
            fresh_publication: true,
            later_pages: Vec::new(),
            subject: None,
            changes: None,
        }
    }

    fn error(code: &str, message: &str) -> PanelError {
        PanelError {
            code: code.to_owned(),
            message: message.to_owned(),
            line: None,
            column: None,
            snippet: None,
        }
    }

    /// Lists the page with what its panel has now.
    pub fn list(rig: &Rig, now: Option<ResultAnnouncement>, change: impl Fn(&mut PanelSummary)) {
        let version = version("one", &[]);
        rig.list_with(&[("p", &version, &[], "key")], |panel| {
            panel.plugin.as_mut().unwrap().announcement = now.clone();
            change(panel);
        });
    }

    pub fn give(rig: &Rig, now: ResultAnnouncement) {
        list(rig, Some(now), |_| {});
    }

    /// The same as the answer to this watch of the space.
    fn watched(rig: &Rig, request: u64, now: ResultAnnouncement) {
        rig.answers_watch.set(Some(RequestId(request)));
        give(rig, now);
        rig.answers_watch.set(None);
    }

    pub fn failed(panel: &mut PanelSummary) {
        panel.state = PanelState::Failed;
        panel.error = Some(error("exec", "not logged in"));
    }

    pub fn pulled(rig: &Rig) -> (RequestId, Pull) {
        let pull = rig.pulls.recv_timeout(Duration::from_secs(10));
        pull.expect("a result is asked for")
    }

    pub fn result(request: RequestId, of: u64, json: &str) -> FromHost {
        FromHost::Result(Box::new(PanelResult {
            request,
            space: page("p").space,
            panel: "p".to_owned(),
            result_id: of,
            descriptor_hash: String::new(),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/page@1".to_owned(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new(json.to_owned()).expect("JSON"),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        }))
    }

    pub fn page_json(value: &str) -> String {
        format!(r#"{{"type":"combine/page@1","records":[{value}],"as_of":"x","errors":[]}}"#)
    }

    /// Answers the request for the result `of` with this value.
    pub fn answer(rig: &Rig, of: u64, value: &str) {
        let (request, pull) = pulled(rig);
        assert_eq!(pull.result, of);
        rig.say(result(request, of, &page_json(value)));
    }

    fn said(value: &Value, at: Option<u64>, stale: bool, error: Value) -> Value {
        json!({"value": value, "at": at, "stale": stale, "error": error})
    }

    fn read((number, text): News) -> (u64, Value) {
        let mut told: Value = serde_json::from_str(&text).unwrap();
        let of = told.as_object_mut().unwrap().remove("number");
        assert_eq!(of, Some(json!(number)));
        (number, told)
    }

    fn told(rig: &Rig) -> (ViewId, News) {
        let told = rig.news.recv_timeout(Duration::from_secs(10));
        told.expect("the page is told")
    }

    /// What the page is told next, with a number above `last`.
    fn news(rig: &Rig, view: ViewId, last: &mut u64) -> Value {
        let (to, news) = told(rig);
        let (number, told) = read(news);
        assert!(to == view && number > *last);
        *last = number;
        told
    }

    /// Whether nothing was asked for and nothing told, once all that was said is through.
    fn quiet(rig: &Rig) -> bool {
        settled(rig);
        rig.news.try_recv().is_err() && rig.pulls.try_recv().is_err()
    }

    /// Waits until the service has done all before this.
    fn settled(rig: &Rig) {
        assert!(rig.service.clear(page("never-there")).is_ok());
    }

    #[test]
    fn a_value_reaches_the_page_as_it_is() {
        let (rig, view) = shown();
        let mut last = 0;
        let long = json!("ü".repeat(400_000)).to_string();
        let values = [
            r#"{"b":1,"a":[1.50,null]}"#,
            "[]",
            r#""text""#,
            "null",
            "12345678901234567890",
            &long,
        ];
        for (at, value) in (1..).zip(values) {
            give(&rig, offer(at));
            let (request, pull) = pulled(&rig);
            assert_eq!((pull.session, pull.result), (1, at));
            rig.say(result(request, at, &page_json(value)));
            let (to, (number, text)) = told(&rig);
            assert!(to == view && number > last);
            last = number;
            assert!(text.contains(&format!(r#""value":{value},"at":{}"#, 1_000 + at)));
        }
    }

    #[test]
    fn what_is_no_page_value_leaves_the_page_its_own() {
        let (rig, view) = shown();
        let mut last = 0;
        give(&rig, offer(1));
        answer(&rig, 1, "[1]");
        let has = said(&json!([1]), Some(1_001), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), has);
        // The daemon lets none of these through. It says so, and the result stays.
        for text in [
            "two records",
            "a bare array",
            "the result is over 983040 bytes",
        ] {
            let old = ResultAnnouncement {
                mark: ResultMark::Failed,
                ..offer(1)
            };
            list(&rig, Some(old), |panel| {
                panel.state = PanelState::Failed;
                panel.error = Some(error("invalid_output", text));
            });
            let why = json!({"code": "invalid_output", "message": text});
            let kept = said(&json!([1]), Some(1_001), true, why);
            assert_eq!(news(&rig, view, &mut last), kept);
            assert!(quiet(&rig));
        }
        // Nor does the app, should one come.
        for (at, json) in (2..).zip([
            r#"{"type":"combine/page@1","records":[1,2]}"#,
            r#"{"type":"combine/page@1","records":[]}"#,
            r#"{"type":"combine/table@1","records":[{}]}"#,
            "[[1]]",
        ]) {
            give(&rig, offer(at));
            let (request, _) = pulled(&rig);
            rig.say(result(request, at, json));
            let told = news_or_same(&rig, view, &mut last, at == 2);
            if let Some(told) = told {
                assert_eq!(
                    (&told["value"], &told["stale"]),
                    (&json!([1]), &json!(true))
                );
                assert_eq!(told["error"]["code"], "failed");
            }
        }
    }

    /// What the page is told, or that it is nothing new.
    fn news_or_same(rig: &Rig, view: ViewId, last: &mut u64, told: bool) -> Option<Value> {
        if told {
            return Some(news(rig, view, last));
        }
        assert!(quiet(rig));
        None
    }

    #[test]
    fn each_outcome_reaches_the_page() {
        let (rig, view) = shown();
        let mut last = 0;
        let why = json!({"code": "exec", "message": "not logged in"});
        // The first run fails, and nothing is there yet.
        list(&rig, None, failed);
        let none = said(&json!(null), None, false, why.clone());
        assert_eq!(news(&rig, view, &mut last), none);
        give(&rig, offer(1));
        answer(&rig, 1, "1");
        let one = said(&json!(1), Some(1_001), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), one);
        // A later one fails.
        let old = ResultAnnouncement {
            mark: ResultMark::Failed,
            ..offer(1)
        };
        list(&rig, Some(old.clone()), failed);
        let kept = said(&json!(1), Some(1_001), true, why);
        assert_eq!(news(&rig, view, &mut last), kept);
        // A source isn't approved.
        list(&rig, Some(old), |panel| {
            panel.state = PanelState::Failed;
            panel.error = Some(error("not_approved", "gh isn't approved"));
        });
        let source = json!({"code": "not_approved", "message": "gh isn't approved"});
        let kept = said(&json!(1), Some(1_001), true, source);
        assert_eq!(news(&rig, view, &mut last), kept);
        // Nobody can tell of the page: it keeps what it has, and hears why.
        rig.unsettled("e1");
        assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
        let told = news(&rig, view, &mut last);
        assert_eq!((&told["value"], &told["stale"]), (&json!(1), &json!(true)));
        assert_eq!(told["error"]["code"], "unsettled");
        // It works again, with the very result it had: nothing is fetched for that.
        give(&rig, offer(1));
        assert_eq!(news(&rig, view, &mut last), one);
        // The result couldn't be had, and with the next list it can.
        give(&rig, offer(2));
        let (request, _) = pulled(&rig);
        rig.say(FromHost::Error {
            request,
            code: ErrorCode::ResultGone,
            message: "it is gone".to_owned(),
        });
        let gone = json!({"code": "failed", "message": "it is gone"});
        let kept = said(&json!(1), Some(1_001), true, gone);
        assert_eq!(news(&rig, view, &mut last), kept);
        assert!(quiet(&rig));
        give(&rig, offer(2));
        answer(&rig, 2, "2");
        let two = said(&json!(2), Some(1_002), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), two);
    }

    #[test]
    fn a_page_starts_with_the_newest() {
        let mut rig = Rig::new();
        rig.edition = Some("e1".to_owned());
        let version = version("one", &[]);
        rig.connect(1);
        give(&rig, offer(1));
        // It isn't open, so nothing is fetched for it.
        assert!(quiet(&rig));
        rig.open("p", 1);
        assert!(matches!(rig.state(), PageState::Loading { .. }));
        // Results change while its files come.
        let (request, _) = pulled(&rig);
        give(&rig, offer(2));
        give(&rig, offer(3));
        rig.say(result(request, 1, &page_json("1")));
        answer(&rig, 3, "3");
        rig.answer_list(&version, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        let (view, content) = rig.opened();
        assert_eq!(content.feed, Feed::Panel);
        let (mut last, told) = read(content.news);
        assert_eq!(told, said(&json!(3), Some(1_003), false, json!(null)));
        rig.view(view, ViewEvent::Loaded);
        assert!(matches!(rig.state(), PageState::Loaded { .. }));
        assert!(quiet(&rig));
        // Reload: the newest again, with nothing asked for.
        give(&rig, offer(4));
        answer(&rig, 4, "4");
        let four = said(&json!(4), Some(1_004), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), four);
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        let (view, content) = rig.opened();
        assert_eq!(read(content.news).1, four);
        assert!(matches!(rig.state(), PageState::Loading { .. }));
        // One that starts while a newer one is on its way waits for that, and never draws the old.
        rig.view(view, ViewEvent::Loaded);
        assert!(matches!(rig.state(), PageState::Loaded { .. }));
        give(&rig, offer(6));
        let (request, _) = pulled(&rig);
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        let (view, content) = rig.opened();
        assert_eq!(content.news.0, 0);
        assert!(matches!(rig.state(), PageState::Loading { .. }));
        assert!(quiet(&rig));
        // It is taken back, so what there was is the newest after all.
        give(&rig, offer(4));
        assert_eq!(news(&rig, view, &mut last), four);
        rig.say(result(request, 6, &page_json("6")));
        assert!(quiet(&rig));
        // Unloaded while hidden, and shown again: what is there now is fetched, and no run asked for.
        rig.service.drop_page(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        give(&rig, offer(5));
        assert!(quiet(&rig));
        rig.open("p", 2);
        answer(&rig, 5, "5");
        assert!(matches!(rig.state(), PageState::Loading { .. }));
        rig.answer_list(&version, &[], &[("index.html", "one")]);
        let (_, content) = rig.opened();
        assert_eq!(read(content.news).1["value"], json!(5));
        assert!(rig.refreshes.try_recv().is_err());
    }

    #[test]
    fn a_result_that_was_overtaken_seeds_no_page() {
        let mut rig = Rig::new();
        rig.edition = Some("e1".to_owned());
        let version = version("one", &[]);
        rig.connect(1);
        give(&rig, offer(1));
        rig.open("p", 1);
        answer(&rig, 1, "1");
        // The files are there before the newer result is.
        give(&rig, offer(2));
        let (request, _) = pulled(&rig);
        rig.answer_list(&version, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        let (view, content) = rig.opened();
        assert_eq!(content.news.0, 0);
        assert!(quiet(&rig));
        rig.say(result(request, 2, &page_json("2")));
        let two = said(&json!(2), Some(1_002), false, json!(null));
        assert_eq!(news(&rig, view, &mut 0), two);
    }

    #[test]
    fn a_result_from_while_the_page_starts_reaches_it() {
        let mut rig = Rig::new();
        rig.edition = Some("e1".to_owned());
        let version = version("one", &[]);
        rig.connect(1);
        give(&rig, offer(1));
        rig.open("p", 1);
        answer(&rig, 1, "1");
        rig.answer_list(&version, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        let (view, content) = rig.opened();
        let (mut last, told) = read(content.news);
        assert_eq!(told["value"], json!(1));
        // Its document isn't there yet. It may get the older one first, and the newer after it.
        give(&rig, offer(2));
        answer(&rig, 2, "2");
        let two = said(&json!(2), Some(1_002), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), two);
        rig.view(view, ViewEvent::Loaded);
        assert!(quiet(&rig));
    }

    #[test]
    fn a_page_of_the_project_has_no_data() {
        let mut rig = Rig::new();
        rig.shown("one", &[]);
        assert!(quiet(&rig));
        rig.service.reload(page("p"), 1);
        assert!(matches!(rig.call(), Call::Close(_)));
        let (_, content) = rig.opened();
        assert_eq!((content.feed, content.news.0), (Feed::None, 0));
    }

    #[test]
    fn a_changed_mark_is_delivered() {
        let (rig, view) = shown();
        let mut last = 0;
        give(&rig, offer(1));
        answer(&rig, 1, "1");
        let current = said(&json!(1), Some(1_001), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), current);
        // The same again is no news.
        give(&rig, offer(1));
        assert!(quiet(&rig));
        let stale = ResultAnnouncement {
            mark: ResultMark::Stale,
            target_generation: Some(2),
            ..offer(1)
        };
        give(&rig, stale);
        let old = said(&json!(1), Some(1_001), true, json!(null));
        assert_eq!(news(&rig, view, &mut last), old);
        give(&rig, offer(1));
        assert_eq!(news(&rig, view, &mut last), current);
        // The host goes, and is back with other numbers.
        rig.disconnect();
        let told = news(&rig, view, &mut last);
        assert_eq!((&told["value"], &told["stale"]), (&json!(1), &json!(true)));
        assert_eq!(told["error"]["code"], "offline");
        rig.connect(2);
        give(&rig, offer(1));
        let (request, pull) = pulled(&rig);
        assert_eq!((pull.session, pull.result), (2, 1));
        rig.say(result(request, 1, &page_json("9")));
        let nine = said(&json!(9), Some(1_001), false, json!(null));
        assert_eq!(news(&rig, view, &mut last), nine);
        assert!(quiet(&rig));
    }

    #[test]
    fn an_answer_counts_for_what_was_asked() {
        // What happens while the host answers, and what is asked for then.
        type Meanwhile = (&'static str, fn(&Rig));
        let cases: [Meanwhile; 9] = [
            ("a reconnect", |rig| {
                rig.disconnect();
                rig.connect(2);
                give(rig, offer(1));
            }),
            ("another watch", |rig| {
                let other = Panels {
                    request: None,
                    space: "/other".to_owned(),
                    panels: Vec::new(),
                    closed: Vec::new(),
                    skipped: Vec::new(),
                    error: None,
                };
                rig.say(FromHost::Panels(other));
                give(rig, offer(1));
            }),
            ("the same space watched again", |rig| {
                watched(rig, 77, offer(1));
            }),
            ("a watch that ended", |rig| {
                rig.service.unwatched(page("p").host, RequestId(78));
                // What was on its way then is no offer, nor is the answer to a watch before.
                give(rig, offer(1));
                watched(rig, 77, offer(1));
                give(rig, offer(1));
                settled(rig);
                assert!(rig.pulls.try_recv().is_err());
            }),
            ("other parameters", |rig| {
                list(rig, Some(offer(1)), |panel| panel.revision += 1);
            }),
            ("another selection", |rig| {
                let other = ResultAnnouncement {
                    target_generation: Some(9),
                    ..offer(1)
                };
                give(rig, other);
            }),
            ("a newer result", |rig| give(rig, offer(2))),
            ("a daemon that counts from 1", |rig| {
                rig.disconnect();
                rig.connect(3);
                give(rig, offer(1));
            }),
            ("an older number", |rig| {
                give(rig, offer(0));
            }),
        ];
        for (what, meanwhile) in cases {
            let (rig, view) = shown();
            give(&rig, offer(1));
            let (first, asked) = pulled(&rig);
            meanwhile(&rig);
            // Over the connection it was asked through.
            rig.say_over(asked.session, result(first, 1, &page_json(r#""old""#)));
            if what == "a watch that ended" {
                assert!(quiet(&rig), "{what}");
                watched(&rig, 78, offer(1));
            }
            let (request, again) = pulled(&rig);
            assert_ne!(request, first, "{what}");
            rig.say(result(request, again.result, &page_json(r#""new""#)));
            loop {
                let (to, news) = told(&rig);
                let told = read(news).1;
                assert_eq!(to, view);
                assert_ne!(told["value"], json!("old"), "{what}");
                if told["value"] == json!("new") {
                    break;
                }
            }
            assert!(quiet(&rig), "{what}");
        }
    }

    #[test]
    fn an_update_ends_what_was_asked_for_the_page_before() {
        let (mut rig, view) = shown();
        let mut last = 0;
        give(&rig, offer(1));
        answer(&rig, 1, "1");
        news(&rig, view, &mut last);
        give(&rig, offer(2));
        let (request, _) = pulled(&rig);
        // Installed again, with the same files.
        rig.edition = Some("e2".to_owned());
        rig.changed("p", Some(&version("one", &[])), true);
        assert_eq!(rig.call(), Call::Close(view));
        rig.say(result(request, 2, &page_json("2")));
        rig.answer_list(&version("one", &[]), &[], &[("index.html", "one")]);
        let (view, content) = rig.opened();
        let none = said(&json!(null), None, false, json!(null));
        assert_eq!(read(content.news).1, none);
        // Its first run gives a result with a number of its own.
        give(&rig, offer(2));
        answer(&rig, 2, "3");
        assert_eq!(news(&rig, view, &mut last)["value"], json!(3));
    }

    #[test]
    fn a_timer_refreshes_only_what_is_due() {
        let (rig, view) = shown();
        let mut last = 0;
        let refresh = || {
            // What a page says keeps its order.
            rig.view(view, by_itself());
            rig.view(view, ViewEvent::Console(ConsoleLine::refused("done")));
            while !matches!(rig.state(), PageState::Console { .. }) {}
            rig.refreshes.try_recv().ok()
        };
        // Nothing to refresh yet: the tile has Retry for that.
        assert_eq!(refresh(), None);
        list(&rig, None, failed);
        news(&rig, view, &mut last);
        assert_eq!(refresh(), None);
        let interval = |panel: &mut PanelSummary| {
            let refresh = Some(PanelRefresh {
                policy: RefreshKind::Interval,
                interval_secs: Some(60),
            });
            panel.plugin.as_mut().unwrap().refresh = refresh;
        };
        list(&rig, Some(offer(3)), interval);
        // It has none until the answer is there.
        assert_eq!(refresh(), None);
        answer(&rig, 3, "3");
        news(&rig, view, &mut last);
        // The host decides whether it is due, by the result that the page has.
        let (request, asked) = refresh().expect("a run is asked for");
        let three = Refresh {
            session: 1,
            result: 3,
            target: Some(3),
        };
        assert_eq!(asked, three);
        // One at a time, however often the page asks.
        assert_eq!(refresh(), None);
        rig.say(FromHost::Decided(request));
        let (request, _) = refresh().expect("it was answered");
        rig.say(FromHost::Error {
            request,
            code: ErrorCode::InvalidRequest,
            message: "not now".to_owned(),
        });
        let (lost, _) = refresh().expect("a refusal is an answer too");
        // The host dropped that one without a word. The page may ask again after a while, and an
        // answer that comes then is none to what it asked since.
        assert_eq!(refresh(), None);
        std::thread::sleep(REFRESH_WITHIN + Duration::from_millis(50));
        assert!(refresh().is_some(), "it was waited for long enough");
        rig.say(FromHost::Decided(lost));
        assert_eq!(refresh(), None);
        assert!(quiet(&rig), "the page hears nothing of it");
        // A newer one is on its way, and then the connection ends.
        give(&rig, offer(4));
        assert_eq!(refresh(), None);
        rig.disconnect();
        assert_eq!(refresh(), None);
    }
}
