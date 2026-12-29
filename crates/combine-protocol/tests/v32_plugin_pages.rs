//! Protocol 32: the pages of plugins (#554), and the versions of the daemon and its backend (#561).

use combine_protocol::*;

fn both_ways<T>(json: &str, value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_string(value).unwrap(), json);
    assert_eq!(&serde_json::from_str::<T>(json).unwrap(), value);
}

#[test]
fn a_page_says_which_plugin_page_it_is() {
    both_ways(
        r#"{"edition":"e1","selects":["issue"],"follows":["day"],"without_pages":"list"}"#,
        &PagePlugin {
            edition: "e1".to_owned(),
            selects: vec!["issue".to_owned()],
            follows: vec!["day".to_owned()],
            without_pages: Some("list".to_owned()),
        },
    );
    both_ways(
        r#"{"edition":"e1"}"#,
        &PagePlugin {
            edition: "e1".to_owned(),
            selects: Vec::new(),
            follows: Vec::new(),
            without_pages: None,
        },
    );
    both_ways(r#""panel""#, &PageAskReason::Panel);
}

#[test]
fn a_changed_page_has_its_edition() {
    let changed = |edition: Option<&str>| PageChanged {
        space: "/p".to_owned(),
        panel: "map".to_owned(),
        version: Some("v".to_owned()),
        allowed: true,
        key: Some("k".to_owned()),
        edition: edition.map(str::to_owned),
        problem: false,
    };
    for edition in [Some("e1"), None] {
        let text = serde_json::to_string(&changed(edition)).unwrap();
        assert_eq!(text.contains(r#""edition":"e1""#), edition.is_some());
        assert_eq!(
            text.contains("edition"),
            edition.is_some(),
            "an agent's has none"
        );
        let back: PageChanged = serde_json::from_str(&text).unwrap();
        assert_eq!(back, changed(edition));
    }
}

#[test]
fn a_page_loads_and_saves_as_its_edition() {
    both_ways(
        r#"{"request":7,"space":"/p","panel":"map","key":"k","edition":"e1"}"#,
        &LoadPageData {
            request: RequestId(7),
            space: "/p".to_owned(),
            panel: "map".to_owned(),
            key: "k".to_owned(),
            edition: Some("e1".to_owned()),
        },
    );
    both_ways(
        r#"{"request":7,"space":"/p","panel":"map","key":"k","edition":"e1","size":2}"#,
        &SavePageData {
            request: RequestId(7),
            space: "/p".to_owned(),
            panel: "map".to_owned(),
            key: "k".to_owned(),
            edition: Some("e1".to_owned()),
            size: 2,
        },
    );
}

#[test]
fn the_terminals_say_what_runs_there() {
    let terminals = |daemon: Option<&str>, core: Option<&str>| Terminals {
        request: None,
        terminals: Vec::new(),
        spaces: Vec::new(),
        backend: BackendInfo {
            id: "herdr-core".to_owned(),
            instance: None,
            version: core.map(str::to_owned),
        },
        daemon_version: daemon.map(str::to_owned),
    };
    let both = terminals(Some("0.3.0"), Some("0.1.23"));
    let value = serde_json::to_value(&both).unwrap();
    assert_eq!(value["daemon_version"], "0.3.0");
    assert_eq!(value["backend"]["version"], "0.1.23");
    assert_eq!(serde_json::from_value::<Terminals>(value).unwrap(), both);
    let neither = serde_json::to_string(&terminals(None, None)).unwrap();
    assert!(!neither.contains("version"), "{neither}");
}
