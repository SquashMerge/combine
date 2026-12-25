#![cfg(feature = "test-support")]
//! Delivery's inbox route: which route a send takes, what each outcome does to its batch, and
//! that only a delivery that certainly reached nothing is typed. Time is the `Millis` each call
//! passes in, so nothing here sleeps.

mod common;

use std::collections::BTreeMap;

use combine_protocol::{HostId, SubscriptionDelivery, TermId};
use combined::core::{
    AppendTime, CallSource, ConnectionId, DeliveryEffect, DeliveryFacts, DeliveryLimits, EventBus,
    EventDelivery, EventLimits, IdSource, SendTicket, SendTo, SubscribeNote, SubscribeRequest,
    Subscribed, TerminalList,
};
use combined::model::{
    AgentSession, AgentState, AgentStatus, Millis, SpaceId, TermInfo, TermState,
};
use combined::ports::{Blocked, Capabilities, InboxOutcome, NoInbox, PromptOutcome, SessionFacts};
use common::{fake_backend_info, FakeGitProbe};

const SPACE: &str = "/work/repo";

struct Ids(u64);

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn at(ms: u64) -> AppendTime {
    AppendTime {
        now: Millis(ms),
        time_ms: 1_700_000_000_000 + ms,
    }
}

fn term(name: &str) -> TermId {
    TermId(format!("fake:{name}"))
}

fn session() -> AgentSession {
    AgentSession::ClaudeCode {
        socket: "/scratch/claude.sock".to_owned(),
    }
}

/// One send, by the route it took.
struct Send {
    ticket: SendTicket,
    inbox: bool,
    terminal: TermId,
    text: String,
}

struct Rig {
    bus: EventBus,
    ids: Ids,
    list: TerminalList,
    d: EventDelivery,
    agents: BTreeMap<String, (String, AgentState)>,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(DeliveryLimits {
            spacing_ms: 0,
            ..DeliveryLimits::default()
        })
    }

    fn with(limits: DeliveryLimits) -> Rig {
        let mut d = EventDelivery::new(limits);
        d.allow_app("combinetest".to_owned());
        Rig {
            bus: EventBus::new(HostId("h".to_owned()), EventLimits::default()),
            ids: Ids(100),
            list: TerminalList::new(
                Box::new(FakeGitProbe::default().with_repository(SPACE)),
                fake_backend_info(),
            ),
            d,
            agents: BTreeMap::new(),
        }
    }

    fn agent(&mut self, name: &str, app: &str, state: AgentState) {
        self.agents.insert(name.to_owned(), (app.to_owned(), state));
        let infos: Vec<TermInfo> = self
            .agents
            .iter()
            .map(|(name, (app, state))| TermInfo {
                id: term(name),
                cwd: SPACE.to_owned(),
                argv: vec!["sh".to_owned()],
                state: TermState::Running,
                labels: Default::default(),
                cols: 80,
                rows: 24,
                title: None,
                agent: Some(AgentStatus {
                    app: Some(app.clone()),
                    ..AgentStatus::new(*state)
                }),
                foreground_cwd: None,
                group: None,
            })
            .collect();
        self.list.apply_list(&infos);
    }

    fn claude(&mut self, state: AgentState) {
        self.agent("a", "claude-code", state);
    }

    fn sub(
        &mut self,
        name: &str,
        conn: u64,
        session: Option<AgentSession>,
        checked: Option<Result<(), NoInbox>>,
    ) -> Subscribed {
        let request = SubscribeRequest {
            space: SpaceId(SPACE.to_owned()),
            conn: ConnectionId(conn),
            source: CallSource {
                terminal: Some(term(name)),
                session,
            },
            patterns: vec!["agent/*".to_owned()],
        };
        let facts = DeliveryFacts {
            terminals: &self.list,
            capabilities: Capabilities {
                ordered_attach: true,
                byte_credit: true,
                initial_credit: 0,
                display_queries: true,
                automatic_replies: true,
                resync_signal: true,
                agent_state: true,
                prompt_delivery: true,
                submit_guard: false,
                file_put: false,
            },
        };
        self.d
            .subscribe(
                request,
                checked.map(|checked| checked.map(|()| SessionFacts::default())),
                facts,
                &mut self.bus,
                at(0),
                &mut self.ids,
            )
            .unwrap()
    }

    /// Claude Code in `a`, subscribed to its inbox.
    fn inbox_sub(&mut self) {
        self.claude(AgentState::Working);
        self.sub("a", 1, Some(session()), Some(Ok(())));
    }

    fn emit(&mut self, from: Option<&str>, name: &str, t: u64) {
        self.emit_payload(from, name, "{}", t);
    }

    fn emit_payload(&mut self, from: Option<&str>, name: &str, payload: &str, t: u64) {
        self.bus
            .emit(
                &SpaceId(SPACE.to_owned()),
                &format!("agent/{name}"),
                payload,
                from.map(term),
                at(t),
                &mut self.ids,
            )
            .unwrap();
    }

    fn pump(&mut self, t: u64) -> Vec<Send> {
        self.d.pump(&self.bus, &self.list, at(t));
        self.sends()
    }

    /// The sends among the effects not yet taken.
    fn sends(&mut self) -> Vec<Send> {
        self.d
            .take_effects()
            .into_iter()
            .filter_map(|effect| match effect {
                DeliveryEffect::Send { ticket, to, text } => {
                    let (inbox, terminal) = match to {
                        SendTo::Terminal(terminal) => (false, terminal),
                        SendTo::Inbox {
                            session: named,
                            terminal,
                        } => {
                            assert_eq!(named, session());
                            (true, terminal.unwrap())
                        }
                    };
                    Some(Send {
                        ticket,
                        inbox,
                        terminal,
                        text,
                    })
                }
                DeliveryEffect::Cancel { .. } => None,
            })
            .collect()
    }

    fn one_send(&mut self, t: u64) -> Send {
        let mut sends = self.pump(t);
        assert_eq!(sends.len(), 1);
        sends.remove(0)
    }

    fn outcome(&mut self, ticket: SendTicket, outcome: InboxOutcome, t: u64) {
        self.d.inbox_outcome(ticket, outcome, &self.list, at(t));
    }

    fn refused(&mut self, ticket: SendTicket, why: NoInbox, t: u64) {
        self.outcome(ticket, InboxOutcome::NotDelivered(why), t);
    }

    fn typed(&mut self, ticket: SendTicket, result: PromptOutcome, t: u64) {
        self.d.outcome(ticket, Ok(result), at(t));
    }

    fn lines(&mut self) -> Vec<String> {
        self.d.take_reports().iter().map(|r| r.line()).collect()
    }

    fn route(&self) -> Option<SubscriptionDelivery> {
        self.d.delivery_of(&term("a"))
    }
}

fn line(events: usize, tail: &str) -> String {
    format!(
        "event delivery space=\"/work/repo\" terminal=\"fake:a\" events={events} dropped=0 {tail}"
    )
}

#[test]
fn no_socket_is_typed() {
    let mut rig = Rig::new();
    rig.claude(AgentState::Working);
    let subscribed = rig.sub("a", 1, None, None);
    assert_eq!(subscribed.note, SubscribeNote::Typed);
    assert_eq!(subscribed.delivery, SubscriptionDelivery::Prompt);
    rig.emit(None, "x", 1);
    assert!(!rig.one_send(1).inbox);
}

#[test]
fn an_unconfirmed_inbox_is_still_tried_at_each_send() {
    let mut rig = Rig::new();
    rig.claude(AgentState::Working);
    let subscribed = rig.sub(
        "a",
        1,
        Some(session()),
        Some(Err(NoInbox::Unproven("session_file"))),
    );
    assert_eq!(subscribed.note, SubscribeNote::Unproven);
    assert_eq!(rig.route(), Some(SubscriptionDelivery::Prompt));
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    assert!(send.inbox);
    rig.outcome(send.ticket, InboxOutcome::Written, 2);
    assert_eq!(rig.route(), Some(SubscriptionDelivery::Inbox));
    assert_eq!(rig.lines(), [line(1, "route=inbox result=written")]);
}

#[test]
fn a_dollar_stays_plain_in_a_sessions_inbox() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit_payload(None, "x", r#"{"n":"$run"}"#, 1);
    let send = rig.one_send(1);
    assert!(send.inbox);
    assert!(send.text.ends_with(r#"{"n":"$run"}"#), "{}", send.text);
}

#[test]
fn another_session_ends_it() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    rig.refused(send.ticket, NoInbox::OtherSession, 2);
    assert!(rig.sends().is_empty());
    assert_eq!(rig.route(), None);
    assert!(rig.d.view().slots.is_empty());
    assert_eq!(
        rig.lines(),
        [line(
            1,
            "route=inbox reason=other_session result=not_delivered"
        )]
    );
}

#[test]
fn a_session_that_is_gone_ends_it() {
    for why in [NoInbox::Gone, NoInbox::Subagent] {
        let mut rig = Rig::new();
        rig.inbox_sub();
        rig.emit(None, "x", 1);
        let send = rig.one_send(1);
        rig.refused(send.ticket, why, 2);
        assert!(rig.sends().is_empty());
        assert_eq!(rig.route(), None);
        assert_eq!(rig.lines(), [line(1, "route=inbox result=gone")]);
    }
}

#[test]
fn unknown_is_never_typed() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "first", 1);
    let send = rig.one_send(1);
    rig.outcome(send.ticket, InboxOutcome::Unknown, 2);
    assert!(rig.sends().is_empty());
    assert!(rig.pump(3).is_empty());
    assert_eq!(rig.lines(), [line(1, "route=inbox result=unknown")]);

    rig.emit(None, "second", 4);
    let next = rig.one_send(4);
    assert!(next.inbox);
    assert!(!next.text.contains("agent/first"));
    assert!(next.text.contains("may not have arrived"));

    // The slot's deadline is unknown too, and a late answer changes nothing.
    let late = next.ticket;
    let deadline = 4 + DeliveryLimits::default().send_timeout_ms;
    assert!(rig.pump(deadline).is_empty());
    rig.refused(late, NoInbox::Unavailable("connect"), deadline + 1);
    assert!(rig.sends().is_empty());
    assert!(rig.pump(deadline + 2).is_empty());
    assert_eq!(rig.lines(), [line(1, "route=inbox result=timeout")]);
}

#[test]
fn fallback_waits_for_blocked() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    rig.claude(AgentState::Blocked);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 2);
    assert!(rig.sends().is_empty());
    assert!(rig.pump(3).is_empty());
    assert_eq!(rig.d.view().subscriptions[0].pending, 1);

    rig.claude(AgentState::Working);
    let again = rig.one_send(4);
    assert!(again.inbox);
    assert_eq!(again.text, send.text);
}

#[test]
fn a_certain_failure_is_typed_once_in_the_same_slot() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 2);
    let typed = rig.sends().remove(0);
    assert!(!typed.inbox);
    assert_eq!(typed.terminal, term("a"));
    assert_eq!(typed.text, send.text);
    assert_ne!(typed.ticket, send.ticket);
    assert_eq!(rig.route(), Some(SubscriptionDelivery::Prompt));
    assert_eq!(rig.d.view().slots.len(), 1);

    // The first ticket is spent: its answer can't type again.
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 3);
    assert!(rig.sends().is_empty());
    rig.typed(typed.ticket, PromptOutcome::Sent { turn: 1 }, 4);
    assert!(rig.pump(5).is_empty());
    assert_eq!(
        rig.lines(),
        [
            line(1, "route=inbox reason=connect result=not_delivered"),
            line(1, "route=typed result=ok"),
        ]
    );

    // The same reason again is logged only by the typed line.
    rig.emit(None, "y", 6);
    let send = rig.one_send(6);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 7);
    let typed = rig.sends().remove(0);
    rig.typed(typed.ticket, PromptOutcome::Sent { turn: 2 }, 8);
    assert_eq!(rig.lines(), [line(1, "route=typed result=ok")]);
}

#[test]
fn held_fallback_keeps_the_batch() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 2);
    let typed = rig.sends().remove(0);
    rig.typed(typed.ticket, PromptOutcome::Held(Blocked), 3);
    assert!(rig.pump(4).is_empty());
    assert_eq!(rig.d.view().subscriptions[0].pending, 1);

    rig.claude(AgentState::Idle);
    assert_eq!(rig.one_send(5).text, send.text);
}

#[test]
fn a_fallback_is_not_typed_into_another_program() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let send = rig.one_send(1);
    rig.agent("a", "combinetest", AgentState::Working);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 2);
    assert!(rig.sends().is_empty());
    assert!(rig.pump(3).is_empty());
    assert_eq!(rig.route(), None);
}

#[test]
fn blocked_holds_the_inbox_route() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.claude(AgentState::Blocked);
    rig.emit(None, "x", 1);
    assert!(rig.pump(1).is_empty());
    assert_eq!(rig.d.view().subscriptions[0].pending, 1);
    rig.claude(AgentState::Working);
    assert!(rig.one_send(2).inbox);
}

#[test]
fn replacement_waits_for_the_slot() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "x", 1);
    let old = rig.one_send(1);
    rig.sub("a", 2, Some(session()), Some(Ok(())));
    assert_eq!(
        rig.d.take_effects(),
        [DeliveryEffect::Cancel { ticket: old.ticket }]
    );
    rig.emit(None, "y", 2);
    assert!(rig.pump(3).is_empty());

    // The old send's answer only frees the slot, whatever it says.
    rig.refused(old.ticket, NoInbox::Unavailable("connect"), 4);
    assert!(rig.sends().is_empty());
    let next = rig.one_send(5);
    assert!(next.inbox);
    assert!(next.text.contains("agent/y") && !next.text.contains("agent/x"));
}

#[test]
fn cool_down_spans_routes() {
    let mut rig = Rig::new();
    rig.claude(AgentState::Working);
    rig.agent("b", "combinetest", AgentState::Working);
    rig.sub("a", 1, Some(session()), Some(Ok(())));
    rig.sub("b", 2, None, None);
    let mut t = 0;
    for _ in 0..DeliveryLimits::default().pair_deliveries {
        for (from, to, inbox) in [("b", "a", true), ("a", "b", false)] {
            t += 1;
            rig.emit(Some(from), "ping", t);
            let send = rig.one_send(t);
            assert_eq!((send.terminal, send.inbox), (term(to), inbox));
            if inbox {
                rig.outcome(send.ticket, InboxOutcome::Written, t);
            } else {
                rig.typed(send.ticket, PromptOutcome::Sent { turn: 1 }, t);
            }
        }
    }
    assert!(rig
        .lines()
        .iter()
        .any(|line| line.starts_with("event delivery paused ")));
    rig.emit(Some("b"), "ping", t + 1);
    rig.emit(Some("a"), "ping", t + 1);
    assert!(rig.pump(t + 1).is_empty());
}

#[test]
fn an_inbox_send_of_any_end_spaces_the_next() {
    let limits = DeliveryLimits::default();
    for end in ["written", "unknown", "timeout"] {
        let mut rig = Rig::with(DeliveryLimits::default());
        rig.inbox_sub();
        rig.emit(None, "first", 1);
        let send = rig.one_send(1);
        let ended = match end {
            "written" => {
                rig.outcome(send.ticket, InboxOutcome::Written, 100);
                100
            }
            "unknown" => {
                rig.outcome(send.ticket, InboxOutcome::Unknown, 100);
                100
            }
            _ => {
                let deadline = 1 + limits.send_timeout_ms;
                assert!(rig.pump(deadline).is_empty());
                deadline
            }
        };
        rig.emit(None, "second", ended);
        assert!(rig.pump(ended + limits.spacing_ms - 1).is_empty(), "{end}");
        assert!(rig.one_send(ended + limits.spacing_ms).inbox, "{end}");
    }
}

#[test]
fn a_timed_out_inbox_send_counts_as_the_route_used() {
    let mut rig = Rig::new();
    rig.claude(AgentState::Working);
    rig.sub(
        "a",
        1,
        Some(session()),
        Some(Err(NoInbox::Unproven("session_file"))),
    );
    rig.emit(None, "first", 1);
    let send = rig.one_send(1);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 2);
    let typed = rig.sends().remove(0);
    rig.typed(typed.ticket, PromptOutcome::Sent { turn: 1 }, 3);
    rig.lines();

    rig.emit(None, "second", 4);
    rig.one_send(4);
    assert!(rig
        .pump(4 + DeliveryLimits::default().send_timeout_ms)
        .is_empty());
    assert_eq!(rig.route(), Some(SubscriptionDelivery::Inbox));
    rig.lines();

    // The reason logged before is news again.
    let later = 5 + DeliveryLimits::default().send_timeout_ms;
    rig.emit(None, "third", later);
    let send = rig.one_send(later);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), later);
    assert_eq!(
        rig.lines(),
        [line(1, "route=inbox reason=connect result=not_delivered")]
    );
}

#[test]
fn a_batch_put_back_keeps_its_order_and_the_pending_limit() {
    let mut rig = Rig::new();
    rig.inbox_sub();
    rig.emit(None, "old1", 1);
    rig.emit(None, "old2", 1);
    let send = rig.one_send(1);
    let newer = DeliveryLimits::default().pending_max - 1;
    for n in 0..newer {
        rig.emit(None, &format!("new{n}"), 2);
    }
    assert!(rig.pump(2).is_empty());
    rig.claude(AgentState::Blocked);
    rig.refused(send.ticket, NoInbox::Unavailable("connect"), 3);
    assert_eq!(
        rig.d.view().subscriptions[0].pending,
        DeliveryLimits::default().pending_max
    );

    rig.claude(AgentState::Working);
    let text = rig.one_send(4).text;
    assert!(!text.contains("agent/old1"), "{text}");
    assert!(text.contains("1 event was dropped"), "{text}");
    let kept = text.find("agent/old2").unwrap();
    assert!(kept < text.find("agent/new0 ").unwrap(), "{text}");
}

#[test]
fn a_replaced_sends_standalone_answer_keeps_the_newer_title() {
    let mut rig = Rig::new();
    rig.claude(AgentState::Working);
    let opencode = AgentSession::OpenCode {
        session: "ses_1".to_owned(),
    };
    let subscribe = |rig: &mut Rig, title: &str| {
        let request = SubscribeRequest {
            space: SpaceId(SPACE.to_owned()),
            conn: ConnectionId(1),
            source: CallSource {
                terminal: None,
                session: Some(opencode.clone()),
            },
            patterns: vec!["agent/*".to_owned()],
        };
        let facts = DeliveryFacts {
            terminals: &rig.list,
            capabilities: Capabilities {
                ordered_attach: true,
                byte_credit: true,
                initial_credit: 0,
                display_queries: true,
                resync_signal: true,
                agent_state: true,
                prompt_delivery: true,
                submit_guard: false,
                file_put: false,
                automatic_replies: false,
            },
        };
        let checked = Ok(SessionFacts {
            title: Some(title.to_owned()),
        });
        rig.d
            .subscribe(
                request,
                Some(checked),
                facts,
                &mut rig.bus,
                at(0),
                &mut rig.ids,
            )
            .unwrap();
    };
    subscribe(&mut rig, "old");
    rig.emit(None, "first", 1);
    rig.d.pump(&rig.bus, &rig.list, at(1));
    let ticket = rig
        .d
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
            DeliveryEffect::Send { ticket, .. } => Some(ticket),
            _ => None,
        })
        .expect("a send");
    subscribe(&mut rig, "new");

    let stale = SessionFacts {
        title: Some("old".to_owned()),
    };
    rig.d
        .standalone_window(ticket, Some(stale), &rig.list, at(2));
    let rows = rig.d.session_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.title.as_deref(), Some("new"));
}
