//! OpenCode's inbox: the local service its service file names, which queues a prompt for a
//! session and answers.
//!
//! The file is read anew for each check and each send, since the service may have restarted
//! with another port or password. The password goes only to a loopback address, in the
//! request's `Authorization` header.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use url::{Host, Url};

use super::{http, own_uid, read_own_file};
use crate::ports::{InboxOutcome, NoInbox, SessionFacts};

const CHECK_LIMIT: Duration = Duration::from_secs(3);
const DELIVERY_LIMIT: Duration = Duration::from_secs(10);
const SERVICE_FILE_MAX_BYTES: u64 = 64 * 1024;
/// The mode bits of the group and of others, none of which the service file may have.
const GROUP_AND_OTHERS: u32 = 0o077;
/// The user OpenCode's service takes its password from.
const USER: &str = "opencode";

/// What is read of `opencode/service.json`.
#[derive(Deserialize)]
struct ServiceFile {
    url: String,
    password: String,
}

#[derive(Deserialize)]
struct Answer {
    data: Session,
}

#[derive(Deserialize)]
struct Session {
    title: Option<String>,
    /// Set on a subagent's session.
    #[serde(rename = "parentID")]
    parent_id: Option<String>,
}

#[derive(Serialize)]
struct Prompt<'a> {
    text: &'a str,
    metadata: Metadata,
}

#[derive(Serialize)]
struct Metadata {
    source: &'static str,
}

pub(super) struct OpenCode {
    state_dir: PathBuf,
    /// Stands in for the daemon's own user.
    #[cfg(feature = "test-support")]
    pub(super) uid: Option<u32>,
}

/// The service as its file named it a moment ago. It holds the password, so it has no `Debug`.
struct Service {
    at: SocketAddr,
    authorization: String,
}

impl OpenCode {
    pub(super) fn new(state_dir: PathBuf) -> OpenCode {
        OpenCode {
            state_dir,
            #[cfg(feature = "test-support")]
            uid: None,
        }
    }

    fn user(&self) -> Option<u32> {
        #[cfg(feature = "test-support")]
        if self.uid.is_some() {
            return self.uid;
        }
        own_uid()
    }

    pub(super) async fn check(&self, session: &str) -> Result<SessionFacts, NoInbox> {
        let check = async { self.service().await?.session(session).await };
        tokio::time::timeout(CHECK_LIMIT, check)
            .await
            .unwrap_or(Err(NoInbox::Unproven("timeout")))
    }

    /// Looks the session up again, then posts `text` to it once.
    pub(super) async fn deliver(&self, session: &str, text: &str) -> InboxOutcome {
        let mut sent = 0;
        let posted =
            tokio::time::timeout(DELIVERY_LIMIT, self.post(session, text, &mut sent)).await;
        // Once a byte of the prompt has left, only the service's answer can say it took none.
        match posted {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(why)) if sent == 0 => InboxOutcome::NotDelivered(why),
            Err(_) if sent == 0 => InboxOutcome::NotDelivered(NoInbox::Unproven("timeout")),
            Ok(Err(_)) | Err(_) => InboxOutcome::Unknown,
        }
    }

    /// Posts the prompt, counting into `sent` the bytes of it the socket has taken. `Err` says
    /// nothing of those.
    async fn post(
        &self,
        session: &str,
        text: &str,
        sent: &mut usize,
    ) -> Result<InboxOutcome, NoInbox> {
        let service = self.service().await?;
        let title = service.session(session).await?.title;
        let body = serde_json::to_vec(&Prompt {
            text,
            metadata: Metadata { source: "combine" },
        })
        .map_err(|_| NoInbox::Unavailable("encode"))?;
        let mut stream = service.connect().await?;
        let request = service.request("POST", &format!("{session}/prompt"), Some(&body));
        http::write(&mut stream, &request, sent)
            .await
            .map_err(|_| NoInbox::Unavailable("write"))?;
        let reply = http::reply(stream)
            .await
            .ok_or(NoInbox::Unavailable("reply"))?;
        Ok(match reply.status {
            200..=299 => InboxOutcome::Queued { title },
            400 => InboxOutcome::NotDelivered(NoInbox::Unproven("bad_request")),
            401 | 403 => InboxOutcome::NotDelivered(NoInbox::Unavailable("login")),
            404 => InboxOutcome::NotDelivered(NoInbox::Gone),
            _ => InboxOutcome::Unknown,
        })
    }

    async fn service(&self) -> Result<Service, NoInbox> {
        let uid = self.user().ok_or(NoInbox::Unproven("own_user"))?;
        let path = self.state_dir.join("opencode/service.json");
        let file = tokio::task::spawn_blocking(move || {
            let bytes = read_own_file(&path, uid, SERVICE_FILE_MAX_BYTES, GROUP_AND_OTHERS)?;
            serde_json::from_slice::<ServiceFile>(&bytes).ok()
        })
        .await
        .ok()
        .flatten()
        .ok_or(NoInbox::Unavailable("service_file"))?;
        Ok(Service {
            at: loopback(&file.url).ok_or(NoInbox::Unavailable("url"))?,
            authorization: http::basic(USER, &file.password),
        })
    }
}

impl Service {
    async fn connect(&self) -> Result<TcpStream, NoInbox> {
        TcpStream::connect(self.at)
            .await
            .map_err(|_| NoInbox::Unavailable("connect"))
    }

    /// A request about a session: `rest` is its ID, and what follows it in the path.
    fn request(&self, method: &str, rest: &str, body: Option<&[u8]>) -> Vec<u8> {
        let path = format!("/api/session/{rest}");
        http::request(method, self.at, &path, &self.authorization, body)
    }

    /// The facts of a main session the service knows.
    async fn session(&self, session: &str) -> Result<SessionFacts, NoInbox> {
        let mut stream = self.connect().await?;
        http::write(&mut stream, &self.request("GET", session, None), &mut 0)
            .await
            .map_err(|_| NoInbox::Unavailable("write"))?;
        let reply = http::reply(stream)
            .await
            .ok_or(NoInbox::Unproven("reply"))?;
        match reply.status {
            200 => {}
            401 | 403 => return Err(NoInbox::Unavailable("login")),
            404 => return Err(NoInbox::Gone),
            _ => return Err(NoInbox::Unproven("status")),
        }
        let body = reply.body().await.ok_or(NoInbox::Unproven("reply"))?;
        let answer: Answer =
            serde_json::from_slice(&body).map_err(|_| NoInbox::Unproven("reply"))?;
        if answer.data.parent_id.is_some_and(|id| !id.is_empty()) {
            return Err(NoInbox::Subagent);
        }
        Ok(SessionFacts {
            title: answer.data.title.filter(|title| !title.is_empty()),
        })
    }
}

/// The address a service `url` names, if it is plain HTTP to this machine's loopback address at
/// a port it states, with no user and no path.
fn loopback(url: &str) -> Option<SocketAddr> {
    let url = Url::parse(url).ok()?;
    let plain = url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/";
    if !plain {
        return None;
    }
    let ip = match url.host()? {
        Host::Ipv4(ip) if ip == Ipv4Addr::LOCALHOST => IpAddr::V4(ip),
        Host::Ipv6(ip) if ip == Ipv6Addr::LOCALHOST => IpAddr::V6(ip),
        Host::Domain("localhost") => IpAddr::V4(Ipv4Addr::LOCALHOST),
        _ => return None,
    };
    Some(SocketAddr::new(ip, url.port()?))
}
