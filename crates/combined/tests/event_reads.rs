//! The filter `events/poll` applies to a space's events: the event type, the caller's own
//! terminal, and the age floor.

use combine_protocol::TermId;
use combined::core::{
    check_agent_patterns, AgentPatternRefusal, EventFilter, EventType, PatternRefusal,
};
use combined::model::{BusEvent, EventSource, Provenance};

fn event(topic: &str, source: EventSource, payload: &str, time_ms: u64) -> BusEvent {
    BusEvent {
        seq: 1,
        topic: topic.to_owned(),
        v: 1,
        time_ms,
        source,
        provenance: Provenance::Agent,
        cause: None,
        payload: payload.to_owned(),
        schema_digest: None,
        emitter: None,
        program: None,
        about: Default::default(),
    }
}

fn from(terminal: Option<&str>) -> EventSource {
    EventSource::Agent {
        terminal: terminal.map(|name| TermId(format!("fake:{name}"))),
    }
}

fn agent_event(topic: &str, terminal: Option<&str>) -> BusEvent {
    event(topic, from(terminal), "{}", 0)
}

fn daemon_event(topic: &str, payload: &str) -> BusEvent {
    event(topic, EventSource::Daemon, payload, 0)
}

fn agents(patterns: &[&str], own: Option<&str>) -> EventFilter {
    EventFilter {
        event_type: EventType::AgentEvents {
            patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
        },
        own: own.map(|name| TermId(format!("fake:{name}"))),
    }
}

fn built_in(topic: &str, own: Option<&str>) -> EventFilter {
    EventFilter {
        event_type: EventType::built_in(topic).unwrap(),
        own: own.map(|name| TermId(format!("fake:{name}"))),
    }
}

#[test]
fn filter_matches_a_built_in_topic_exactly() {
    let filter = built_in("layout.changed", None);
    assert!(filter.admits(&daemon_event("layout.changed", "{}"), None, None));
    assert!(!filter.admits(&daemon_event("layout.changed.x", "{}"), None, None));
    assert!(!filter.admits(&daemon_event("panel.created", "{}"), None, None));
    assert!(!filter.admits(&agent_event("agent/layout.changed", None), None, None));
    assert!(EventType::built_in("space.agent_events").is_none());
    assert!(EventType::built_in("agent/x").is_none());
    assert_eq!(filter.event_type.name(), "layout.changed");
}

#[test]
fn s2_refreshed_filter_preserves_terminal_self_filter() {
    let own = Some("t1");
    let event = BusEvent {
        provenance: Provenance::Automatic,
        ..daemon_event(
            "issue.refreshed",
            r#"{"panel":"fake:t1","count":0,"as_of":"2024-06-01T00:00:00.000Z","refs":[],"truncated":false}"#,
        )
    };
    assert!(built_in("issue.refreshed", own).admits(&event, None, None));
    assert!(!built_in("pull_request.refreshed", own).admits(&event, None, None));
    let agent = agents(&["agent/*"], own);
    assert!(!agent.admits(&event, None, None));
    assert!(!agent.admits(&agent_event("agent/issue.refreshed", own), None, None));
    for topic in ["issue.selected", "pull_request.selected"] {
        assert_eq!(
            EventType::built_in(topic).as_ref().map(EventType::name),
            Some(topic)
        );
    }
}

#[test]
fn filter_matches_agent_patterns_only_on_agent_topics() {
    let filter = agents(&["agent/build.*", "agent/exact"], None);
    assert!(filter.admits(&agent_event("agent/build.done", None), None, None));
    assert!(filter.admits(&agent_event("agent/exact", None), None, None));
    assert!(!filter.admits(&agent_event("agent/exact.more", None), None, None));
    assert!(!filter.admits(&agent_event("agent/other", None), None, None));
    assert!(!filter.admits(&daemon_event("layout.changed", "{}"), None, None));
    assert!(agents(&["agent/*"], None).admits(&agent_event("agent/x", None), None, None));
    assert_eq!(filter.event_type.name(), "space.agent_events");
}

#[test]
fn a_terminal_filter_skips_its_own_emits_and_agent_and_terminal_events_about_it() {
    let own = Some("t1");
    assert!(!agents(&["agent/*"], own).admits(&agent_event("agent/x", Some("t1")), None, None));
    let turn = |name: &str| daemon_event("agent.turn", &format!(r#"{{"terminal":"fake:{name}"}}"#));
    assert!(!built_in("agent.turn", own).admits(&turn("t1"), None, None));
    assert!(built_in("agent.turn", own).admits(&turn("t2"), None, None));
    let restarted = |name: &str| {
        daemon_event(
            "terminal.restarted",
            &format!(r#"{{"terminal":"fake:{name}"}}"#),
        )
    };
    assert!(!built_in("terminal.restarted", own).admits(&restarted("t1"), None, None));
    assert!(built_in("terminal.restarted", own).admits(&restarted("t2"), None, None));
}

#[test]
fn a_terminal_filter_admits_events_from_no_terminal_and_from_other_terminals() {
    let own = Some("t1");
    assert!(agents(&["agent/*"], own).admits(&agent_event("agent/x", None), None, None));
    assert!(agents(&["agent/*"], own).admits(&agent_event("agent/x", Some("t2")), None, None));
    assert!(built_in("layout.changed", own).admits(
        &daemon_event("layout.changed", "{}"),
        None,
        None
    ));
    assert!(built_in("panel.created", own).admits(
        &daemon_event("panel.created", r#"{"terminal":"fake:t1"}"#),
        None,
        None
    ));
}

#[test]
fn a_cwd_filter_admits_everything_including_events_from_no_terminal() {
    let filter = agents(&["agent/*"], None);
    assert!(filter.admits(&agent_event("agent/x", Some("t1")), None, None));
    assert!(filter.admits(&agent_event("agent/x", None), None, None));
    let turn = daemon_event("agent.turn", r#"{"terminal":"fake:t1"}"#);
    assert!(built_in("agent.turn", None).admits(&turn, None, None));
}

#[test]
fn a_plugin_filter_requires_the_exact_name_current_digest_and_another_source() {
    use combined::model::ContentHash;

    let mut event = agent_event("plugin/build/ready", Some("publisher"));
    let digest = ContentHash([1; 32]);
    event.schema_digest = Some(digest);
    let mut filter = EventFilter {
        event_type: EventType::Plugin(event.topic.clone()),
        own: Some(TermId("fake:reader".to_owned())),
    };
    assert!(filter.admits(&event, None, Some(digest)));
    assert!(!filter.admits(&event, None, Some(ContentHash([2; 32]))));
    assert!(!filter.admits(&event, None, None));
    filter.event_type = EventType::Plugin("plugin/build".to_owned());
    assert!(!filter.admits(&event, None, Some(digest)));
    filter.event_type = EventType::Plugin(event.topic.clone());
    filter.own = Some(TermId("fake:publisher".to_owned()));
    assert!(!filter.admits(&event, None, Some(digest)));
}

#[test]
fn filter_floors_by_time_ms() {
    let filter = agents(&["agent/*"], None);
    let at = |time_ms| event("agent/x", from(None), "{}", time_ms);
    assert!(filter.admits(&at(99), None, None));
    assert!(!filter.admits(&at(99), Some(100), None));
    assert!(filter.admits(&at(100), Some(100), None));
    assert!(filter.admits(&at(101), Some(100), None));
}

#[test]
fn check_agent_patterns_refuses_patterns_outside_agent() {
    let check = |patterns: &[&str]| {
        let patterns: Vec<String> = patterns.iter().map(|p| (*p).to_owned()).collect();
        check_agent_patterns(&patterns)
    };
    assert_eq!(check(&["agent/*", "agent/a.b"]), Ok(()));
    assert_eq!(
        check(&["layout.changed"]),
        Err(AgentPatternRefusal::NotAgent)
    );
    assert_eq!(
        check(&["agent/*", "agent.*"]),
        Err(AgentPatternRefusal::NotAgent)
    );
    assert_eq!(
        check(&["*"]),
        Err(AgentPatternRefusal::Pattern(PatternRefusal::Grammar))
    );
    assert_eq!(
        check(&[]),
        Err(AgentPatternRefusal::Pattern(PatternRefusal::Count))
    );
    assert_eq!(
        check(&[""]),
        Err(AgentPatternRefusal::Pattern(PatternRefusal::Length))
    );
}
