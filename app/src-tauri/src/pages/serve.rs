//! The files of one version of a page, and what its own scheme answers.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::address::PageKey;

/// Every file of one version, by its path in the page's folder. Held whole while a view shows it,
/// so the page never sees a part of another version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageFolder(pub BTreeMap<String, Arc<[u8]>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub kind: &'static str,
    /// The part of the file sent, as `Content-Range` gives it.
    pub range: Option<String>,
    pub body: Vec<u8>,
}

impl Answer {
    fn empty(status: u16) -> Answer {
        Answer {
            status,
            kind: "text/plain; charset=utf-8",
            range: None,
            body: Vec::new(),
        }
    }

    /// The headers it goes out with. `policy` holds the page to its sites.
    pub fn headers(&self, policy: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("Content-Type", self.kind.to_owned()),
            ("Content-Length", self.body.len().to_string()),
            ("Content-Security-Policy", policy.to_owned()),
            ("X-Content-Type-Options", "nosniff".to_owned()),
            ("Referrer-Policy", "no-referrer".to_owned()),
            ("Cache-Control", "no-store".to_owned()),
            ("Accept-Ranges", "bytes".to_owned()),
        ];
        if let Some(range) = &self.range {
            headers.push(("Content-Range", range.clone()));
        }
        headers
    }
}

/// The media type of a file by its extension. A browser runs no script and applies no style of
/// another type, and it doesn't guess here.
fn media_type(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "txt" | "md" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "m3u8" => "application/vnd.apple.mpegurl",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// `%41` and the like, read back. None for text that isn't UTF-8 afterwards.
fn decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(hex.unwrap_or(bytes[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok()
}

/// One range of `Range: bytes=…`, as the first and last byte. None when it can't be met, and
/// `Some(None)` for a header this doesn't read, which then counts as none.
fn part(range: &str, size: usize) -> Option<Option<(usize, usize)>> {
    let Some((from, to)) = range
        .strip_prefix("bytes=")
        .filter(|range| !range.contains(','))
        .and_then(|range| range.split_once('-'))
    else {
        return Some(None);
    };
    let last = size.checked_sub(1)?;
    let (from, to) = match (from.parse::<usize>(), to.parse::<usize>()) {
        (Ok(from), Ok(to)) => (from, to.min(last)),
        (Ok(from), Err(_)) if to.is_empty() => (from, last),
        (Err(_), Ok(count)) if from.is_empty() && count > 0 => (size.saturating_sub(count), last),
        _ => return Some(None),
    };
    (from <= to).then_some(Some((from, to)))
}

impl PageFolder {
    /// Answers a request for `url`, made by a view of the page `key`. No other page's address is
    /// answered, whoever asks.
    pub fn answer(&self, key: &PageKey, method: &str, url: &str, range: Option<&str>) -> Answer {
        if !key.owns(url) {
            return Answer::empty(403);
        }
        if !matches!(method, "GET" | "HEAD") {
            return Answer::empty(405);
        }
        let path = url[key.origin().len()..]
            .split(['?', '#'])
            .next()
            .unwrap_or_default();
        let Some(mut path) = decode(path.trim_start_matches('/')) else {
            return Answer::empty(404);
        };
        if path.is_empty() || path.ends_with('/') {
            path.push_str("index.html");
        }
        let Some(bytes) = self.0.get(&path) else {
            return Answer::empty(404);
        };
        let mut answer = Answer {
            kind: media_type(&path),
            ..Answer::empty(200)
        };
        match range.map(|range| part(range, bytes.len())) {
            Some(None) => {
                answer.status = 416;
                answer.range = Some(format!("bytes */{}", bytes.len()));
                return answer;
            }
            Some(Some(Some((from, to)))) => {
                answer.status = 206;
                answer.range = Some(format!("bytes {from}-{to}/{}", bytes.len()));
                answer.body = bytes[from..=to].to_vec();
            }
            None | Some(Some(None)) => answer.body = bytes.to_vec(),
        }
        if method == "HEAD" {
            answer.body.clear();
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::HostId;

    use super::super::address::PageRef;
    use super::*;

    fn key(panel: &str) -> PageKey {
        let page = PageRef {
            host: HostId("h".to_owned()),
            space: "/s".to_owned(),
            panel: panel.to_owned(),
        };
        PageKey::new(&page, "r")
    }

    fn folder() -> PageFolder {
        let files = [
            ("index.html", "<h1>"),
            ("a b/ü.js", "0123456789"),
            ("docs/index.html", "docs"),
            ("empty.txt", ""),
        ];
        PageFolder(
            files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), Arc::from(text.as_bytes())))
                .collect(),
        )
    }

    fn get(path: &str, range: Option<&str>) -> Answer {
        let url = format!("{}{path}", key("p").origin());
        folder().answer(&key("p"), "GET", &url, range)
    }

    #[test]
    fn a_page_gets_its_own_files_only() {
        for (path, body) in [
            ("/", "<h1>"),
            ("", "<h1>"),
            ("/index.html?x=/../y#z", "<h1>"),
            ("/docs/", "docs"),
            ("/a%20b/%C3%BC.js", "0123456789"),
            ("/empty.txt", ""),
        ] {
            let answer = get(path, None);
            assert_eq!(
                (answer.status, answer.body.as_slice()),
                (200, body.as_bytes())
            );
        }
        assert_eq!(
            get("/a%20b/%C3%BC.js", None).kind,
            "text/javascript; charset=utf-8"
        );
        for path in ["/none.js", "/../index.html", "/%2e%2e/x", "/%ff", "/docs"] {
            assert_eq!(get(path, None).status, 404, "{path}");
        }
        let other = format!("{}/", key("q").origin());
        assert_eq!(folder().answer(&key("p"), "GET", &other, None).status, 403);
        let own = format!("{}/", key("p").origin());
        assert_eq!(folder().answer(&key("p"), "POST", &own, None).status, 405);
        let head = folder().answer(&key("p"), "HEAD", &own, None);
        assert_eq!((head.status, head.body.len()), (200, 0));
    }

    #[test]
    fn a_part_of_a_file_is_sent_as_media_needs_it() {
        let file = "/a%20b/%C3%BC.js";
        for (range, status, body, said) in [
            ("bytes=0-1", 206, "01", Some("bytes 0-1/10")),
            ("bytes=8-", 206, "89", Some("bytes 8-9/10")),
            ("bytes=-3", 206, "789", Some("bytes 7-9/10")),
            ("bytes=5-99", 206, "56789", Some("bytes 5-9/10")),
            ("bytes=10-", 416, "", Some("bytes */10")),
            ("bytes=3-2", 416, "", Some("bytes */10")),
            ("bytes=0-1,4-5", 200, "0123456789", None),
            ("lines=1", 200, "0123456789", None),
        ] {
            let answer = get(file, Some(range));
            assert_eq!(answer.status, status, "{range}");
            assert_eq!(answer.body, body.as_bytes(), "{range}");
            assert_eq!(answer.range.as_deref(), said, "{range}");
        }
        assert_eq!(get("/empty.txt", Some("bytes=0-")).status, 416);
    }
    #[test]
    fn every_answer_holds_the_page_to_its_sites() {
        let of = |answer: &Answer, name: &str| {
            let headers = answer.headers("default-src 'none'");
            let found = headers.into_iter().find(|(known, _)| *known == name);
            found.map(|(_, value)| value)
        };
        let part = get("/a%20b/%C3%BC.js", Some("bytes=8-"));
        for (answer, length, range) in [
            (get("/", None), "4", None),
            (part, "2", Some("bytes 8-9/10")),
            (get("/none.js", None), "0", None),
        ] {
            let policy = of(&answer, "Content-Security-Policy");
            assert_eq!(policy.as_deref(), Some("default-src 'none'"));
            assert_eq!(of(&answer, "Content-Length").as_deref(), Some(length));
            assert_eq!(of(&answer, "Content-Range").as_deref(), range);
            assert_eq!(of(&answer, "Content-Type").as_deref(), Some(answer.kind));
        }
    }
}
