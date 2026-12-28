//! A project's app URLs (protocol 25, #520): the running apps a space shows as fixed tabs, and the
//! connections forwarded to them. The daemon and the app read a URL with the same rules, so that
//! what was approved, what is connected to and what is opened are one thing.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::RequestId;
use crate::page_drives::PAGE_ADDRESS_MAX_BYTES;

/// The most app URLs of a space.
pub const APP_URLS_MAX: usize = 8;
/// The most further ports of one app URL.
pub const APP_URL_PORTS_MAX: usize = 8;
pub const APP_URL_MAX_BYTES: usize = 512;
/// The most characters of an app URL's name.
pub const APP_URL_NAME_MAX: usize = 40;

/// One app URL as settings.json and the wire hold it. [`AppUrl::parse`] makes it sound.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AppUrl {
    pub name: String,
    /// `http` or `https` to `localhost`, `127.0.0.1` or `[::1]` on the space's host.
    pub url: String,
    /// Further ports the app itself uses on that host, such as its API's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

/// Why an app URL was refused. Its text fits both a file's reader and someone typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppUrlError {
    Name,
    Scheme,
    /// The host is another machine's, or a name for this one that isn't taken.
    Host,
    Port,
    /// A password, a `#` part, or a character no address has.
    Form,
    TooLong,
    Ports,
}

impl fmt::Display for AppUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppUrlError::Name => write!(
                f,
                "the name must be 1 to {APP_URL_NAME_MAX} characters on one line"
            ),
            AppUrlError::Scheme => f.write_str("the address must start with http:// or https://"),
            AppUrlError::Host => {
                f.write_str("the address must be on localhost, 127.0.0.1 or [::1]")
            }
            AppUrlError::Port => f.write_str("the port must be a number from 1 to 65535"),
            AppUrlError::Form => f.write_str(
                "the address can't have a user name, a # part, spaces or other special characters",
            ),
            AppUrlError::TooLong => {
                write!(f, "the address is over {APP_URL_MAX_BYTES} bytes")
            }
            AppUrlError::Ports => write!(
                f,
                "the other ports must be at most {APP_URL_PORTS_MAX} different numbers from 1 to 65535"
            ),
        }
    }
}

impl std::error::Error for AppUrlError {}

/// Where an app URL leads, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAddress {
    pub https: bool,
    /// `localhost`, `127.0.0.1` or `[::1]`.
    pub host: &'static str,
    pub port: u16,
    /// The path and the query, from the `/` on.
    pub path: String,
}

impl AppAddress {
    pub fn parse(text: &str) -> Result<AppAddress, AppUrlError> {
        let text = text.trim();
        if text.len() > APP_URL_MAX_BYTES {
            return Err(AppUrlError::TooLong);
        }
        let (scheme, rest) = text.split_once("://").ok_or(AppUrlError::Scheme)?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "http" => false,
            "https" => true,
            _ => return Err(AppUrlError::Scheme),
        };
        // A URL parser reads a backslash as a slash, and drops tabs and line ends.
        let plain = |b: u8| {
            b.is_ascii_graphic() && !matches!(b, b'\\' | b'#' | b'"' | b'<' | b'>' | b'`' | b'^')
        };
        if !rest.bytes().all(plain) {
            return Err(AppUrlError::Form);
        }
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        if authority.contains('@') {
            return Err(AppUrlError::Form);
        }
        // An IPv6 address has colons of its own, so its port comes after the bracket.
        let split = match authority.rfind(']') {
            Some(bracket) => bracket + 1,
            None => authority.find(':').unwrap_or(authority.len()),
        };
        let (host, port) = authority.split_at(split);
        let host = match host.to_ascii_lowercase().as_str() {
            "localhost" => "localhost",
            "127.0.0.1" => "127.0.0.1",
            "[::1]" => "[::1]",
            _ => return Err(AppUrlError::Host),
        };
        let port = match port.strip_prefix(':') {
            None if port.is_empty() => default_port(https),
            None => return Err(AppUrlError::Host),
            Some(digits) => Some(digits)
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|digits| digits.parse().ok())
                .filter(|port| *port != 0)
                .ok_or(AppUrlError::Port)?,
        };
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        let address = AppAddress {
            https,
            host,
            port,
            path,
        };
        // As it is written down, which can be longer than what was typed.
        if address.to_string().len() > APP_URL_MAX_BYTES {
            return Err(AppUrlError::TooLong);
        }
        Ok(address)
    }

    /// The origin as a browser writes it: without the scheme's own port.
    pub fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        if self.port == default_port(self.https) {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }

    /// The address of `path` in this app, such as `/tasks?open=3#last`. None for what isn't one,
    /// or would lead elsewhere.
    pub fn at(&self, path: &str) -> Option<String> {
        let plain =
            |b: u8| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'<' | b'>' | b'`' | b'^');
        let sound = path.starts_with('/')
            && path.len() <= PAGE_ADDRESS_MAX_BYTES
            && path.bytes().all(plain);
        sound.then(|| format!("{}{path}", self.origin()))
    }

    /// Whether `url` is an address of this app: the same scheme, host and port.
    pub fn owns(&self, url: &str) -> bool {
        let origin = self.origin();
        let at_start = url
            .get(..origin.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(&origin));
        at_start && {
            let rest = &url[origin.len()..];
            rest.is_empty() || rest.starts_with(['/', '?', '#'])
        }
    }
}

impl fmt::Display for AppAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)
    }
}

fn default_port(https: bool) -> u16 {
    if https {
        443
    } else {
        80
    }
}

impl AppUrl {
    /// Reads an app URL, and writes its parts in one way: the address as a browser does, the
    /// ports in order.
    pub fn parse(name: &str, url: &str, ports: &[u16]) -> Result<AppUrl, AppUrlError> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > APP_URL_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return Err(AppUrlError::Name);
        }
        let address = AppAddress::parse(url)?;
        let further: BTreeSet<u16> = ports.iter().copied().collect();
        if further.len() != ports.len() || ports.len() > APP_URL_PORTS_MAX || further.contains(&0) {
            return Err(AppUrlError::Ports);
        }
        Ok(AppUrl {
            name: name.to_owned(),
            url: address.to_string(),
            ports: further
                .into_iter()
                .filter(|port| *port != address.port)
                .collect(),
        })
    }

    /// The same, for one that came over the wire or from a file.
    pub fn sound(&self) -> Result<AppUrl, AppUrlError> {
        AppUrl::parse(&self.name, &self.url, &self.ports)
    }

    /// Every port of the space's host the app may be reached on, its own first.
    pub fn all_ports(&self) -> Vec<u16> {
        let own = AppAddress::parse(&self.url).map(|address| address.port);
        own.into_iter().chain(self.ports.iter().copied()).collect()
    }

    /// What an approval of it is given for: its address and its ports, and not its name.
    pub fn grant(&self) -> String {
        let mut text = self.url.clone();
        for port in &self.ports {
            text.push_str(&format!(" +{port}"));
        }
        text
    }
}

/// Reads a whole list: at most [`APP_URLS_MAX`], each address once. The error names the entry by
/// its place, counted from 1.
pub fn parse_app_urls(list: &[AppUrl]) -> Result<Vec<AppUrl>, String> {
    if list.len() > APP_URLS_MAX {
        return Err(format!("a space has at most {APP_URLS_MAX} app URLs"));
    }
    let mut urls: Vec<AppUrl> = Vec::with_capacity(list.len());
    for (at, entry) in list.iter().enumerate() {
        let entry = entry
            .sound()
            .map_err(|error| format!("app URL {}: {error}", at + 1))?;
        if urls.iter().any(|other| other.url == entry.url) {
            return Err(format!("app URL {} is in the list twice", at + 1));
        }
        urls.push(entry);
    }
    Ok(urls)
}

/// An app URL of a space, and whether it may open here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUrlEntry {
    #[serde(flatten)]
    pub app: AppUrl,
    /// The user typed or approved this address with these ports on this host. Otherwise it came
    /// with the project, and waits for one click.
    pub allowed: bool,
}

/// A space's app URLs, in the order its settings have them. Sent to an app that watches the
/// space, and again on each change; `problem` says why the settings can't be used, and the list is
/// then empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUrls {
    pub space: String,
    pub urls: Vec<AppUrlEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Replaces a space's app URLs. `expected` is the list the user edited: with another one in the
/// file nothing is saved, and the answer is an `error` with `setting_conflict`. What the user added
/// or changed is approved by it; what was there before keeps waiting. Answered `app_urls_saved`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveAppUrls {
    pub request: RequestId,
    pub space: String,
    pub expected: Vec<AppUrl>,
    pub urls: Vec<AppUrl>,
}

/// Lets an app URL that came with the project open. It names the address and the ports the user
/// saw. Answered `app_url_approved` once that is on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveAppUrl {
    pub request: RequestId,
    pub space: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

/// Answers [`SaveAppUrls`]. `approved` is false when the list was saved but the approval couldn't
/// be: what was added then waits for a click.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUrlsSaved {
    pub request: RequestId,
    pub space: String,
    pub approved: bool,
}

/// Answers [`ApproveAppUrl`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUrlApproved {
    pub request: RequestId,
    pub space: String,
}

/// Asks for connections to an app URL's ports on the space's host. The daemon answers
/// `forward_started`, or an `error`: `not_approved` while the URL waits for the user, and
/// `invalid_request` when the space has no such URL. The request's number names the forward from
/// then on, until either side ends it or the connection does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartForward {
    pub request: RequestId,
    pub space: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardStarted {
    pub request: RequestId,
}

/// The app needs a forward no more. Its streams end with it. Not answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopForward {
    pub forward: RequestId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardEndReason {
    /// The space's settings don't have the URL with these ports any more.
    Removed,
    /// Its approval is gone.
    NotApproved,
}

/// The daemon ended a forward, and its streams with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardEnded {
    pub forward: RequestId,
    pub reason: ForwardEndReason,
}

/// Opens one connection of a forward. The app names the stream with a number it never uses again
/// on this connection. `v6` says that the program connected to `[::1]`; the daemon tries that
/// address family first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenStream {
    pub forward: RequestId,
    pub stream: u64,
    pub port: u16,
    #[serde(default, skip_serializing_if = "crate::codec::is_false")]
    pub v6: bool,
}

/// The stream's connection to the app is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOpened {
    pub stream: u64,
}

/// Bytes of a stream: frame kind 7 in both directions, never JSON. A side sends no more than the
/// other gave it room for: [`STREAM_WINDOW`] at first, and what `stream_room` adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamData {
    pub stream: u64,
    pub bytes: Vec<u8>,
}

/// The program at the sender's end took `bytes` more of the stream, so there is room for as many.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamRoom {
    pub stream: u64,
    pub bytes: u32,
}

/// `bytes` more of the streams' data arrived, whether anything took it yet or not. It bounds what
/// is under way on the connection, which terminals share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamsArrived {
    pub bytes: u32,
}

/// The sender's end of a stream has no more to say; the other direction goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEnd {
    pub stream: u64,
}

/// A stream is over in both directions. From the daemon also in place of `stream_opened`; `refused`
/// then says that nothing listens on the port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamClosed {
    pub stream: u64,
    #[serde(default, skip_serializing_if = "crate::codec::is_false")]
    pub refused: bool,
}

/// The most bytes of one stream that wait at the other side for a program that doesn't take them.
pub const STREAM_WINDOW: u32 = 256 * 1024;
/// The most bytes in one frame of a stream.
pub const STREAM_CHUNK: usize = 32 * 1024;
/// The most streams a connection has at once.
pub const STREAMS_MAX: usize = 64;
/// The most bytes of the app's streams under way to the daemon. Typed input waits behind them,
/// behind one part of what a page saves and one of an answer to an agent: 64 KiB together. Each
/// frame counts with its [`STREAM_HEADER`].
pub const STREAMS_UP_MAX: u32 = 32 * 1024;
/// The bytes of a stream's frame before what it carries: its length, its kind and the stream.
pub const STREAM_HEADER: u32 = 4 + 1 + 8;

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Result<String, AppUrlError> {
        AppUrl::parse("App", text, &[]).map(|app| app.url)
    }

    #[test]
    fn addresses_of_this_machine_are_taken_and_written_one_way() {
        for (text, wanted) in [
            ("http://localhost:3000", "http://localhost:3000/"),
            (
                " HTTP://LocalHost:3000/a?b=1 ",
                "http://localhost:3000/a?b=1",
            ),
            ("http://localhost", "http://localhost/"),
            ("http://localhost:80/", "http://localhost/"),
            ("https://127.0.0.1:443", "https://127.0.0.1/"),
            ("https://127.0.0.1:8443/x", "https://127.0.0.1:8443/x"),
            ("http://[::1]:5173?x", "http://[::1]:5173/?x"),
            ("http://localhost:03000/", "http://localhost:3000/"),
        ] {
            assert_eq!(url(text).as_deref(), Ok(wanted), "{text}");
            assert_eq!(url(wanted).as_deref(), Ok(wanted), "{wanted}");
        }
    }

    #[test]
    fn every_other_address_is_refused() {
        use AppUrlError as E;
        for (text, error) in [
            ("localhost:3000", E::Scheme),
            ("ftp://localhost/", E::Scheme),
            ("file:///etc/hosts", E::Scheme),
            ("javascript://localhost/%0aalert(1)", E::Scheme),
            ("http://example.com/", E::Host),
            ("http://localhost.example.com/", E::Host),
            ("http://localhost./", E::Host),
            ("http://a.localhost:3000/", E::Host),
            ("http://127.0.0.2/", E::Host),
            ("http://127.1/", E::Host),
            ("http://2130706433/", E::Host),
            ("http://0.0.0.0:3000/", E::Host),
            ("http://[::]:3000/", E::Host),
            ("http://[::ffff:127.0.0.1]/", E::Host),
            ("http://[::1]x/", E::Host),
            ("http:///", E::Host),
            ("http://localhost:0/", E::Port),
            ("http://localhost:65536/", E::Port),
            ("http://localhost:/", E::Port),
            ("http://localhost:3000:1/", E::Port),
            ("http://localhost:+80/", E::Port),
            ("http://localhost@example.com/", E::Form),
            ("http://a:b@localhost/", E::Form),
            ("http://example.com\\@localhost/", E::Form),
            ("http://localhost/#a", E::Form),
            ("http://localhost/a b", E::Form),
            ("http://localhost/\u{e9}", E::Form),
            ("http://local\thost/", E::Form),
        ] {
            assert_eq!(url(text), Err(error), "{text}");
        }
        let long = format!("http://localhost/{}", "a".repeat(APP_URL_MAX_BYTES));
        assert_eq!(url(&long), Err(E::TooLong));
        // What is written down must be readable again: the `/` added here counts.
        let query = |more: usize| format!("http://localhost:3000?{}", "a".repeat(more));
        let fits = url(&query(489)).unwrap();
        assert_eq!((fits.len(), url(&fits)), (512, Ok(fits.clone())));
        assert_eq!(url(&query(490)), Err(E::TooLong));
    }

    #[test]
    fn names_and_ports_are_checked() {
        let parse = AppUrl::parse;
        let at = "http://localhost:3000";
        assert_eq!(parse(" Shop ", at, &[]).unwrap().name, "Shop");
        for name in ["", "  ", "a\nb", &"x".repeat(APP_URL_NAME_MAX + 1)] {
            assert_eq!(parse(name, at, &[]), Err(AppUrlError::Name), "{name:?}");
        }
        let app = parse("Shop", at, &[8080, 3000, 4000]).unwrap();
        assert_eq!(app.ports, [4000, 8080]);
        assert_eq!(app.all_ports(), [3000, 4000, 8080]);
        assert_eq!(app.grant(), "http://localhost:3000/ +4000 +8080");
        let nine: Vec<u16> = (1..=9).collect();
        for ports in [&[0][..], &[1, 1], &nine] {
            assert_eq!(parse("Shop", at, ports), Err(AppUrlError::Ports));
        }
    }

    #[test]
    fn a_list_has_eight_at_most_and_each_address_once() {
        let app = |port: u16| AppUrl {
            name: "App".to_owned(),
            url: format!("http://localhost:{port}"),
            ports: Vec::new(),
        };
        let list: Vec<AppUrl> = (1..=8).map(app).collect();
        assert_eq!(parse_app_urls(&list).unwrap().len(), 8);
        let nine: Vec<AppUrl> = (1..=9).map(app).collect();
        assert!(parse_app_urls(&nine).unwrap_err().contains("at most 8"));
        let mut twice = vec![app(1), app(2), app(1)];
        assert_eq!(
            parse_app_urls(&twice).unwrap_err(),
            "app URL 3 is in the list twice"
        );
        twice[1].url = "http://example.com/".to_owned();
        assert!(parse_app_urls(&twice)
            .unwrap_err()
            .starts_with("app URL 2: the address must be on localhost"));
    }

    #[test]
    fn an_origin_is_matched_whole() {
        let app = AppAddress::parse("http://localhost:3000/start").unwrap();
        for own in [
            "http://localhost:3000",
            "http://localhost:3000/",
            "http://LOCALHOST:3000/a",
            "http://localhost:3000?x",
            "http://localhost:3000#x",
        ] {
            assert!(app.owns(own), "{own}");
        }
        for other in [
            "http://localhost:30001/",
            "http://localhost:3000.example/",
            "http://localhost:3000@example.com/",
            "https://localhost:3000/",
            "http://127.0.0.1:3000/",
            "http://localhost/",
            "about:blank",
            "",
        ] {
            assert!(!app.owns(other), "{other}");
        }
        let plain = AppAddress::parse("http://localhost").unwrap();
        assert!(plain.owns("http://localhost/a"));
        assert_eq!(
            app.at("/tasks?open=3#last").as_deref(),
            Some(&*format!("{}/tasks?open=3#last", app.origin()))
        );
        // No path leads out of the app: each stands behind its origin.
        assert!(app.owns(&app.at("//example.com/").unwrap()));
        for other in [
            "",
            "tasks",
            "@example.com/",
            "https://example.com/",
            "/a b",
            "/\\a",
            "/ä",
        ] {
            assert_eq!(app.at(other), None, "{other}");
        }
        assert!(!plain.owns("http://localhost:3000/"));
    }
}
