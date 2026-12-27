//! The sites a web page may reach, as its `panel.json` lists them: exact names, or every site.
//! The daemon, the command line and the app all read the list with these rules.

use std::collections::BTreeSet;
use std::fmt;

/// The most names a page may list.
pub const PAGE_HOSTS_MAX: usize = 32;
/// The most bytes of a name.
pub const PAGE_HOST_MAX_BYTES: usize = 253;
const LABEL_MAX_BYTES: usize = 63;

/// The sites a web page may reach.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PageHosts {
    /// These names and no others, not even their subdomains. An empty set reaches nothing.
    Names(BTreeSet<String>),
    /// `["*"]`: any site.
    Any,
}

impl Default for PageHosts {
    fn default() -> PageHosts {
        PageHosts::Names(BTreeSet::new())
    }
}

/// Why a list of sites was refused. It names the entry by its place, never by its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageHostsError {
    TooMany,
    /// `*` beside another entry.
    AnyNotAlone,
    /// The entry at this index isn't a name a page may list.
    Name(usize),
}

impl fmt::Display for PageHostsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageHostsError::TooMany => write!(f, "hosts holds more than {PAGE_HOSTS_MAX} names"),
            PageHostsError::AnyNotAlone => {
                f.write_str("hosts must be exact names or the single entry \"*\", not both")
            }
            PageHostsError::Name(at) => write!(
                f,
                "hosts[{at}] must be an exact site name such as api.example.com: lower case, with a dot, and no address, port, path, wildcard, localhost or .local name"
            ),
        }
    }
}

impl std::error::Error for PageHostsError {}

/// Whether a page may list `name`.
fn valid_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    let label = |label: &&str| {
        (1..=LABEL_MAX_BYTES).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    };
    // No public top level name starts with a digit, and a URL reads one that does as an address.
    let top = labels.last().copied().unwrap_or_default();
    name.len() <= PAGE_HOST_MAX_BYTES
        && labels.len() >= 2
        && labels.iter().all(label)
        && top.starts_with(|c: char| c.is_ascii_lowercase())
        && !matches!(top, "localhost" | "local")
}

impl PageHosts {
    /// Reads a list as `panel.json` and the wire hold it. A name given twice counts once.
    pub fn parse<S: AsRef<str>>(list: &[S]) -> Result<PageHosts, PageHostsError> {
        if list.len() > PAGE_HOSTS_MAX {
            return Err(PageHostsError::TooMany);
        }
        if list.iter().any(|entry| entry.as_ref() == "*") {
            return match list.len() {
                1 => Ok(PageHosts::Any),
                _ => Err(PageHostsError::AnyNotAlone),
            };
        }
        if let Some(at) = list.iter().position(|entry| !valid_name(entry.as_ref())) {
            return Err(PageHostsError::Name(at));
        }
        Ok(PageHosts::Names(
            list.iter().map(|entry| entry.as_ref().to_owned()).collect(),
        ))
    }

    /// The list, in byte order.
    pub fn to_list(&self) -> Vec<String> {
        match self {
            PageHosts::Any => vec!["*".to_owned()],
            PageHosts::Names(names) => names.iter().cloned().collect(),
        }
    }

    /// Whether everything `other` reaches is reached by this list too.
    pub fn covers(&self, other: &PageHosts) -> bool {
        match (self, other) {
            (PageHosts::Any, _) => true,
            (PageHosts::Names(_), PageHosts::Any) => false,
            (PageHosts::Names(mine), PageHosts::Names(theirs)) => theirs.is_subset(mine),
        }
    }

    /// The entries of this list that `other` doesn't cover, in byte order.
    pub fn beyond(&self, other: &PageHosts) -> Vec<String> {
        match (self, other) {
            (_, PageHosts::Any) => Vec::new(),
            (PageHosts::Any, PageHosts::Names(_)) => self.to_list(),
            (PageHosts::Names(mine), PageHosts::Names(theirs)) => {
                mine.difference(theirs).cloned().collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_names_are_accepted_and_kept_once_in_order() {
        let hosts = PageHosts::parse(&["cdn.example.com", "api.example.com", "cdn.example.com"]);
        assert_eq!(
            hosts.unwrap().to_list(),
            ["api.example.com", "cdn.example.com"]
        );
        let label = "a".repeat(63);
        for name in [
            "example.com",
            "xn--bcher-kva.example",
            "1.example.com",
            "a-b.c-d.example",
            &format!("{label}.com"),
            &format!("{label}.{label}.{label}.{}", "a".repeat(61)),
        ] {
            assert!(PageHosts::parse(&[name]).is_ok(), "{name}");
        }
        assert_eq!(PageHosts::parse(&["*"]), Ok(PageHosts::Any));
        assert_eq!(PageHosts::parse::<&str>(&[]), Ok(PageHosts::default()));
    }

    #[test]
    fn anything_but_an_exact_public_name_is_refused() {
        let label = "a".repeat(63);
        for name in [
            "",
            "example",
            "localhost",
            "app.localhost",
            "printer.local",
            "Example.com",
            "example.com.",
            ".example.com",
            "a..com",
            "*.example.com",
            "example.com:443",
            "example.com/x",
            "https://example.com",
            "user@example.com",
            "-a.example.com",
            "a-.example.com",
            "a_b.example.com",
            "bücher.example",
            " example.com",
            "127.0.0.1",
            "10.1",
            "1.0x7f",
            "[::1]",
            "::1",
            &format!("a{label}.com"),
            &format!("{label}.{label}.{label}.{}", "a".repeat(62)),
        ] {
            assert_eq!(
                PageHosts::parse(&["ok.example", name]),
                Err(PageHostsError::Name(1)),
                "{name}"
            );
        }
        assert_eq!(
            PageHosts::parse(&["*", "example.com"]),
            Err(PageHostsError::AnyNotAlone)
        );
    }

    #[test]
    fn thirty_two_names_fit_and_one_more_does_not() {
        let mut names: Vec<String> = (0..PAGE_HOSTS_MAX)
            .map(|n| format!("h{n}.example"))
            .collect();
        assert!(PageHosts::parse(&names).is_ok());
        names.push("one-more.example".to_owned());
        assert_eq!(PageHosts::parse(&names), Err(PageHostsError::TooMany));
    }

    #[test]
    fn a_subdomain_is_another_name() {
        let set = |names: &[&str]| PageHosts::parse(names).unwrap();
        let mine = set(&["a.example"]);
        assert!(!mine.covers(&set(&["b.a.example"])));
        assert!(mine.covers(&PageHosts::default()));
        assert!(PageHosts::Any.covers(&mine));
        assert!(!mine.covers(&PageHosts::Any));
        assert_eq!(
            set(&["a.example", "c.example"]).beyond(&mine),
            ["c.example"]
        );
        assert_eq!(PageHosts::Any.beyond(&mine), ["*"]);
        assert!(mine.beyond(&PageHosts::Any).is_empty());
    }
}
