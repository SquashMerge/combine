//! What agents do with web pages through an app: asks the app in use, hands its answer to the
//! tool that waits, and ends a run with its page's approval, its agent or its app. Core decides
//! (`core/page_drives.rs`).

use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

use combine_protocol::{
    AppAddress, AppUrl, DaemonMessage, DrivePage, DrivenPage, PageAgentGone, PageDriven, PagePart,
    PagePartArrived, PageTarget, PageTask, Renderer, StopPageDrive, TermId,
};

use super::{ConnectionId, PanelOut, Server};
use crate::core::{
    app_url_allowed, AskedPage, EndedRun, PageDriveEnd, PageDriveError, PageDrives, PanelApiError,
    RunOf, RunPage, WebPageRefusal, Withdrawn,
};
use crate::model::SpaceId;

/// A tool call for a page.
pub struct PageDriveCall {
    /// The agent's connection, which has one call at a time.
    pub agent: ConnectionId,
    pub space: SpaceId,
    pub page: AskedPage,
    pub task: PageTask,
    pub reply: Sender<PageDriveEnd>,
}

#[derive(Default)]
pub(super) struct DriveLane {
    drives: PageDrives,
    /// The agents that wait for a run.
    waiting: BTreeMap<u64, Sender<PageDriveEnd>>,
    /// Calls whose page is looked at first, by the look's number.
    looking: BTreeMap<u64, PageDriveCall>,
    /// Calls for a page whose create isn't on disk yet, or an app of a space whose settings
    /// weren't read yet.
    early: Vec<PageDriveCall>,
}

fn refused(call: &PageDriveCall, why: PageDriveError) {
    let _ = call.reply.send(Err(why));
}

fn page_refusal(why: WebPageRefusal) -> PageDriveError {
    match why {
        WebPageRefusal::Unknown => PageDriveError::UnknownPanel,
        WebPageRefusal::NoVersion => PageDriveError::Files("they haven't been read yet".to_owned()),
        WebPageRefusal::Problem(problem) => PageDriveError::Files(problem.to_string()),
        _ => PageDriveError::NotApproved,
    }
}

impl Server {
    pub(super) fn drive_page(&mut self, call: PageDriveCall) {
        let panel = match &call.page {
            AskedPage::Panel(panel) => panel.clone(),
            AskedPage::App { .. } => return self.drive_app(call),
        };
        let web = match self.panels.get(&call.space, &panel) {
            Ok((view, _)) => view.file.body.renderer() == Some(Renderer::Web),
            Err(PanelApiError::UnknownPanel { .. }) => {
                return refused(&call, PageDriveError::UnknownPanel)
            }
            Err(_) => return refused(&call, PageDriveError::NotAPage),
        };
        if self.page_lane.pages().is_plugins(&call.space, &panel) {
            // Its files are those of the approved copy, so there is nothing to look at first.
            return self.start_page_drive(call);
        }
        if !web {
            return refused(&call, PageDriveError::NotAPage);
        }
        if self.page_lane.is_creating(&call.space, &panel) {
            self.drive_lane.early.push(call);
            return;
        }
        // The agent may have written the files just before it asked.
        match self.page_lane.look(&call.space, &panel) {
            Ok(look) => {
                self.drive_lane.looking.insert(look, call);
            }
            Err(why) => refused(&call, page_refusal(why)),
        }
    }

    /// Goes on with the calls whose page was looked at, before anything else is told of it.
    pub(super) fn pump_page_drives(&mut self) {
        for call in std::mem::take(&mut self.drive_lane.early) {
            self.drive_page(call);
        }
        for look in self.page_lane.take_fresh() {
            if let Some(call) = self.drive_lane.looking.remove(&look) {
                self.start_page_drive(call);
            }
        }
    }

    /// The app URL of the call's space that has the name or the address, or why there is none.
    fn asked_app(&self, space: &SpaceId, named: &str) -> Result<Option<AppUrl>, PageDriveError> {
        let Some(settings) = self.scheduler.space_settings(space) else {
            return Ok(None);
        };
        let apps = settings.ok().flatten().map(|settings| &settings.app_urls);
        let apps = apps.into_iter().flatten();
        let address = AppAddress::parse(named).map(|address| address.to_string());
        let is = |app: &&AppUrl| match &address {
            Ok(address) => app.url == *address,
            Err(_) => app.name == named.trim(),
        };
        let mut found = apps.clone().filter(is);
        let trust = self.app_url_trust();
        match (found.next(), found.next()) {
            (Some(app), None) if app_url_allowed(&trust, space, app) => Ok(Some(app.clone())),
            (Some(_), None) => Err(PageDriveError::AppNotApproved),
            (first, _) => {
                let known: Vec<String> = apps
                    .filter(|app| app_url_allowed(&trust, space, app))
                    .map(|app| format!("{} ({})", app.url, app.name))
                    .collect();
                let known = if first.is_some() {
                    format!(
                        "More than one has that name: use the address. {}",
                        known.join(", ")
                    )
                } else if known.is_empty() {
                    "It has none the user approved. Only the user adds them, in Combine".to_owned()
                } else {
                    format!("It has {}", known.join(", "))
                };
                Err(PageDriveError::UnknownApp(known))
            }
        }
    }

    fn drive_app(&mut self, call: PageDriveCall) {
        let AskedPage::App { named, path } = &call.page else {
            return;
        };
        let app = match self.asked_app(&call.space, named) {
            Ok(Some(app)) => app,
            Ok(None) => return self.drive_lane.early.push(call),
            Err(why) => return refused(&call, why),
        };
        let page = DrivenPage::App {
            url: app.url.clone(),
            ports: app.ports.clone(),
            path: path.clone(),
        };
        self.ask_app(call, page, RunOf::App(app));
    }

    /// Ends what agents do at app URLs that may not be opened any more, their idle copies too.
    pub(super) fn page_drives_follow_apps(&mut self) {
        let mut drives = std::mem::take(&mut self.drive_lane.drives);
        let ended = drives.apps_changed(|space, app| self.standing(space, app).is_ok());
        self.drive_lane.drives = drives;
        self.withdraw(ended, &PageDriveError::AppNotApproved);
    }

    fn start_page_drive(&mut self, call: PageDriveCall) {
        let AskedPage::Panel(panel) = &call.page else {
            return;
        };
        let file = self.trust_file();
        let pages = self.page_lane.pages();
        let found = match pages.version_files(&call.space, panel, None, &file) {
            Ok(found) => found,
            Err(why) => {
                // Files that are no page are the agent's to mend before the user can approve them.
                let problem = pages.problem(&call.space, panel, &file);
                let why = problem.map_or(why, WebPageRefusal::Problem);
                return refused(&call, page_refusal(why));
            }
        };
        let (version, key) = (found.version.to_owned(), found.key.to_owned());
        let edition = found.edition.map(str::to_owned);
        let hosts = pages.hosts(&call.space, panel).cloned();
        let hosts = hosts.unwrap_or_default();
        let of = RunOf::Panel {
            panel: panel.clone(),
            key: key.clone(),
            edition: edition.clone(),
            hosts: hosts.clone(),
        };
        let page = DrivenPage::Panel {
            panel: panel.clone(),
            version,
            key,
            edition,
            hosts: hosts.to_list(),
        };
        self.ask_app(call, page, of);
    }

    /// Asks the app in use, or the one with the agent's test copy.
    fn ask_app(&mut self, call: PageDriveCall, driven: DrivenPage, of: RunOf) {
        let apps = self.conns.iter().filter_map(|(conn, state)| {
            (state.watching && !state.closing && state.mcp.is_none()).then_some(*conn)
        });
        let apps: Vec<ConnectionId> = apps.collect();
        let target = match call.task {
            PageTask::Check { .. } => None,
            PageTask::Read { target, .. } | PageTask::Act { target, .. } => Some(target),
        };
        let app = if target == Some(PageTarget::Test) {
            // Where the user is now doesn't matter: the copy stays in the app that made it.
            match self.drive_lane.drives.copy_of(call.agent) {
                Some(app) => app,
                None => return refused(&call, PageDriveError::NoCopy),
            }
        } else {
            // An app has the data of a plugin's page only while it shows the page's space.
            let is_plugins =
                matches!(&driven, DrivenPage::Panel { edition, .. } if edition.is_some());
            let any = !is_plugins || target.is_some();
            let fit = |app: &ConnectionId| any || self.layouts.watched(*app) == Some(&call.space);
            match self.drive_lane.drives.app(apps.iter().copied().filter(fit)) {
                Some(app) => app,
                None if apps.is_empty() => return refused(&call, PageDriveError::NoApp),
                None => return refused(&call, PageDriveError::SpaceNotOpen),
            }
        };
        let page = RunPage {
            space: call.space.clone(),
            of,
        };
        let run = match self.drive_lane.drives.start(call.agent, app, page.clone()) {
            Ok(run) => run,
            Err(why) => return refused(&call, why),
        };
        if target.is_none() {
            if let Some(before) = self.drive_lane.drives.copy_in(call.agent, app, page) {
                self.tell_app_agent_gone(before, call.agent);
            }
        }
        let terminal = self.agent_terminal(call.agent).cloned();
        let agent_name = self.agent_name(terminal.as_ref());
        self.drive_lane.waiting.insert(run, call.reply);
        let ask = DrivePage {
            run,
            agent: call.agent.0,
            agent_name,
            terminal,
            space: call.space.0,
            page: driven,
            what: call.task,
        };
        self.queue_panel_out(
            app,
            PanelOut::Answer(DaemonMessage::DrivePage(Box::new(ask))),
        );
    }

    fn agent_terminal(&self, agent: ConnectionId) -> Option<&TermId> {
        self.conns.get(&agent)?.mcp.as_ref()?.follows()
    }

    /// What the user knows the agent by: its terminal's name.
    fn agent_name(&self, terminal: Option<&TermId>) -> String {
        let name = terminal.and_then(|terminal| self.terminals.name_of(terminal));
        name.unwrap_or_else(|| "An agent".to_owned())
    }

    fn tell_app_agent_gone(&mut self, app: ConnectionId, agent: ConnectionId) {
        let gone = DaemonMessage::PageAgentGone(PageAgentGone { agent: agent.0 });
        self.queue_panel_out(app, PanelOut::Answer(gone));
    }

    /// Hands a run's end to the agent that waits.
    fn drive_ended(&mut self, ended: EndedRun, end: PageDriveEnd) {
        if let Some(waiting) = self.drive_lane.waiting.remove(&ended.run) {
            let _ = waiting.send(end);
        }
    }

    /// Ends runs the app still works at.
    fn stop_drives(&mut self, runs: Vec<EndedRun>, why: &PageDriveError) {
        for ended in runs {
            let stop = DaemonMessage::StopPageDrive(StopPageDrive { run: ended.run });
            self.queue_panel_out(ended.app, PanelOut::Answer(stop));
            self.drive_ended(ended, Err(why.clone()));
        }
    }

    /// The version of a page that may load now, when it isn't `shown`.
    fn newer_than(&self, page: &RunPage, shown: &str) -> Option<String> {
        let RunOf::Panel { panel, .. } = &page.of else {
            return None;
        };
        let file = self.trust_file();
        let pages = self.page_lane.pages();
        let now = pages.version_files(&page.space, panel, None, &file).ok()?;
        (now.version != shown).then(|| now.version.to_owned())
    }

    /// Whether the page the run was at may not go on in it.
    fn run_is_over(&self, page: &RunPage) -> bool {
        let RunOf::Panel {
            panel,
            key,
            edition,
            hosts,
        } = &page.of
        else {
            return false;
        };
        let pages = self.page_lane.pages();
        pages.run_ended(&page.space, panel, key, edition.as_deref(), hosts)
    }

    /// Ends what may not go on, at once. A copy nobody is at goes too: its scripts run on.
    fn withdraw(&mut self, ended: Withdrawn, why: &PageDriveError) {
        self.stop_drives(ended.runs, why);
        for (agent, app) in ended.copies {
            self.tell_app_agent_gone(app, agent);
        }
    }

    /// The agent waits no more for what it asked.
    pub(super) fn end_page_drive(&mut self, agent: ConnectionId) {
        self.forget_calls(agent);
        let runs = self.drive_lane.drives.agent_stopped(agent);
        self.stop_drives(runs, &PageDriveError::TimedOut);
    }

    fn forget_calls(&mut self, agent: ConnectionId) {
        self.drive_lane
            .looking
            .retain(|_, call| call.agent != agent);
        self.drive_lane.early.retain(|call| call.agent != agent);
    }

    /// The page's version, or whether it may load, changed.
    pub(super) fn page_drives_follow(&mut self, space: &SpaceId, panel: &str) {
        let pages = self.page_lane.pages();
        let ended = self
            .drive_lane
            .drives
            .page_changed(space, panel, |key, edition, hosts| {
                pages.run_ended(space, panel, key, edition, hosts)
            });
        self.withdraw(ended, &PageDriveError::NotApproved);
    }

    /// A connection ended: an agent's, an app's, or neither.
    pub(super) fn page_drives_disconnect(&mut self, conn: ConnectionId) {
        self.forget_calls(conn);
        let (runs, copy) = self.drive_lane.drives.agent_gone(conn);
        self.stop_drives(runs, &PageDriveError::Ended);
        if let Some(app) = copy {
            self.tell_app_agent_gone(app, conn);
        }
        for ended in self.drive_lane.drives.app_gone(conn) {
            self.drive_ended(ended, Err(PageDriveError::AppGone));
        }
    }

    pub(super) fn app_used(&mut self, conn: ConnectionId) {
        self.drive_lane.drives.app_used(conn);
    }

    pub(super) fn page_part(&mut self, conn: ConnectionId, part: &PagePart) {
        // Whatever becomes of it: the app sends nothing more until it hears of this one.
        let arrived = DaemonMessage::PagePartArrived(PagePartArrived {
            run: part.run,
            bytes: u32::try_from(part.bytes.len()).unwrap_or(u32::MAX),
        });
        self.queue_panel_out(conn, PanelOut::Answer(arrived));
        let end = self.drive_lane.drives.part(conn, part.run, &part.bytes);
        if let Some((ended, end)) = end {
            let stop = DaemonMessage::StopPageDrive(StopPageDrive { run: ended.run });
            self.queue_panel_out(conn, PanelOut::Answer(stop));
            self.drive_ended(ended, end);
        }
    }

    pub(super) fn page_driven(&mut self, conn: ConnectionId, driven: PageDriven) {
        let PageDriven { run, outcome } = driven;
        let page = self.drive_lane.drives.page_of(run).cloned();
        if let Some((ended, mut end)) = self.drive_lane.drives.answered(conn, run, outcome) {
            if page.as_ref().is_some_and(|page| self.run_is_over(page)) {
                end = Err(PageDriveError::NotApproved);
            }
            if let (Ok(done), Some(page)) = (&mut end, page) {
                done.newer = self.newer_than(&page, &done.report.version);
            }
            self.drive_ended(ended, end);
        }
    }
}
