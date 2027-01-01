//! Version 36: a daemon names the terminal of the agent whose run it asks an app for (#563).

mod common;

use combine_protocol::{
    DaemonMessage, DrivePage, DrivenPage, PageScheme, PageTask, TermId, WireMessage,
};
use common::{control_frame, decode_daemon};

#[test]
fn a_run_names_its_agents_terminal_where_it_is_known() {
    let ask = |terminal: Option<&str>| {
        DaemonMessage::DrivePage(Box::new(DrivePage {
            run: 3,
            agent: 9,
            agent_name: "builder".to_owned(),
            terminal: terminal.map(|id| TermId(id.to_owned())),
            space: "/work".to_owned(),
            page: DrivenPage::App {
                url: "http://localhost:3000/".to_owned(),
                ports: Vec::new(),
                path: None,
            },
            what: PageTask::Check {
                width: 400,
                height: 300,
                scheme: PageScheme::Dark,
            },
        }))
    };
    let rest = r#""space":"/work","page":{"type":"app","url":"http://localhost:3000/"},"what":{"type":"check","width":400,"height":300,"scheme":"dark"}}"#;
    let start = r#"{"type":"drive_page","run":3,"agent":9,"agent_name":"builder","#;
    for (terminal, text) in [(Some("hc:t3k"), r#""terminal":"hc:t3k","#), (None, "")] {
        let message = ask(terminal);
        let text = format!("{start}{text}{rest}");
        assert_eq!(message.encode().unwrap(), control_frame(&text));
        assert_eq!(decode_daemon(&text).unwrap(), message);
    }
}
