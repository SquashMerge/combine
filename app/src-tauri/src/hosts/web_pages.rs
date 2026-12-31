//! What a host says of its web pages, passed on as the daemon sent it.

use combine_protocol::{
    DrivePage, ErrorCode, PageChanged, PageData, PageFiles, PageProblem, PanelResult, RequestId,
};

/// One host's page traffic, in the order it came. Each call that delivers it names the session,
/// since the end of one can be told after the start of the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageTraffic {
    /// The host answered for the first time in this session, so it can be asked for pages.
    Connected,
    /// The session ended. What it still owed never comes.
    Disconnected,
    Changed(PageChanged),
    Files(PageFiles),
    Problem(PageProblem),
    Data(PageData),
    /// What a plugin's page shows.
    Result(Box<PanelResult>),
    /// The daemon took in the user's decision about a page, what a page saved, or that it wants its
    /// panel run again.
    Decided(RequestId),
    /// An agent asks for something of a page, and what ends that by its number, or with the agent.
    Drive(DrivePage),
    StopDrive(u64),
    AgentGone(u64),
    /// The part of a run's answer that was under way arrived.
    PartArrived(u64),
    /// The part of a text to save that was under way arrived.
    Arrived(RequestId),
    /// The daemon refused a request for a page, or ended a file part way. `message` is trimmed
    /// external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Arc;

    use combine_protocol::{
        ClientMessage, DaemonMessage, ErrorMessage, GetPanelResult, HostId, PageVersion,
        ResultDescriptor, ResultJson,
    };

    use super::super::outbound::{Outbound, Outgoing, RequestKind};
    use super::*;

    fn host() -> HostId {
        HostId("host".to_owned())
    }

    fn want(outbound: &Outbound, kind: RequestKind, panel: &str) -> RequestId {
        let sent = outbound.send(&host(), kind, |request| {
            ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: "/s".to_owned(),
                panel: panel.to_owned(),
                result_id: 1,
            })
        });
        sent.expect("connected")
    }

    /// A host that takes four results at once, and counts what its writer holds as one of them.
    struct Host {
        queue: Receiver<Outgoing>,
        asked: VecDeque<GetPanelResult>,
        writes: bool,
    }

    impl Host {
        fn read(&mut self) -> usize {
            for item in self.queue.try_iter() {
                if let Outgoing::Message(ClientMessage::GetPanelResult(get)) = item {
                    self.asked.push_back(get);
                    let all = self.asked.len() + usize::from(self.writes);
                    assert!(all <= 4, "one is refused");
                }
            }
            self.asked.len()
        }

        fn answer(&mut self) -> DaemonMessage {
            let get = self.asked.pop_front().expect("something is asked");
            if get.panel == "gone" {
                return DaemonMessage::Error(ErrorMessage {
                    code: ErrorCode::ResultGone,
                    message: "gone".to_owned(),
                    request: Some(get.request),
                    attachment: None,
                });
            }
            DaemonMessage::PanelResult(PanelResult {
                request: get.request,
                space: get.space,
                panel: get.panel,
                result_id: get.result_id,
                descriptor_hash: String::new(),
                kind_hash: None,
                descriptor: ResultDescriptor {
                    record_type: "combine/page@1".to_owned(),
                    columns: None,
                    x_axis: None,
                    y_axis: None,
                },
                result: ResultJson::new("{}".to_owned()).expect("JSON"),
                appended: 0,
                lines_dropped: 0,
                stream: None,
            })
        }
    }

    #[test]
    fn pages_and_tables_share_the_requests() {
        let outbound = Arc::new(Outbound::default());
        let (tx, queue) = mpsc::channel();
        let session = outbound.register(&host(), tx);
        let mut host_end = Host {
            queue,
            asked: VecDeque::new(),
            writes: true,
        };
        // The window has four tables at once, and pages come between them.
        let mut wanted = Vec::new();
        for (kind, panel) in [
            (RequestKind::Panel, "table"),
            (RequestKind::Page, "page"),
            (RequestKind::Panel, "gone"),
            (RequestKind::Page, "gone"),
            (RequestKind::Panel, "table"),
            (RequestKind::Page, "page"),
            (RequestKind::Panel, "table"),
        ] {
            wanted.push(want(&outbound, kind, panel));
            assert!(host_end.read() <= 3);
        }
        assert_eq!(host_end.read(), 3);
        // Nothing else waits for them.
        let page = outbound.send(&host(), RequestKind::Page, |request| {
            ClientMessage::PageVersion(PageVersion {
                request,
                space: "/s".to_owned(),
                panel: "page".to_owned(),
                version: "v".to_owned(),
            })
        });
        let next = host_end.queue.try_recv();
        assert!(
            matches!(&next, Ok(Outgoing::Message(ClientMessage::PageVersion(asked))) if Ok(asked.request) == page),
            "{next:?}"
        );
        // An answer to something else, as a part of a file, lets none go.
        session.result_answered(&DaemonMessage::PageData(PageData {
            request: wanted[0],
            offset: 0,
            size: 1,
            bytes: vec![0],
        }));
        assert_eq!(host_end.read(), 3);
        // Each answer lets the next go, in their order, also one to who doesn't want it any more:
        // nobody here takes any.
        let mut answered = Vec::new();
        while host_end.read() > 0 {
            let left = wanted.len() - answered.len();
            assert_eq!(host_end.asked.len(), left.min(3));
            answered.push(host_end.asked[0].request);
            let said = host_end.answer();
            session.result_answered(&said);
            session.result_answered(&said);
        }
        assert_eq!(answered, wanted);

        // However many other requests come meanwhile, it stays known whose each of them is: of one
        // that was sent and of one that waits, of an answer and of a refusal.
        let kinds = [
            RequestKind::Page,
            RequestKind::Panel,
            RequestKind::Page,
            RequestKind::Page,
        ];
        for (kind, panel) in kinds.into_iter().zip(["page", "table", "gone", "page"]) {
            want(&outbound, kind, panel);
        }
        for _ in 0..1_100 {
            let sent = outbound.send(&host(), RequestKind::Layout, |request| {
                ClientMessage::PageVersion(PageVersion {
                    request,
                    space: "/s".to_owned(),
                    panel: "page".to_owned(),
                    version: "v".to_owned(),
                })
            });
            sent.expect("connected");
        }
        for kind in kinds {
            host_end.read();
            let said = host_end.answer();
            assert_eq!(session.result_answered(&said), Some(kind));
            assert_eq!(session.result_answered(&said), None);
        }

        // What waited for an answer that never came goes with its connection.
        for _ in 0..5 {
            want(&outbound, RequestKind::Page, "page");
        }
        assert_eq!(host_end.read(), 3);
        let (tx, queue) = mpsc::channel();
        let next = outbound.register(&host(), tx);
        let said = host_end.answer();
        session.result_answered(&said);
        next.result_answered(&said);
        assert_eq!(host_end.read(), 2);
        host_end = Host {
            queue,
            asked: VecDeque::new(),
            writes: true,
        };
        assert_eq!(host_end.read(), 0);
        for _ in 0..4 {
            want(&outbound, RequestKind::Panel, "table");
        }
        assert_eq!(host_end.read(), 3);
    }
}
