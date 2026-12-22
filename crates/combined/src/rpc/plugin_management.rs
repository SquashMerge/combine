//! The plugin management lane: the offer a review gives its connection, the one commit that may
//! run at a time, what each helper reply means to the client, and the audit lines. Every helper
//! call runs on a blocking thread, never on the server loop.

use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    InstallAction, PluginHelperAction, PluginHelperReply, PluginHelperRequest, PluginHome,
    PluginOp, PluginOutcome, PluginPreview, PluginRefusalCode, PluginReview, PluginTarget,
    RequestId, SourceKind, SourceReview, SourceState, PROTOCOL_VERSION,
};
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;

use crate::core::ConnectionId;
use crate::mcp_server::McpAudit;
use crate::ports::{PluginHost, PluginHostError};

/// How long a review can be confirmed. People read reviews, and the helper checks the digest
/// again, so age alone is harmless.
pub(super) const PLUGIN_OFFER_TTL: Duration = Duration::from_secs(5 * 60);

pub(super) fn refused(code: PluginRefusalCode) -> PluginOutcome {
    PluginOutcome::Refused {
        code,
        message: None,
    }
}

/// What one connection holds in the lane.
#[derive(Default)]
pub(super) struct PluginConnection {
    /// A helper call for this connection has not answered yet.
    running: bool,
    offer: Option<PluginOffer>,
}

impl PluginConnection {
    pub(super) fn retire_offer(&mut self) {
        self.offer = None;
    }

    pub(super) fn expire(&mut self, now: Instant) {
        if self
            .offer
            .as_ref()
            .is_some_and(|offer| offer.expires <= now)
        {
            self.offer = None;
        }
    }
}

/// A review a confirm may name, once.
#[derive(Clone)]
struct PluginOffer {
    serial: u64,
    of: PluginPreview,
    digest: String,
    review: Box<PluginReview>,
    expires: Instant,
}

enum Work {
    List,
    Preview(PluginPreview),
    Commit(PluginOffer),
}

struct Answer {
    outcome: PluginOutcome,
    /// The helper's digest of a review.
    digest: Option<String>,
}

/// A helper call that has ended.
pub(super) struct PluginDone {
    pub(super) conn: ConnectionId,
    request: RequestId,
    work: Work,
    answer: Option<Answer>,
}

/// What the server does with a finished call.
pub(super) struct PluginFinished {
    pub(super) conn: ConnectionId,
    /// A commit ran, so trust, sources and plugins may have changed.
    pub(super) committed: bool,
    /// `None` when the connection is gone.
    pub(super) reply: Option<(RequestId, PluginOutcome)>,
}

pub(super) struct PluginLane {
    host: Arc<dyn PluginHost>,
    audit: Arc<dyn McpAudit>,
    offer_ttl: Duration,
    serial: u64,
    committing: bool,
    pub(super) running: FuturesUnordered<BoxFuture<'static, PluginDone>>,
}

impl PluginLane {
    pub(super) fn new(
        host: Arc<dyn PluginHost>,
        audit: Arc<dyn McpAudit>,
        offer_ttl: Duration,
    ) -> Self {
        PluginLane {
            host,
            audit,
            offer_ttl,
            serial: 0,
            committing: false,
            running: FuturesUnordered::new(),
        }
    }

    /// Takes a request the server has admitted. `Some` is an answer given without the helper.
    pub(super) fn start(
        &mut self,
        conn: ConnectionId,
        connection: &mut PluginConnection,
        request: RequestId,
        op: PluginOp,
    ) -> Option<PluginOutcome> {
        // Both checks come before the offer is looked at, so `busy` keeps it.
        if connection.running || (self.committing && matches!(op, PluginOp::Confirm { .. })) {
            return Some(refused(PluginRefusalCode::Busy));
        }
        let (action, work) = match op {
            PluginOp::List {} => (PluginHelperAction::List {}, Work::List),
            PluginOp::Preview { of } => {
                connection.retire_offer();
                (
                    PluginHelperAction::Preview { of: of.clone() },
                    Work::Preview(of),
                )
            }
            PluginOp::Confirm { offer } => {
                connection.expire(Instant::now());
                let Some(offer) = connection.offer.take_if(|held| held.serial == offer) else {
                    return Some(refused(PluginRefusalCode::Expired));
                };
                self.committing = true;
                (
                    PluginHelperAction::Commit {
                        of: offer.of.clone(),
                        digest: offer.digest.clone(),
                    },
                    Work::Commit(offer),
                )
            }
        };
        connection.running = true;
        let host = Arc::clone(&self.host);
        let audit = Arc::clone(&self.audit);
        let confirmed = match &work {
            Work::Commit(offer) => Some((offer.of.clone(), offer.review.clone())),
            Work::List | Work::Preview(_) => None,
        };
        let asked = match &work {
            Work::List => Asked::List,
            Work::Preview(_) => Asked::Preview,
            Work::Commit(_) => Asked::Commit,
        };
        // The audit line is written on the worker, so it doesn't depend on the client or on
        // the server loop still being there.
        let task = tokio::task::spawn_blocking(move || {
            let reply = host.call(PluginHelperRequest {
                version: PROTOCOL_VERSION,
                action,
            });
            let answer = answer(asked, reply);
            if let Some((of, review)) = confirmed {
                for line in audit_lines(&of, &review, &answer.outcome) {
                    audit.record(&line);
                }
            }
            answer
        });
        self.running.push(Box::pin(async move {
            let answer = match task.await {
                Ok(answer) => Some(answer),
                Err(error) => {
                    eprintln!("combined: plugin management worker failed: {error}");
                    None
                }
            };
            PluginDone {
                conn,
                request,
                work,
                answer,
            }
        }));
        None
    }

    /// Ends a call. `connection` is `None` when its connection is gone or closing.
    pub(super) fn finish(
        &mut self,
        done: PluginDone,
        connection: Option<&mut PluginConnection>,
    ) -> PluginFinished {
        let PluginDone {
            conn,
            request,
            work,
            answer,
        } = done;
        let committed = matches!(work, Work::Commit(_));
        if committed {
            self.committing = false;
        }
        let reply = connection.map(|connection| {
            connection.running = false;
            let Some(Answer {
                mut outcome,
                digest,
            }) = answer
            else {
                return (
                    request,
                    if committed {
                        PluginOutcome::Unknown {}
                    } else {
                        refused(PluginRefusalCode::Unavailable)
                    },
                );
            };
            if let PluginOutcome::Review { offer, review } = &mut outcome {
                // Only the daemon numbers offers.
                *offer = None;
                let offered = match &work {
                    Work::Preview(of) if answers(of, review) => Some(of).zip(digest),
                    _ => None,
                };
                if let Some((of, digest)) = offered {
                    self.serial += 1;
                    *offer = Some(self.serial);
                    connection.offer = Some(PluginOffer {
                        serial: self.serial,
                        of: of.clone(),
                        digest,
                        review: review.clone(),
                        expires: Instant::now() + self.offer_ttl,
                    });
                }
            }
            if let Work::Commit(offer) = work {
                if outcome == refused(PluginRefusalCode::Busy) {
                    connection.offer = Some(offer);
                }
            }
            (request, outcome)
        });
        PluginFinished {
            conn,
            committed,
            reply,
        }
    }
}

impl Drop for PluginLane {
    fn drop(&mut self) {
        self.host.shutdown();
    }
}

#[derive(Clone, Copy)]
enum Asked {
    List,
    Preview,
    Commit,
}

/// What the helper's reply, or the lack of one, tells the client.
fn answer(asked: Asked, reply: Result<PluginHelperReply, PluginHostError>) -> Answer {
    use PluginOutcome as Outcome;
    let failed = |outcome| Answer {
        outcome,
        digest: None,
    };
    // A commit that may have run is never called refused, and nothing sends it again.
    let no_answer = || match asked {
        Asked::Commit => Outcome::Unknown {},
        Asked::List | Asked::Preview => refused(PluginRefusalCode::Unavailable),
    };
    match reply {
        Ok(reply) => {
            let fits = matches!(
                (asked, &reply.outcome),
                (_, Outcome::Refused { .. })
                    | (Asked::List, Outcome::Listed { .. })
                    | (Asked::Preview, Outcome::Review { .. })
                    | (
                        Asked::Commit,
                        Outcome::Done { .. } | Outcome::Partial { .. } | Outcome::Unknown {}
                    )
            );
            if fits {
                Answer {
                    outcome: reply.outcome,
                    digest: reply.digest,
                }
            } else {
                failed(no_answer())
            }
        }
        Err(PluginHostError::Mismatch) => failed(refused(PluginRefusalCode::UpdateCombine)),
        Err(PluginHostError::Unavailable) => failed(refused(PluginRefusalCode::Unavailable)),
        Err(PluginHostError::NoReply) => failed(match asked {
            Asked::Commit => Outcome::Unknown {},
            Asked::List | Asked::Preview => refused(PluginRefusalCode::UpdateCombine),
        }),
        Err(PluginHostError::NoAnswer) => failed(no_answer()),
    }
}

/// A name in an audit line: as it is when it is one plain word, else quoted and escaped.
fn word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '\\' | '=' | ','));
    if plain {
        text.to_string()
    } else {
        format!("{text:?}")
    }
}

fn scope(target: &PluginTarget) -> String {
    match &target.scope {
        PluginHome::Host {} => "host".to_string(),
        PluginHome::Project { path } => format!("project:{path:?}"),
    }
}

/// The source a confirm approves, without the line's outcome: `None` when it approves nothing.
fn granted(source: &SourceReview, plugin: &str) -> Option<String> {
    // A server that is already approved gains only the tools it lacks.
    let only_missing = match source.state {
        SourceState::Approve
        | SourceState::ApproveChanged
        | SourceState::Add
        | SourceState::Replace => false,
        SourceState::AddTools => true,
        SourceState::Approved | SourceState::Missing => return None,
    };
    let kind = match source.kind {
        SourceKind::Cli => "cli",
        SourceKind::Mcp => "mcp",
    };
    let mut line = format!("source approve kind={kind} label={}", word(&source.label));
    if source.kind == SourceKind::Mcp {
        let tools: Vec<String> = source
            .tools
            .iter()
            .filter(|tool| !(only_missing && tool.approved))
            .map(|tool| word(&tool.name))
            .collect();
        if only_missing && tools.is_empty() {
            return None;
        }
        line.push_str(&format!(" tools={}", tools.join(",")));
    }
    line.push_str(&format!(" plugin={}", word(plugin)));
    Some(line)
}

/// Whether `review` is the kind of review `of` asks for. Only such a review gets an offer, so a
/// confirm's audit lines name what its commit does.
fn answers(of: &PluginPreview, review: &PluginReview) -> bool {
    matches!(
        (of, review),
        (
            PluginPreview::Starter { .. } | PluginPreview::Folder { .. },
            PluginReview::Install { .. }
        ) | (PluginPreview::Sources { .. }, PluginReview::Sources { .. })
            | (
                PluginPreview::Uninstall { .. },
                PluginReview::Uninstall { .. }
            )
    )
}

/// The lines of one confirm, built from what was asked and the review it confirmed: each names
/// only what that commit does, with what became of that part. No command, environment name or
/// value is among them.
fn audit_lines(of: &PluginPreview, review: &PluginReview, outcome: &PluginOutcome) -> Vec<String> {
    // What became of the plugin and of the sources. A partial commit can change only one.
    let (plugin, sources_outcome) = match outcome {
        PluginOutcome::Done { .. } => ("done", "done"),
        PluginOutcome::Partial {
            plugin_changed,
            sources_changed,
            ..
        } => {
            let part = |changed| if changed { "partial" } else { "refused" };
            (part(*plugin_changed), part(*sources_changed))
        }
        PluginOutcome::Unknown {} => ("unknown", "unknown"),
        _ => ("refused", "refused"),
    };
    let line = |text: String, outcome: &str| format!("{text} outcome={outcome} origin=user");
    let grants = |sources: &[SourceReview], name: &str| -> Vec<String> {
        sources
            .iter()
            .filter_map(|source| granted(source, name))
            .map(|text| line(text, sources_outcome))
            .collect()
    };
    match review {
        PluginReview::Install {
            target,
            release,
            action,
            sources,
            plugin_hash,
            ..
        } => {
            let mut lines = Vec::new();
            if *action != (InstallAction::UpToDate {}) {
                lines.push(line(
                    format!(
                        "plugin install name={} release={} scope={} hash={}",
                        word(&target.name),
                        word(release),
                        scope(target),
                        word(plugin_hash)
                    ),
                    plugin,
                ));
            }
            // A folder install and a repair approve nothing.
            if matches!(of, PluginPreview::Starter { .. }) && *action != (InstallAction::Repair {})
            {
                lines.extend(grants(sources, &target.name));
            }
            lines
        }
        PluginReview::Sources {
            target, sources, ..
        } => grants(sources, &target.name),
        PluginReview::Uninstall {
            target, release, ..
        } => vec![line(
            format!(
                "plugin uninstall name={} release={} scope={}",
                word(&target.name),
                word(release),
                scope(target)
            ),
            plugin,
        )],
    }
}
