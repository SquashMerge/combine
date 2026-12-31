//! The page's files, from a folder. The app's own program has them packed in by Tauri, which also
//! notes a hash of each script for the page's security policy. That is done here as Tauri does it,
//! so the policy is the same.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
use tauri::{Assets, Wry};

/// The page the test shows: enough of Combine's for the app's own quit question.
pub const SMALL: [(&str, &str); 3] = [
    ("index.html", include_str!("page/index.html")),
    ("page.css", include_str!("page/page.css")),
    ("page.js", include_str!("page/page.js")),
];

pub struct PageFiles {
    /// By their paths from the folder on, such as `/index.html`.
    files: BTreeMap<String, Vec<u8>>,
    /// Of the scripts, as the policy has them.
    hashes: Vec<String>,
}

impl PageFiles {
    pub fn read(folder: &Path) -> Result<PageFiles, String> {
        let mut page = PageFiles {
            files: BTreeMap::new(),
            hashes: Vec::new(),
        };
        page.add(folder, "")?;
        if !page.files.contains_key("/index.html") {
            return Err(format!("{} has no index.html", folder.display()));
        }
        Ok(page)
    }

    /// Whether this is the small page of the test, and nothing else.
    pub fn is_the_tests(&self) -> bool {
        let is = |(name, text): &(&str, &str)| {
            let file = self.files.get(&format!("/{name}"));
            file.is_some_and(|file| file == text.as_bytes())
        };
        self.files.len() == SMALL.len() && SMALL.iter().all(is)
    }

    fn add(&mut self, folder: &Path, at: &str) -> Result<(), String> {
        let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
        for entry in fs::read_dir(folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().into_string();
            let name = name.map_err(|name| format!("{name:?} is no name for a page's file"))?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(failed)?);
            let key = format!("{at}/{name}");
            if kind.is_dir() {
                self.add(&path, &key)?;
            } else if kind.is_file() {
                let bytes = fs::read(&path).map_err(failed)?;
                self.take(key, bytes)?;
            } else {
                return Err(format!("{key} is neither a file nor a folder"));
            }
        }
        Ok(())
    }

    fn take(&mut self, key: String, bytes: Vec<u8>) -> Result<(), String> {
        match key.rsplit_once('.').map(|(_, kind)| kind) {
            Some("js" | "mjs") => self.hashes.push(hash_of(&bytes)),
            Some("html") => plain(&key, &bytes)?,
            _ => {}
        }
        self.files.insert(key, bytes);
        Ok(())
    }
}

/// Tauri gives a policy more for scripts and styles written in the page itself, and for scripts of
/// other sites. Combine's page has none, and one that has would run here under another policy.
fn plain(key: &str, bytes: &[u8]) -> Result<(), String> {
    let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    let is_ours = |tag: &str| {
        let tag = tag.split('>').next().unwrap_or_default();
        tag.contains(" src=\"/") && !tag.contains(" src=\"//")
    };
    if text.contains("<style") || !text.split("<script").skip(1).all(is_ours) {
        return Err(format!(
            "{key} has a style or a script that isn't a file of the page"
        ));
    }
    Ok(())
}

/// A script's hash, with its line ends as the web has them.
fn hash_of(script: &[u8]) -> String {
    let mut plain = Vec::with_capacity(script.len());
    for (at, byte) in script.iter().enumerate() {
        match byte {
            b'\r' if script.get(at + 1) == Some(&b'\n') => {}
            b'\r' => plain.push(b'\n'),
            byte => plain.push(*byte),
        }
    }
    format!("'sha256-{}'", base64(&Sha256::digest(plain)))
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let at = |index: usize| u32::from(three.get(index).copied().unwrap_or(0));
        let bits = (at(0) << 16) | (at(1) << 8) | at(2);
        for letter in 0..4 {
            if letter <= three.len() {
                let index = (bits >> (18 - 6 * letter)) & 63;
                text.push(char::from(LETTERS[index as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

impl Assets<Wry> for PageFiles {
    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        let file = self.files.get(key.as_ref())?;
        Some(Cow::Borrowed(file))
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        let files = self.files.iter();
        Box::new(files.map(|(key, bytes)| (Cow::from(key), Cow::from(bytes))))
    }

    fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        Box::new(self.hashes.iter().map(|hash| CspHash::Script(hash)))
    }
}

pub fn is_as_tauri_packs_it() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"a"), "YQ==");
    assert_eq!(base64(b"ab"), "YWI=");
    assert_eq!(base64(b"abc"), "YWJj");
    assert_eq!(base64(&[0xfb, 0xff, 0xbf]), "+/+/");
    let empty = "'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU='";
    assert_eq!(hash_of(b""), empty);
    assert_eq!(hash_of(b"a\r\nb\rc\n"), hash_of(b"a\nb\nc\n"));

    let ours = r#"<script type="module" crossorigin src="/assets/a.js"></script>"#;
    assert_eq!(plain("/index.html", ours.as_bytes()), Ok(()));
    for other in [
        "<script>go()</script>",
        r#"<script src="https://example.invalid/a.js"></script>"#,
        r#"<script src="//example.invalid/a.js"></script>"#,
        "<STYLE>p { color: red }</STYLE>",
    ] {
        let page = format!("{ours}{other}");
        assert!(plain("/index.html", page.as_bytes()).is_err(), "{other}");
    }
}
