//! What names a page: its panel, the key its address is made of, and the store its data is in.

use std::fmt;

use combine_protocol::{HostId, PageHosts};
use sha2::{Digest, Sha256};

/// The scheme of a page's address, `combine-page://<key>/`.
pub const SCHEME: &str = "combine-page";

/// The panel a page belongs to. The same folder on another host or in another space is another page.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageRef {
    pub host: HostId,
    pub space: String,
    pub panel: String,
}

/// Which page is at a panel, as its host names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The key of its record.
    pub key: String,
    /// Of a plugin's page only: which approved install it is. A view of one ends with it, also when
    /// the next has the same files.
    pub edition: Option<String>,
}

/// A page's own origin, as 32 hex digits: a hash over its panel and the random value of its
/// approval record. A folder that was deleted and came back has another record, so another key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageKey(String);

/// The name of a page's data store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StoreId(pub [u8; 16]);

/// SHA-256 over the parts, each after its length, so that no two lists of parts read the same.
fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

/// Bytes as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 in lowercase hex, as the daemon names a page's files.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The version of a page with these sites and files (path and hash), as the daemon makes it:
/// `page_version` in `combined`. None when a hash isn't one.
pub fn page_version(hosts: &PageHosts, files: &[(&str, &str)]) -> Option<String> {
    let mut files = files.to_vec();
    files.sort_unstable();
    let hashes = files
        .iter()
        .map(|(_, hash)| bytes_of(hash))
        .collect::<Option<Vec<[u8; 32]>>>()?;
    let hosts = hosts.to_list();
    let count = u64::try_from(hosts.len()).ok()?.to_be_bytes();
    let mut parts: Vec<&[u8]> = vec![b"combine page 1", &count];
    parts.extend(hosts.iter().map(String::as_bytes));
    for ((path, _), hash) in files.iter().zip(&hashes) {
        parts.extend([path.as_bytes(), &hash[..]]);
    }
    Some(hex(&digest(&parts)))
}

/// The bytes `N * 2` hex digits stand for.
fn bytes_of<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (byte, at) in bytes.iter_mut().zip((0..).step_by(2)) {
        *byte = u8::from_str_radix(&text[at..at + 2], 16).ok()?;
    }
    Some(bytes)
}

impl PageKey {
    pub fn new(page: &PageRef, record: &str) -> PageKey {
        let hash = digest(&[
            b"combine page",
            page.host.0.as_bytes(),
            page.space.as_bytes(),
            page.panel.as_bytes(),
            record.as_bytes(),
        ]);
        PageKey(hex(&hash[..16]))
    }

    /// A key as [`Self::as_str`] gave it.
    pub fn from_text(text: &str) -> Option<PageKey> {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        (text.len() == 32 && text.bytes().all(hex)).then(|| PageKey(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The page's origin, without a slash.
    pub fn origin(&self) -> String {
        format!("{SCHEME}://{}", self.0)
    }

    /// Whether `url` is an address of this page.
    pub fn owns(&self, url: &str) -> bool {
        url.strip_prefix(&self.origin())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
    }
}

impl StoreId {
    /// The store of a page. `generation` counts the stores of it that couldn't be emptied.
    pub fn new(key: &PageKey, generation: u32) -> StoreId {
        let hash = digest(&[
            b"combine page store",
            key.0.as_bytes(),
            &generation.to_be_bytes(),
        ]);
        let mut id = [0; 16];
        id.copy_from_slice(&hash[..16]);
        // A UUID of version 8 (its own making), so that the engine takes it as one.
        id[6] = (id[6] & 0x0f) | 0x80;
        id[8] = (id[8] & 0x3f) | 0x80;
        StoreId(id)
    }

    pub fn parse(text: &str) -> Option<StoreId> {
        bytes_of(text).map(StoreId)
    }
}

impl fmt::Display for StoreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(host: &str, space: &str, panel: &str) -> PageRef {
        PageRef {
            host: HostId(host.to_owned()),
            space: space.to_owned(),
            panel: panel.to_owned(),
        }
    }

    #[test]
    fn a_key_differs_with_the_host_the_space_the_panel_and_the_record() {
        let keys = [
            PageKey::new(&page("h", "/a", "p"), "r"),
            PageKey::new(&page("i", "/a", "p"), "r"),
            PageKey::new(&page("h", "/b", "p"), "r"),
            PageKey::new(&page("h", "/a", "q"), "r"),
            PageKey::new(&page("h", "/a", "p"), "s"),
            PageKey::new(&page("h", "/ap", ""), "r"),
        ];
        let unique: std::collections::BTreeSet<&PageKey> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len());
        assert_eq!(keys[0], PageKey::new(&page("h", "/a", "p"), "r"));
        assert!(keys[0].as_str().len() == 32);
        assert_ne!(StoreId::new(&keys[0], 0), StoreId::new(&keys[0], 1));
        let store = StoreId::new(&keys[0], 0);
        assert_eq!(StoreId::parse(&store.to_string()), Some(store));
        assert_eq!(StoreId::parse("x"), None);
        assert_eq!(StoreId::parse(&"é".repeat(16)), None);
    }

    #[test]
    fn only_its_own_addresses_are_a_pages() {
        let key = PageKey::new(&page("h", "/a", "p"), "r");
        let origin = key.origin();
        for own in ["", "/", "/a.html?x#y", "?x", "#y"] {
            assert!(key.owns(&format!("{origin}{own}")), "{own}");
        }
        for other in [
            format!("{origin}0/"),
            format!("{origin}:1/"),
            format!("{origin}@evil/"),
            format!("{SCHEME}://other/"),
            "https://a.example/".to_owned(),
            "about:blank".to_owned(),
        ] {
            assert!(!key.owns(&other), "{other}");
        }
    }

    #[test]
    fn a_version_is_the_daemons() {
        use combined::model::ContentHash;
        use combined::ports::PageFile;
        let text = |path: &str| format!("text of {path}").into_bytes();
        // In the daemon's order.
        let paths = ["B.js", "a/b.js", "a0.js", "index.html", "ü.txt"];
        for hosts in [&[][..], &["*"], &["b.example.com", "a.example.com"]] {
            let hosts = PageHosts::parse(hosts).unwrap();
            let files: Vec<PageFile> = paths
                .iter()
                .map(|path| PageFile {
                    path: (*path).to_owned(),
                    size: 1,
                    hash: ContentHash(Sha256::digest(text(path)).into()),
                })
                .collect();
            let hashes: Vec<String> = paths.iter().map(|p| sha256_hex(&text(p))).collect();
            let mut ours: Vec<(&str, &str)> = paths
                .into_iter()
                .zip(hashes.iter().map(String::as_str))
                .collect();
            ours.reverse();
            let daemons = combined::core::page_version(&hosts, &files);
            assert_eq!(page_version(&hosts, &ours), Some(daemons));
        }
        assert_eq!(page_version(&PageHosts::Any, &[("a", "no hash")]), None);
    }
}
