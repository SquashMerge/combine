#![cfg(feature = "test-support")]
//! `get_snippet` over the running server, with the host's git in a scratch repository with its
//! own `HOME` and git settings.

mod daemon_support;
mod git_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, ErrorCode, GetSnippet, McpOpen, PanelState,
    RequestId, SnippetFrom, SnippetResult, TermId,
};
use combined::core::PanelUpdate;
use combined::testing::{FakeLocalChanges, PanelServerConfig, WireClient};
use git_support::Scratch;
use mcp_support::cwd_caller;
use panel_support::{markdown, mermaid, named, watch_panels, PanelRig, ANSWER_WAIT};

type Answer = Result<SnippetResult, (ErrorCode, String)>;

struct Rig {
    server: PanelRig,
    scratch: Scratch,
    /// What lists the space.
    _terminal: TermId,
    client: WireClient,
    request: u64,
}

fn url(commit: &str, tail: &str) -> String {
    format!("https://github.com/o/r/blob/{commit}/{tail}")
}

fn problem(code: &str, message: &str) -> Answer {
    Ok(SnippetResult::Problem {
        code: code.to_owned(),
        message: message.to_owned(),
        target: None,
    })
}

fn lines(first: u32, last: u32, lines: &[&str]) -> Answer {
    Ok(SnippetResult::Lines {
        first,
        last,
        from: SnippetFrom::Project,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
    })
}

impl Rig {
    fn start() -> Rig {
        let scratch = Scratch::empty();
        let server = PanelRig::with_config(PanelServerConfig {
            local_changes: Some(Arc::new(scratch.adapter())),
            ..PanelServerConfig::default()
        });
        let terminal = server.spawn_terminal();
        let client = server.client();
        Rig {
            server,
            scratch,
            _terminal: terminal,
            client,
            request: 1,
        }
    }

    /// Makes the space's folder a repository with `content` committed as `a.txt`.
    fn commit(&self, content: &str) -> String {
        let folder = PathBuf::from(&self.server.space.0);
        self.scratch.git_in(&folder, &["init", "-q", "-b", "main"]);
        fs::write(folder.join("a.txt"), content).unwrap();
        self.scratch.git_in(&folder, &["add", "a.txt"]);
        self.scratch.git_in(&folder, &["commit", "-q", "-m", "one"]);
        self.scratch.git_in(&folder, &["rev-parse", "HEAD"])
    }

    /// A Markdown panel `id` with `source`, and the client watching the space.
    fn panel(&mut self, id: &str, source: &str) {
        let note = named(id, markdown(source));
        self.server.create_when_loaded(note).unwrap();
        watch_panels(&mut self.client, &self.server.space, 1);
    }

    /// Saves `source` into the panel `id`.
    fn save(&mut self, id: &str, source: &str) {
        let update = PanelUpdate {
            content: Some(source.to_owned()),
            title: None,
        };
        let server = &self.server;
        server.panels.update(&server.space, id, update).unwrap();
    }

    fn get(&mut self, panel: &str, url: &str) -> ClientMessage {
        self.request += 1;
        ClientMessage::GetSnippet(GetSnippet {
            request: RequestId(self.request),
            space: self.server.space.0.clone(),
            panel: panel.to_owned(),
            url: url.to_owned(),
        })
    }

    fn ask(&mut self, panel: &str, url: &str) -> Answer {
        let get = self.get(panel, url);
        self.client.send(&get);
        answer(&self.client, self.request)
    }
}

fn answer(client: &WireClient, request: u64) -> Answer {
    let request = Some(RequestId(request));
    loop {
        match client
            .recv_within(ANSWER_WAIT)
            .expect("no answer to the request")
        {
            DaemonMessage::Snippet(found) if Some(found.request) == request => {
                return Ok(found.result)
            }
            DaemonMessage::Error(error) if error.request == request => {
                return Err((error.code, error.message))
            }
            _ => {}
        }
    }
}

#[test]
fn a_panels_link_shows_the_lines_of_the_projects_commit() {
    let mut rig = Rig::start();
    let long = "x".repeat(600);
    let content: String = (1..=60).map(|n| format!("line {n}\n")).collect();
    let commit = rig.commit(&format!("{content}{long}\n"));
    let two = url(&commit, "a.txt#L2-L3");
    let many = url(&commit, "a.txt#L5-L90");
    let wide = url(&commit, "a.txt#L61");
    let past = url(&commit, "a.txt#L62-L70");
    let gone = url(&commit, "b.txt#L1");
    let elsewhere = url(&"2".repeat(40), "a.txt#L1");
    rig.panel(
        "links",
        &format!("{two}\n\n{many}\n\n{wide}\n\n{past}\n\n{gone}\n\n{elsewhere}\n"),
    );

    assert_eq!(rig.ask("links", &two), lines(2, 3, &["line 2", "line 3"]));
    let Ok(SnippetResult::Lines {
        first,
        last,
        lines: shown,
        ..
    }) = rig.ask("links", &many)
    else {
        panic!("no lines")
    };
    assert_eq!((first, last, shown.len()), (5, 61, 50));
    assert_eq!(
        rig.ask("links", &wide),
        lines(61, 61, &[&format!("{}…", "x".repeat(500))])
    );
    assert_eq!(
        rig.ask("links", &past),
        problem("past_end", "The file has only 61 lines.")
    );
    assert_eq!(
        rig.ask("links", &gone),
        problem("no_file", "The project has this commit, but no file there.")
    );
    assert_eq!(
        rig.ask("links", &elsewhere),
        problem("no_source", "This commit isn't in this project.")
    );
}

#[test]
fn a_folder_with_no_repository_has_no_commit() {
    let mut rig = Rig::start();
    let link = url(&"2".repeat(40), "a.txt#L1");
    rig.panel("links", &link);
    assert_eq!(
        rig.ask("links", &link),
        problem("no_source", "This commit isn't in this project.")
    );
}

#[test]
fn only_the_app_asks_and_only_for_what_a_panel_holds() {
    let mut rig = Rig::start();
    let commit = rig.commit("secret\n");
    let held = url(&commit, "a.txt#L1");
    let other = url(&commit, "a.txt#L1-L2");
    rig.panel("links", &held);
    let refused = |why: &str| Err((ErrorCode::InvalidRequest, why.to_owned()));
    let not_held = "the panel links doesn't hold that link";

    assert_eq!(rig.ask("links", &other), refused(not_held));
    assert_eq!(
        rig.ask("links", "https://example.com/a"),
        refused("that is no permalink to lines of a file")
    );
    assert_eq!(
        rig.ask("nothing", &held).unwrap_err().0,
        ErrorCode::UnknownPanel
    );

    let get = rig.get("links", &held);
    let mut stranger = rig.server.client();
    stranger.send(&get);
    assert_eq!(
        answer(&stranger, rig.request),
        refused("the connection isn't watching that space")
    );

    let mut channel = rig.server.client();
    watch_panels(&mut channel, &rig.server.space, 1);
    channel.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(2),
        caller: cwd_caller(&rig.server),
    }));
    while !matches!(channel.recv(), DaemonMessage::McpOpened(_)) {}
    let get = rig.get("links", &held);
    channel.send(&get);
    assert_eq!(
        answer(&channel, rig.request),
        refused("only the app can ask for a snippet")
    );
}

/// A rig whose git answers that the project has no commit, and can be held.
fn held() -> (Rig, Arc<FakeLocalChanges>) {
    let git = Arc::new(FakeLocalChanges::default());
    let mut rig = Rig::start();
    rig.server = PanelRig::with_config(PanelServerConfig {
        local_changes: Some(git.clone()),
        ..PanelServerConfig::default()
    });
    rig._terminal = rig.server.spawn_terminal();
    rig.client = rig.server.client();
    (rig, git)
}

/// Asks while git is held, does `then` once git is looking, and lets git go.
fn ask_across(
    rig: &mut Rig,
    git: &FakeLocalChanges,
    link: &str,
    then: impl FnOnce(&mut Rig),
) -> Answer {
    git.hold();
    let looked = git.commit_looks();
    let get = rig.get("links", link);
    rig.client.send(&get);
    let request = rig.request;
    let deadline = Instant::now() + ANSWER_WAIT;
    while git.commit_looks() == looked {
        assert!(Instant::now() < deadline, "git was never asked");
        thread::sleep(Duration::from_millis(5));
    }
    then(rig);
    git.release();
    answer(&rig.client, request)
}

#[test]
fn a_panels_text_is_read_for_its_links_once_a_revision() {
    let (mut rig, git) = held();
    let (one, two) = (url(&"2".repeat(40), "a#L1"), url(&"2".repeat(40), "b#L1"));
    let none = url(&"2".repeat(40), "c#L1");
    let missing = || problem("no_source", "This commit isn't in this project.");
    rig.panel("links", &format!("{one}\n\n{two}\n"));

    assert_eq!(rig.ask("links", &one), missing());
    assert_eq!(rig.ask("links", &two), missing());
    assert_eq!(
        rig.ask("links", &none).unwrap_err().0,
        ErrorCode::InvalidRequest
    );
    assert_eq!((rig.server.link_reads(), git.commit_looks()), (1, 2));

    rig.save("links", &format!("Saved.\n\n{one}\n"));
    assert_eq!(rig.ask("links", &one), missing());
    assert_eq!(rig.ask("links", &one), missing());
    assert_eq!(rig.server.link_reads(), 2);
}

#[test]
fn a_link_the_text_doesnt_offer_is_not_looked_up() {
    let (mut rig, git) = held();
    let link = url(&"2".repeat(40), "a#L1");
    rig.panel(
        "links",
        &format!("`{link}`\n\n[x](https://example.org/?q={link})\n"),
    );
    assert_eq!(
        rig.ask("links", &link),
        Err((
            ErrorCode::InvalidRequest,
            "the panel links doesn't hold that link".to_owned()
        ))
    );
    assert_eq!(git.commit_looks(), 0);
}

#[test]
fn a_panel_saved_or_closed_while_git_looks_is_answered_for_what_it_holds_then() {
    let (mut rig, git) = held();
    let link = url(&"2".repeat(40), "a#L1");
    rig.panel("links", &link);

    let kept = ask_across(&mut rig, &git, &link, |rig| {
        rig.save("links", &format!("Saved.\n\n{link}\n"));
    });
    assert_eq!(
        kept,
        problem("no_source", "This commit isn't in this project.")
    );

    let lost = ask_across(&mut rig, &git, &link, |rig| rig.save("links", "Gone."));
    assert_eq!(
        lost,
        Err((
            ErrorCode::InvalidRequest,
            "the panel links doesn't hold that link".to_owned()
        ))
    );

    rig.save("links", &link);
    let closed = ask_across(&mut rig, &git, &link, |rig| {
        let (view, _) = rig.server.get("links").unwrap();
        rig.request += 1;
        rig.client.send(&ClientMessage::ClosePanel(ClosePanel {
            request: RequestId(rig.request),
            space: rig.server.space.0.clone(),
            panel: "links".to_owned(),
            revision: view.revision,
        }));
        rig.server.wait_state("links", PanelState::Removed);
    });
    assert!(closed.is_err(), "{closed:?}");
}

#[test]
fn a_connection_has_at_most_sixteen_snippets_unanswered() {
    let (mut rig, git) = held();
    let link = url(&"2".repeat(40), "a#L1");
    rig.panel("links", &link);
    git.hold();
    for _ in 0..17 {
        let get = rig.get("links", &link);
        rig.client.send(&get);
    }
    assert_eq!(
        answer(&rig.client, rig.request),
        Err((
            ErrorCode::InvalidRequest,
            "too many snippets asked for; the limit is 16".to_owned()
        ))
    );
    git.release();
}

#[test]
fn a_link_in_a_panel_that_isnt_markdown_is_not_looked_up() {
    let (mut rig, git) = held();
    let link = url(&"2".repeat(40), "a#L1");
    rig.server
        .create_when_loaded(named("diagram", mermaid(&link)))
        .unwrap();
    watch_panels(&mut rig.client, &rig.server.space, 1);
    assert_eq!(
        rig.ask("diagram", &link),
        Err((
            ErrorCode::InvalidRequest,
            "the panel diagram doesn't hold that link".to_owned()
        ))
    );
    assert_eq!(git.commit_looks(), 0);
}
