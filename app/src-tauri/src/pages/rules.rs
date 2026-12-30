//! What a page may reach, in the two forms the engine enforces: a content security policy in the
//! header of every file, and a list of rules the engine checks each request against. Each alone
//! lets something out (SPEC, Security model, Web pages), so a page gets both or isn't opened.

use combine_protocol::{AppAddress, PageHosts};
use serde_json::{json, Value};

use super::address::PageKey;

/// The page's own files, `data:` and `blob:`, and the sites named, by `https` at port 443 only. A
/// WebSocket is for none: see [`rule_list`]. Libraries need inline script and `eval`; frames,
/// plugins and forms are never needed.
pub fn policy(key: &PageKey, hosts: &PageHosts) -> String {
    let mut own = key.origin();
    let names: Vec<&str> = match hosts {
        PageHosts::Any => vec!["*"],
        PageHosts::Names(names) => names.iter().map(String::as_str).collect(),
    };
    for name in names {
        own.push_str(&format!(" https://{name}"));
    }
    let code = "'unsafe-inline' 'unsafe-eval' data: blob:";
    format!(
        "default-src 'none'; script-src {own} {code}; style-src {own} 'unsafe-inline' data: blob:; \
         img-src {own} data: blob:; font-src {own} data: blob:; media-src {own} data: blob:; \
         worker-src {own} data: blob:; connect-src {own} data: blob:; manifest-src {own}; \
         frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'"
    )
}

fn block(pattern: &str) -> Value {
    json!({ "trigger": { "url-filter": pattern }, "action": { "type": "block" } })
}

fn allow(pattern: &str) -> Value {
    json!({ "trigger": { "url-filter": pattern }, "action": { "type": "ignore-previous-rules" } })
}

/// The rules as the engine's JSON: everything is blocked, then the page's own addresses and its
/// sites are let through. A name is matched whole, up to the slash, so a port, a user name and a
/// longer name never match.
///
/// No WebSocket passes, not to a named site either: the engine follows a redirect of one to any
/// address, and checks no rule then.
pub fn rule_list(key: &PageKey, hosts: &PageHosts) -> String {
    let mut rules = vec![
        block(".*"),
        allow(&format!("^{}/", key.origin())),
        allow("^data:"),
        allow("^blob:"),
        allow("^about:"),
    ];
    match hosts {
        PageHosts::Any => {
            // Any name with a dot whose last part starts with a letter: no address, no port.
            rules.push(allow("^https://[^/:@]+\\.[a-z][^/:@.]*\\.?/"));
            for local in ["localhost", "local"] {
                rules.push(block(&format!("^[a-z]+://[^/]*\\.{local}\\.?[:/]")));
            }
        }
        PageHosts::Names(names) => {
            for name in names {
                let name = name.replace('.', "\\.");
                rules.push(allow(&format!("^https://{name}/")));
            }
        }
    }
    rules.push(json!({
        "trigger": { "url-filter": ".*", "resource-type": ["websocket"] },
        "action": { "type": "block" },
    }));
    Value::Array(rules).to_string()
}

/// The rules that hold an app's page to its origin, for an engine that asks about no load whether it
/// is a frame's: nothing else may take the page's place. What it loads in itself isn't limited.
pub fn app_rule_list(app: &AppAddress) -> String {
    let mut origin = app.origin();
    for sign in [".", "[", "]"] {
        origin = origin.replace(sign, &format!("\\{sign}"));
    }
    let rules = [
        json!({
            "trigger": { "url-filter": ".*", "resource-type": ["top-document"] },
            "action": { "type": "block" },
        }),
        allow(&format!("^{origin}/")),
        allow("^about:blank"),
    ];
    Value::from(rules.to_vec()).to_string()
}

#[cfg(test)]
mod tests {
    use combine_protocol::HostId;
    use regex::RegexBuilder;

    use super::super::address::PageRef;
    use super::*;

    fn key() -> PageKey {
        let page = PageRef {
            host: HostId("h".to_owned()),
            space: "/s".to_owned(),
            panel: "p".to_owned(),
        };
        PageKey::new(&page, "r")
    }

    /// Whether the list lets `url` through, read as the engine reads it: the last rule that
    /// matches decides, and letters match in either case. The one type a rule names is a socket's.
    fn passes(hosts: &PageHosts, url: &str) -> bool {
        let rules: Vec<Value> = serde_json::from_str(&rule_list(&key(), hosts)).unwrap();
        let mut blocked = false;
        for rule in rules {
            let pattern = rule["trigger"]["url-filter"].as_str().unwrap();
            let pattern = RegexBuilder::new(pattern)
                .case_insensitive(true)
                .build()
                .unwrap();
            let any_type = rule["trigger"]["resource-type"].is_null();
            if pattern.is_match(url) && (any_type || url.starts_with("ws")) {
                blocked = rule["action"]["type"] == "block";
            }
        }
        !blocked
    }

    #[test]
    fn the_list_lets_only_the_named_sites_through() {
        let hosts = PageHosts::parse(&["api.example.com", "x-y.example"]).unwrap();
        for url in [
            "https://api.example.com/",
            "https://x-y.example/a?b=http://c/",
            "data:text/plain,x",
            "blob:combine-page://x/1",
            "about:blank",
        ] {
            assert!(passes(&hosts, url), "{url}");
        }
        assert!(passes(&hosts, &format!("{}/a.js", key().origin())));
        for url in [
            "http://api.example.com/",
            "ws://api.example.com/",
            "wss://api.example.com/socket",
            "https://api.example.com:8443/",
            "https://apixexample.com/",
            "https://sub.api.example.com/",
            "https://example.com/",
            "https://api.example.com./",
            "https://api.example.com.evil.example/",
            "https://api.example.com@evil.example/",
            "https://evil.example/https://api.example.com/",
            "https://localhost/",
            "https://127.0.0.1/",
            "https://[::1]/",
            "file:///etc/hosts",
            "combine-page://other/",
            "tauri://localhost/",
            "ipc://localhost/",
        ] {
            assert!(!passes(&hosts, url), "{url}");
        }
        assert!(!passes(&PageHosts::default(), "https://api.example.com/"));
    }

    #[test]
    fn any_site_is_any_public_looking_name() {
        for url in [
            "https://example.com/",
            "https://a.b.example/x",
            "https://example.com./",
        ] {
            assert!(passes(&PageHosts::Any, url), "{url}");
        }
        for url in [
            "http://example.com/",
            "wss://a.b.example/x",
            "https://example.com:8443/",
            "https://user@example.com/",
            "https://localhost/",
            "https://localhost./",
            "https://a.localhost/",
            "https://a.localhost./",
            "https://printer.local/",
            "https://printer.local./",
            "https://printer/",
            "https://127.0.0.1/",
            "https://2130706433/",
            "https://[::1]/",
            "https://[::ffff:127.0.0.1]/",
        ] {
            assert!(!passes(&PageHosts::Any, url), "{url}");
        }
    }

    #[test]
    fn the_policy_names_the_page_and_its_sites() {
        let hosts = PageHosts::parse(&["a.example"]).unwrap();
        let text = policy(&key(), &hosts);
        let own = format!("{} https://a.example", key().origin());
        assert!(text.starts_with("default-src 'none'; "));
        for part in [
            "script", "style", "img", "font", "media", "worker", "connect",
        ] {
            assert!(text.contains(&format!("{part}-src {own} ")), "{part}");
        }
        for never in ["frame-src", "object-src", "form-action", "base-uri"] {
            assert!(text.contains(&format!("{never} 'none'")), "{never}");
        }
        assert!(policy(&key(), &PageHosts::Any).contains(" https://* "));
        assert!(!policy(&key(), &PageHosts::Any).contains("wss:"));
        assert!(!policy(&key(), &PageHosts::default()).contains("https:"));
    }

    #[test]
    fn an_apps_page_has_only_its_origin_in_its_place() {
        let passes = |app: &str, url: &str| {
            let app = AppAddress::parse(app).unwrap();
            let rules: Vec<Value> = serde_json::from_str(&app_rule_list(&app)).unwrap();
            assert_eq!(
                rules[0]["trigger"]["resource-type"],
                json!(["top-document"])
            );
            assert_eq!(rules[0]["action"]["type"], "block");
            rules[1..].iter().any(|rule| {
                assert_eq!(rule["action"]["type"], "ignore-previous-rules");
                let pattern = rule["trigger"]["url-filter"].as_str().unwrap();
                let pattern = RegexBuilder::new(pattern).case_insensitive(true).build();
                pattern.unwrap().is_match(url)
            })
        };
        for (app, own) in [
            (
                "http://localhost:3000/shop",
                "http://localhost:3000/cart?a#b",
            ),
            ("http://localhost/", "http://localhost/"),
            ("https://127.0.0.1:8443/", "https://127.0.0.1:8443/a"),
            ("http://[::1]:3000/", "http://[::1]:3000/"),
        ] {
            assert!(passes(app, own), "{own}");
            assert!(passes(app, "about:blank"));
        }
        for other in [
            "http://localhost:30000/",
            "http://localhost:3000@example.com/",
            "https://localhost:3000/",
            "http://127.0.0.1:3000/",
            "blob:http://localhost:3000/x",
            "data:text/html,x",
            "combine-page://check/",
        ] {
            assert!(!passes("http://localhost:3000/", other), "{other}");
        }
        assert!(!passes("http://127.0.0.1/", "http://127x0.0.1/"));
    }
}
