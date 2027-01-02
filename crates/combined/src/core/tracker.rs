//! The Tracker's items: what agents and the user may do to them, the limits and the file's form.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::panel_file::followed_path;
use super::panel_store::{IdSource, PanelApiError};
use super::panels::panel_folder_refusal;
use super::questions::question_title;
use super::threads::{unparsed, Versioned};
use crate::core::{valid_idempotency_key, valid_url, IDEMPOTENCY_KEY_MAX_BYTES};
use crate::model::{
    is_bidi, Delivery, DoneBy, FollowedPathRefusal, ItemDone, ItemLink, ItemStatus, SpaceId,
    Thread, ThreadAgent, ThreadMessage, TrackerItem,
};

pub const ITEM_TITLE_MAX_BYTES: usize = 200;
pub const ITEM_DETAIL_MAX_BYTES: usize = 2_000;
pub const ITEM_LINKS_MAX: usize = 5;
pub const ITEM_LINK_MAX_BYTES: usize = 2_048;
pub const OPEN_ITEMS_SPACE_MAX: usize = 50;
pub const OPEN_ITEMS_HOST_MAX: usize = 150;
pub const DONE_ITEMS_MAX: usize = 50;
pub const DONE_ITEM_MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// All items, encoded. The list is sent whole in a frame of 1 MiB; the rest is for what is
/// computed for each item and for a Start that waits.
pub const TRACKER_MAX_BYTES: usize = 800 * 1024;
const VERSION: u32 = 1;
const START_THREAD: &str = ".item/";
const ANSWER_THREAD: &str = ".answer/";
/// The most of each answer's text, tried in turn while the list doesn't fit a frame.
pub const ANSWER_CUTS: [usize; 6] = [4_096, 2_048, 1_024, 512, 256, 128];

/// The items of every space of the host. A refused call changes no item, except that done ones
/// past their time are dropped by any call.
#[derive(Debug, Default)]
pub struct Tracker {
    items: Vec<TrackerItem>,
    revision: u64,
}

/// What an agent gives of an item. `None` leaves a field as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemFields {
    pub title: Option<String>,
    pub status: Option<ItemStatus>,
    /// `Some(None)` clears it.
    pub detail: Option<Option<String>>,
    /// A panel's title is looked up, whatever it is here.
    pub links: Option<Vec<ItemLink>>,
}

/// What an agent asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerCall {
    Add {
        key: Option<String>,
        fields: ItemFields,
    },
    Update {
        id: u64,
        fields: ItemFields,
    },
    Remove {
        id: u64,
    },
}

/// An item as an agent of its space is told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentItem {
    pub item: TrackerItem,
    /// Whether the caller is its owner, the agent a Start goes to.
    pub mine: bool,
}

/// Who calls, from where and when.
#[derive(Clone, Copy)]
pub struct ItemCall<'a> {
    pub space: &'a SpaceId,
    /// The calling agent, only when its connection proves the terminal.
    pub caller: Option<&'a ThreadAgent>,
    /// Whether an item's owner is still in the space, in the same program.
    pub owner_here: &'a dyn Fn(&ThreadAgent) -> bool,
    /// Whether the user's answer to what an item asks now was handed over, so that its owner may
    /// have read it.
    pub heard: &'a dyn Fn(&TrackerItem) -> bool,
    /// The title of a panel the space has, or why a link can't lead to it.
    pub panel: &'a dyn Fn(&str) -> Result<Option<String>, PanelApiError>,
    pub now_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerRefusal {
    /// A field breaks a rule: the rule's words, with nothing of the field.
    Invalid(String),
    /// A link names a panel the space doesn't have, or not yet.
    Panel(PanelApiError),
    /// No such item in the space, also when another space has it.
    UnknownItem(u64),
    /// An agent changed or removed a finished item.
    ItemDone(u64),
    SpaceFull,
    HostFull,
    TooLarge,
}

impl fmt::Display for TrackerRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackerRefusal::Invalid(why) => f.write_str(why),
            TrackerRefusal::Panel(why) => why.fmt(f),
            TrackerRefusal::UnknownItem(id) => write!(f, "this space has no item {id}"),
            TrackerRefusal::ItemDone(id) => write!(f, "item {id} is done"),
            TrackerRefusal::SpaceFull => write!(
                f,
                "This space already has {OPEN_ITEMS_SPACE_MAX} open items; finish or remove some first"
            ),
            TrackerRefusal::HostFull => write!(
                f,
                "This host already has {OPEN_ITEMS_HOST_MAX} open items; finish or remove some first"
            ),
            TrackerRefusal::TooLarge => f.write_str(
                "The tracker has no room for this much text; shorten it, or finish or remove some items first",
            ),
        }
    }
}

impl std::error::Error for TrackerRefusal {}

impl Tracker {
    /// The tracker with the items of the file.
    pub fn new(items: Vec<TrackerItem>, now_ms: u64) -> Tracker {
        let mut tracker = Tracker {
            revision: u64::from(!items.is_empty()),
            items,
        };
        drop_done(&mut tracker.items, now_ms, None);
        tracker
    }

    /// In the order they were added.
    pub fn items(&self) -> &[TrackerItem] {
        &self.items
    }

    /// Goes up with every change a client must see. 0 for a tracker that started empty and never
    /// had an item.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Gives a number to each time an item waits for the user that has none yet.
    pub fn name_waits(&mut self, ids: &mut dyn IdSource) {
        let unnamed = |item: &&mut TrackerItem| {
            item.status == ItemStatus::WaitingOnOperator && item.wait.is_none()
        };
        for item in self.items.iter_mut().filter(unnamed) {
            item.wait = Some(ids.take_id());
        }
    }

    /// Something about the items that isn't kept here changed, which clients must see too.
    pub fn raise(&mut self) {
        self.revision += 1;
    }

    /// Adds an item. With the key of an open one it updates that, and with the key of a done one
    /// it answers that as it is, so that what the user finished doesn't come back.
    pub fn add(
        &mut self,
        call: ItemCall<'_>,
        ids: &mut dyn IdSource,
        key: Option<String>,
        fields: ItemFields,
    ) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(call.now_ms);
        let mut fields = checked(call.space, fields)?;
        let (Some(title), Some(status)) = (&fields.title, fields.status) else {
            return Err(invalid("a new item needs a title and a status"));
        };
        if status == ItemStatus::Done {
            return Err(invalid("an item can't be added as done"));
        }
        if let Some(key) = &key {
            if !valid_idempotency_key(key) {
                return Err(invalid(format!(
                    "key must be 1 to {IDEMPOTENCY_KEY_MAX_BYTES} bytes with no control character"
                )));
            }
            let same =
                |item: &&TrackerItem| item.space == *call.space && item.key == Some(key.clone());
            match self.items.iter().find(same) {
                Some(item) if item.status == ItemStatus::Done => return Ok(item.clone()),
                Some(item) => return self.change(call, item.id, fields),
                None => {}
            }
        }
        look_up_panels(call, &mut fields.links)?;
        self.room_for_one(call.space)?;
        let mut item = TrackerItem {
            // As long as any, for what is measured before it gets its own.
            id: u64::MAX,
            space: call.space.clone(),
            title: title.clone(),
            status,
            detail: fields.detail.flatten(),
            links: fields.links.unwrap_or_default(),
            key,
            owner: call.caller.cloned(),
            written_ms: call.now_ms,
            checked_ms: call.now_ms,
            status_ms: call.now_ms,
            wait: None,
            postponed_until_ms: None,
            done: None,
        };
        let mut items = self.items.clone();
        items.push(item.clone());
        make_room(&mut items, None)?;
        item.id = ids.take_id();
        if let Some(last) = items.last_mut() {
            last.id = item.id;
        }
        self.replace(items);
        Ok(item)
    }

    /// Changes the given fields. With none it says that the item is still right.
    pub fn update(
        &mut self,
        call: ItemCall<'_>,
        id: u64,
        fields: ItemFields,
    ) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(call.now_ms);
        let fields = checked(call.space, fields)?;
        self.change(call, id, fields)
    }

    fn change(
        &mut self,
        call: ItemCall<'_>,
        id: u64,
        mut fields: ItemFields,
    ) -> Result<TrackerItem, TrackerRefusal> {
        let at = self.open_in(call.space, id);
        let at = match at {
            Err(TrackerRefusal::ItemDone(_)) if fields.status == Some(ItemStatus::Done) => {
                return self.find(id).map(|at| self.items[at].clone());
            }
            at => at?,
        };
        look_up_panels(call, &mut fields.links)?;
        let before = &self.items[at];
        let mut item = before.clone();
        if let Some(title) = fields.title {
            item.title = title;
        }
        if let Some(detail) = fields.detail {
            item.detail = detail;
        }
        if let Some(links) = fields.links {
            item.links = links;
        }
        let grew = text_len(&item) > text_len(before);
        if let Some(status) = fields.status {
            // It asks again although it was answered: it needs something else.
            if status == ItemStatus::WaitingOnOperator && (call.heard)(before) {
                item.wait = None;
            }
            set_status(&mut item, status, DoneBy::Agent, call.now_ms);
        }
        if item != *before {
            item.written_ms = call.now_ms;
        }
        if let Some(caller) = call.caller {
            let kept = item.owner.as_ref().is_some_and(call.owner_here);
            if !kept && item.owner.as_ref() != Some(caller) {
                item.owner = Some(caller.clone());
                item.wait = None;
            }
        }
        tell_apart(&mut item, before);
        item.checked_ms = call.now_ms;
        let mut items = self.items.clone();
        items[at] = item.clone();
        drop_done(&mut items, call.now_ms, Some(id));
        if grew {
            make_room(&mut items, Some(id))?;
        }
        self.replace(items);
        Ok(item)
    }

    /// Takes an open item off the list.
    pub fn remove(&mut self, call: ItemCall<'_>, id: u64) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(call.now_ms);
        let at = self.open_in(call.space, id)?;
        self.revision += 1;
        Ok(self.items.remove(at))
    }

    /// The items of the caller's space in the order the app lists them: by status, the longest in
    /// its status first, and the done ones last.
    pub fn list(&mut self, call: ItemCall<'_>) -> Vec<TrackerItem> {
        self.expire(call.now_ms);
        let of_space = self.items.iter().filter(|item| item.space == *call.space);
        let mut items: Vec<TrackerItem> = of_space.cloned().collect();
        items.sort_by_key(|item| (place(item.status), item.status_ms, item.id));
        items
    }

    /// The user is done with an item. A finished one is answered as it is.
    pub fn finish(&mut self, id: u64, now_ms: u64) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(now_ms);
        let at = self.find(id)?;
        let mut item = self.items[at].clone();
        set_status(&mut item, ItemStatus::Done, DoneBy::User, now_ms);
        tell_apart(&mut item, &self.items[at]);
        let mut items = self.items.clone();
        items[at] = item.clone();
        drop_done(&mut items, now_ms, Some(id));
        self.replace(items);
        Ok(item)
    }

    /// The user takes a finished item back, with the status it had. An open one is answered as
    /// it is.
    pub fn reopen(&mut self, id: u64, now_ms: u64) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(now_ms);
        let at = self.find(id)?;
        if let Some(done) = self.items[at].done {
            self.room_for_one(&self.items[at].space)?;
            let mut items = self.items.clone();
            set_status(&mut items[at], done.before, DoneBy::User, now_ms);
            tell_apart(&mut items[at], &self.items[at]);
            self.replace(items);
        }
        Ok(self.items[at].clone())
    }

    /// The user puts an open item off. Its status, age and place stay.
    pub fn postpone(
        &mut self,
        id: u64,
        until_ms: u64,
        now_ms: u64,
    ) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(now_ms);
        let at = self.find(id)?;
        if self.items[at].status == ItemStatus::Done {
            return Err(TrackerRefusal::ItemDone(id));
        }
        let mut items = self.items.clone();
        items[at].postponed_until_ms = Some(until_ms);
        tell_apart(&mut items[at], &self.items[at]);
        self.replace(items);
        Ok(self.items[at].clone())
    }

    /// Ends a postponement. An item without one is answered as it is.
    pub fn bring_back(&mut self, id: u64, now_ms: u64) -> Result<TrackerItem, TrackerRefusal> {
        self.expire(now_ms);
        let at = self.find(id)?;
        let mut items = self.items.clone();
        items[at].postponed_until_ms = None;
        tell_apart(&mut items[at], &self.items[at]);
        self.replace(items);
        Ok(self.items[at].clone())
    }

    /// The owner was told the user's answer to what the item asked at `wait`. If that is what it
    /// still waits for, it waits no longer.
    pub fn answered(&mut self, id: u64, wait: u64, now_ms: u64) {
        let waits = |item: &&mut TrackerItem| {
            item.id == id && item.status == ItemStatus::WaitingOnOperator && item.wait == Some(wait)
        };
        if let Some(item) = self.items.iter_mut().find(waits) {
            let before = item.clone();
            set_status(item, ItemStatus::InProgress, DoneBy::User, now_ms);
            tell_apart(item, &before);
            self.revision += 1;
        }
    }

    fn find(&self, id: u64) -> Result<usize, TrackerRefusal> {
        self.items
            .iter()
            .position(|item| item.id == id)
            .ok_or(TrackerRefusal::UnknownItem(id))
    }

    /// Where the space's open item is.
    fn open_in(&self, space: &SpaceId, id: u64) -> Result<usize, TrackerRefusal> {
        let at = self.find(id)?;
        let item = &self.items[at];
        if item.space != *space {
            return Err(TrackerRefusal::UnknownItem(id));
        }
        if item.status == ItemStatus::Done {
            return Err(TrackerRefusal::ItemDone(id));
        }
        Ok(at)
    }

    fn room_for_one(&self, space: &SpaceId) -> Result<(), TrackerRefusal> {
        let open = || self.items.iter().filter(|item| item.done.is_none());
        if open().filter(|item| item.space == *space).count() >= OPEN_ITEMS_SPACE_MAX {
            return Err(TrackerRefusal::SpaceFull);
        }
        if open().count() >= OPEN_ITEMS_HOST_MAX {
            return Err(TrackerRefusal::HostFull);
        }
        Ok(())
    }

    fn expire(&mut self, now_ms: u64) {
        let before = self.items.len();
        drop_done(&mut self.items, now_ms, None);
        self.revision += u64::from(self.items.len() != before);
    }

    fn replace(&mut self, items: Vec<TrackerItem>) {
        if items != self.items {
            self.items = items;
            self.revision += 1;
        }
    }
}

/// What a Start types, all of it: nothing an agent wrote.
pub fn start_text(item: u64) -> String {
    format!(
        "start item {item} (the user pressed Start in the Combine Tracker: read it with \
         tracker_list, then keep its status right with tracker_update)"
    )
}

/// What the user sends an item's owner. Each is a request thread of its own, kept under a panel ID
/// that says which it is: no panel's ID starts with a dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemThread {
    Start(u64),
    Answer(u64),
}

impl ItemThread {
    pub fn panel_id(self) -> String {
        match self {
            ItemThread::Start(item) => format!("{START_THREAD}{item}"),
            ItemThread::Answer(item) => format!("{ANSWER_THREAD}{item}"),
        }
    }

    /// `None` for a panel's own thread.
    pub fn of(panel: &str) -> Option<ItemThread> {
        let item = |prefix| panel.strip_prefix(prefix)?.parse().ok();
        item(START_THREAD)
            .map(ItemThread::Start)
            .or_else(|| item(ANSWER_THREAD).map(ItemThread::Answer))
    }

    pub fn item(self) -> u64 {
        match self {
            ItemThread::Start(item) | ItemThread::Answer(item) => item,
        }
    }

    /// Whether the item's status still has a place for it.
    pub fn stands(self, item: &TrackerItem, thread: &Thread) -> bool {
        let status = item.status;
        if matches!(self, ItemThread::Start(_)) {
            return status == ItemStatus::Todo;
        }
        match user_message(thread) {
            _ if matches!(status, ItemStatus::Todo | ItemStatus::Done) => false,
            // The user's words aren't lost when the agent goes on by itself meanwhile.
            Some((_, Delivery::Queued | Delivery::Sending)) => true,
            // Once an agent may have read it, only while the item asks nothing else.
            _ if thread.wait != item.wait => false,
            Some((_, Delivery::Unsure)) => status == ItemStatus::WaitingOnOperator,
            // Until `Tracker::answered` has run it still waits.
            Some((_, Delivery::Sent)) => matches!(
                status,
                ItemStatus::InProgress | ItemStatus::WaitingOnOperator
            ),
            None => false,
        }
    }
}

/// The one message of an item's thread.
pub fn user_message(thread: &Thread) -> Option<(&str, Delivery)> {
    match thread.requests.first()?.messages.first()? {
        ThreadMessage::User { text, delivery, .. } => Some((text, *delivery)),
        ThreadMessage::Agent { .. } => None,
    }
}

/// Where the app lists a status.
fn place(status: ItemStatus) -> u8 {
    match status {
        ItemStatus::WaitingOnOperator => 0,
        ItemStatus::Todo => 1,
        ItemStatus::InProgress => 2,
        ItemStatus::Blocked => 3,
        ItemStatus::Done => 4,
    }
}

/// Gives a changed item a later `written_ms` than it ever had, whatever the clock does: what a
/// client saw of it before never comes back.
fn tell_apart(item: &mut TrackerItem, before: &TrackerItem) {
    if item != before {
        item.written_ms = item.written_ms.max(before.written_ms + 1);
    }
}

fn set_status(item: &mut TrackerItem, status: ItemStatus, by: DoneBy, now_ms: u64) {
    if item.status == status {
        return;
    }
    item.done = (status == ItemStatus::Done).then_some(ItemDone {
        by,
        before: item.status,
    });
    item.status = status;
    item.status_ms = now_ms;
    if status == ItemStatus::WaitingOnOperator {
        item.wait = None;
    }
    if status == ItemStatus::Done {
        item.postponed_until_ms = None;
    }
}

/// Drops the done items past their time, and the oldest past their number. `kept` is the item a
/// call changes: it stays, whatever its times say.
fn drop_done(items: &mut Vec<TrackerItem>, now_ms: u64, kept: Option<u64>) {
    items.retain(|item| {
        item.done.is_none()
            || Some(item.id) == kept
            || now_ms.saturating_sub(item.status_ms) < DONE_ITEM_MAX_AGE_MS
    });
    while items.iter().filter(|item| item.done.is_some()).count() > DONE_ITEMS_MAX {
        if !drop_oldest_done(items, kept) {
            return;
        }
    }
}

/// Whether there was one.
fn drop_oldest_done(items: &mut Vec<TrackerItem>, kept: Option<u64>) -> bool {
    let oldest = (0..items.len())
        .filter(|at| items[*at].done.is_some() && Some(items[*at].id) != kept)
        .min_by_key(|at| (items[*at].status_ms, items[*at].id));
    if let Some(at) = oldest {
        items.remove(at);
    }
    oldest.is_some()
}

/// Drops done items but `kept`, the oldest first, until all fit.
fn make_room(items: &mut Vec<TrackerItem>, kept: Option<u64>) -> Result<(), TrackerRefusal> {
    while encode_items(items).len() > TRACKER_MAX_BYTES {
        if !drop_oldest_done(items, kept) {
            return Err(TrackerRefusal::TooLarge);
        }
    }
    Ok(())
}

fn text_len(item: &TrackerItem) -> usize {
    serde_json::to_vec(&(&item.title, &item.detail, &item.links)).map_or(0, |text| text.len())
}

fn invalid(why: impl Into<String>) -> TrackerRefusal {
    TrackerRefusal::Invalid(why.into())
}

/// Notes the title of each panel a link leads to. Only for an item that is written: a finished one
/// is answered as it is, also once its panel is gone.
fn look_up_panels(
    call: ItemCall<'_>,
    links: &mut Option<Vec<ItemLink>>,
) -> Result<(), TrackerRefusal> {
    for link in links.iter_mut().flatten() {
        if let ItemLink::Panel { id, title } = link {
            let named = (call.panel)(id).map_err(TrackerRefusal::Panel)?;
            *title = named.as_deref().and_then(question_title);
        }
    }
    Ok(())
}

/// The fields as they are kept, but for the titles of panels, or the rule one breaks.
fn checked(space: &SpaceId, mut fields: ItemFields) -> Result<ItemFields, TrackerRefusal> {
    if let Some(title) = &mut fields.title {
        *title = one_line(title);
        if title.is_empty() || title.len() > ITEM_TITLE_MAX_BYTES {
            return Err(invalid(format!(
                "title must be 1 to {ITEM_TITLE_MAX_BYTES} bytes on one line"
            )));
        }
        if !shows(title) {
            return Err(invalid("title has only invisible characters"));
        }
    }
    if let Some(detail) = &mut fields.detail {
        *detail = detail
            .take()
            .map(|text| text.replace(|c: char| c.is_control() && c != '\n' && c != '\t', " "))
            .filter(|text| !text.trim().is_empty());
        if detail
            .as_ref()
            .is_some_and(|text| text.len() > ITEM_DETAIL_MAX_BYTES)
        {
            return Err(invalid(format!(
                "detail must be at most {ITEM_DETAIL_MAX_BYTES} bytes"
            )));
        }
    }
    if let Some(links) = &mut fields.links {
        if links.len() > ITEM_LINKS_MAX {
            return Err(invalid(format!(
                "an item has at most {ITEM_LINKS_MAX} links"
            )));
        }
        for (at, link) in links.iter_mut().enumerate() {
            let number = at + 1;
            match link {
                ItemLink::Url(url) if url.len() > ITEM_LINK_MAX_BYTES || !valid_url(url) => {
                    return Err(invalid(format!(
                        "link {number} must be an http or https address of at most {ITEM_LINK_MAX_BYTES} bytes"
                    )));
                }
                ItemLink::Url(_) => {}
                ItemLink::Panel { id, .. } => {
                    if let Some(why) = panel_folder_refusal(id) {
                        return Err(invalid(format!("link {number}: {why}")));
                    }
                }
                ItemLink::File(path) => {
                    let followed = followed_path(&space.0, path).map_err(|why| {
                        invalid(match why {
                            FollowedPathRefusal::NotMarkdown => format!(
                                "link {number}: only .md and .markdown files can be linked; name another file in the detail"
                            ),
                            why => format!("link {number}: {why}"),
                        })
                    })?;
                    followed.as_str().clone_into(path);
                }
            }
        }
    }
    Ok(fields)
}

/// Whether the text has a character one can see.
pub(super) fn shows(text: &str) -> bool {
    static SEEN: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"[^\s\p{Cf}\p{Default_Ignorable_Code_Point}\x{2800}]").ok());
    SEEN.as_ref().is_none_or(|seen| seen.is_match(text))
}

/// `text` as one plain line: control and bidirectional formatting characters made spaces, each run
/// of whitespace one space, both ends trimmed.
fn one_line(text: &str) -> String {
    let spaced = text.replace(|c: char| c.is_control() || is_bidi(c), " ");
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Serialize)]
struct Encoded<'a> {
    version: u32,
    items: &'a [TrackerItem],
}

#[derive(Deserialize)]
struct Decoded {
    items: Vec<TrackerItem>,
}

/// The bytes of the tracker's file.
pub fn encode_items(items: &[TrackerItem]) -> Vec<u8> {
    serde_json::to_vec(&Encoded {
        version: VERSION,
        items,
    })
    .unwrap_or_default()
}

/// The items in the file's bytes, or why there are none, without any of the text.
pub fn decode_items(bytes: &[u8]) -> Result<Vec<TrackerItem>, String> {
    let Versioned { version } = serde_json::from_slice(bytes).map_err(unparsed)?;
    if version != VERSION {
        return Err(format!("version {version} is unknown"));
    }
    let Decoded { items } = serde_json::from_slice(bytes).map_err(unparsed)?;
    let finished = |item: &TrackerItem| match item.done {
        Some(done) => item.status == ItemStatus::Done && done.before != ItemStatus::Done,
        None => item.status != ItemStatus::Done,
    };
    match items.iter().find(|item| !finished(item)) {
        Some(item) => Err(format!("item {} is half done", item.id)),
        None => Ok(items),
    }
}
