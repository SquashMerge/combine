//! What is selected in the spaces of this window, for the pages of plugins (#554). The window tells
//! it; a page hears of the keys alone that its plugin says it follows.

use std::collections::BTreeMap;

use combine_protocol::HostId;
use serde::Serialize;
use serde_json::value::RawValue;

use super::address::PageRef;
use super::results::News;

type Values = BTreeMap<String, Box<RawValue>>;

#[derive(Default)]
pub struct Selections {
    /// With the number of the window's word they came in.
    spaces: BTreeMap<(HostId, String), (u64, Values)>,
    /// What each open page was told last.
    told: BTreeMap<PageRef, (String, News)>,
    /// Counts what pages were told.
    last: u64,
}

#[derive(Serialize)]
struct Told<'a> {
    number: u64,
    values: &'a RawValue,
}

impl Selections {
    /// The window has these values in a space now, as JSON by key. It numbers what it says, since a
    /// later word may arrive first: an older one changes nothing.
    pub fn set(
        &mut self,
        host: HostId,
        space: String,
        values: BTreeMap<String, String>,
        number: u64,
    ) {
        let space = (host, space);
        if self
            .spaces
            .get(&space)
            .is_some_and(|(last, _)| *last >= number)
        {
            return;
        }
        let read = |(key, json)| Some((key, RawValue::from_string(json).ok()?));
        let values = values.into_iter().filter_map(read).collect();
        self.spaces.insert(space, (number, values));
    }

    /// What is selected for these keys in a space, for a copy of a page there. None before the
    /// window said.
    pub fn of(&self, page: &PageRef, follows: &[String]) -> Option<BTreeMap<String, String>> {
        let (_, values) = self.spaces.get(&(page.host.clone(), page.space.clone()))?;
        let its = follows.iter().filter_map(|key| {
            let value = values.get(key)?.get().to_owned();
            Some((key.clone(), value))
        });
        Some(its.collect())
    }

    /// A copy selects a value, for itself alone, or clears the key.
    pub fn pick(&mut self, page: &PageRef, key: String, value: Option<String>) {
        let space = (page.host.clone(), page.space.clone());
        let (_, values) = self.spaces.entry(space).or_default();
        match value.and_then(|value| RawValue::from_string(value).ok()) {
            Some(value) => values.insert(key, value),
            None => values.remove(&key),
        };
    }

    /// What the page is to be told, if that isn't what it was told last. A key it follows that
    /// nothing is selected for has the value null. Nothing before the window said what is selected.
    pub fn news(&mut self, page: &PageRef, follows: &[String]) -> Option<News> {
        let (_, values) = self.spaces.get(&(page.host.clone(), page.space.clone()))?;
        let of = |key| values.get(key);
        let its: BTreeMap<&str, Option<&RawValue>> = follows
            .iter()
            .map(|key| (key.as_str(), of(key).map(|value| &**value)))
            .collect();
        let its = serde_json::to_string(&its).unwrap_or_default();
        if self.told.get(page).is_some_and(|(told, _)| *told == its) {
            return None;
        }
        self.last += 1;
        let values: &RawValue = serde_json::from_str(&its).ok()?;
        let told = Told {
            number: self.last,
            values,
        };
        let text = serde_json::to_string(&told).unwrap_or_default();
        let news = (self.last, text.into());
        self.told.insert(page.clone(), (its, News::clone(&news)));
        Some(news)
    }

    /// What a page that starts is told first.
    pub fn now(&mut self, page: &PageRef, follows: &[String]) -> Option<News> {
        let new = self.news(page, follows);
        new.or_else(|| self.told(page))
    }

    /// What the page was told last.
    pub fn told(&self, page: &PageRef) -> Option<News> {
        self.told.get(page).map(|(_, news)| news.clone())
    }

    pub fn closed(&mut self, page: &PageRef) {
        self.told.remove(page);
    }

    /// Combine's own page starts anew, and tells what is selected again.
    pub fn clear(&mut self) {
        self.spaces.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::page;
    use super::*;

    fn told(news: Option<News>) -> String {
        news.expect("something new").1.to_string()
    }

    #[test]
    fn a_page_hears_of_the_keys_it_follows_and_no_others() {
        let mut selections = Selections::default();
        let follows = ["file".to_owned(), "issue".to_owned()];
        let page = page("p");
        // Not that nothing is selected, before anybody said so.
        assert_eq!(selections.now(&page, &follows), None);
        let mut numbers = 0;
        let mut set = |space: &str, values: &[(&str, &str)]| {
            numbers += 1;
            let own = |(key, json): &(&str, &str)| ((*key).to_owned(), (*json).to_owned());
            let values = values.iter().map(own).collect();
            selections.set(page.host.clone(), space.to_owned(), values, numbers);
            selections.news(&page, &follows)
        };
        assert_eq!(set("/other", &[("file", "1")]), None);
        assert_eq!(
            told(set("/s", &[("secret", "1"), ("issue", "{")])),
            r#"{"number":1,"values":{"file":null,"issue":null}}"#
        );
        assert_eq!(
            told(set("/s", &[("secret", "1"), ("file", r#"{"a":1.0}"#)])),
            r#"{"number":2,"values":{"file":{"a":1.0},"issue":null}}"#
        );
        assert_eq!(
            set("/s", &[("secret", "2"), ("file", r#"{"a":1.0}"#)]),
            None
        );
        // An older word that comes late.
        selections.set(page.host.clone(), "/s".to_owned(), BTreeMap::new(), 4);
        assert_eq!(selections.news(&page, &follows), None);
        // A view after it starts with what there is, and one that follows nothing hears nothing.
        assert_eq!(selections.now(&page, &follows).map(|news| news.0), Some(2));
        assert_eq!(
            told(selections.now(&page, &[])),
            r#"{"number":3,"values":{}}"#
        );
    }
}
