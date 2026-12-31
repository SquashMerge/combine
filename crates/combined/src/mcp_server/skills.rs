//! The built-in skills: how-to text for Combine's tools, held in the binary and served through
//! `skills/list`, `skills/get` and the resource set (the MCP Skills extension). There is no file
//! I/O, and only these five skills are served.
//!
//! Nothing here builds a JSON tree. The catalog is computed once from the same bytes
//! `resources/read` returns, so a digest or size can't drift from what is served.

use std::sync::OnceLock;

use combine_protocol::JsonRpcMessage;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::era::{Caching, Era};
use super::jsonrpc::{
    clip, error_reply, quoted, result_reply, INVALID_PARAMS, SERDE_TEXT_MAX, URI_TEXT_MAX,
};
use super::resources::{self, StaticResource};
use crate::core::{RecordType, RecordTypeRegistry};
use crate::model::ContentHash;

const MARKDOWN: &str = "text/markdown";
const SCHEMA: &str = "application/json";

/// One file of a skill: its path under the skill, its MIME type and its text.
struct SkillFile {
    path: &'static str,
    mime_type: &'static str,
    text: &'static str,
}

/// One skill. `SKILL.md` is always `files[0]`, and `name` and `description` are its frontmatter;
/// a test checks them against a YAML parse of the file.
struct Skill {
    path: &'static str,
    name: &'static str,
    description: &'static str,
    files: &'static [SkillFile],
}

const fn schema_file(path: &'static str, text: &'static str) -> SkillFile {
    SkillFile {
        path,
        mime_type: SCHEMA,
        text,
    }
}

static PANELS: [SkillFile; 1] = [SkillFile {
    path: "SKILL.md",
    mime_type: MARKDOWN,
    text: include_str!("skills/panels/SKILL.md"),
}];

static LOADERS: [SkillFile; 14] = [
    SkillFile {
        path: "SKILL.md",
        mime_type: MARKDOWN,
        text: include_str!("skills/loaders/SKILL.md"),
    },
    schema_file("references/row.json", RecordType::Row.schema_text()),
    schema_file("references/issue.json", RecordType::Issue.schema_text()),
    schema_file(
        "references/pull_request.json",
        RecordType::PullRequest.schema_text(),
    ),
    schema_file("references/check.json", RecordType::Check.schema_text()),
    schema_file("references/log.json", RecordType::Log.schema_text()),
    schema_file("references/series.json", RecordType::Series.schema_text()),
    schema_file(
        "references/issue_detail.json",
        RecordType::IssueDetail.schema_text(),
    ),
    schema_file(
        "references/pull_request_detail.json",
        RecordType::PullRequestDetail.schema_text(),
    ),
    schema_file("references/diff.json", RecordType::Diff.schema_text()),
    schema_file("references/object.json", RecordType::Object.schema_text()),
    schema_file("references/page.json", RecordType::Page.schema_text()),
    schema_file(
        "references/envelope.json",
        RecordTypeRegistry::ENVELOPE_SCHEMA_TEXT,
    ),
    SkillFile {
        path: "references/streaming.md",
        mime_type: MARKDOWN,
        text: include_str!("skills/loaders/references/streaming.md"),
    },
];

static SPACE_EVENTS: [SkillFile; 1] = [SkillFile {
    path: "SKILL.md",
    mime_type: MARKDOWN,
    text: include_str!("skills/space-events/SKILL.md"),
}];

static PLUGINS: [SkillFile; 3] = [
    SkillFile {
        path: "SKILL.md",
        mime_type: MARKDOWN,
        text: include_str!("skills/plugins/SKILL.md"),
    },
    SkillFile {
        path: "references/view-language.md",
        mime_type: MARKDOWN,
        text: include_str!("skills/plugins/references/view-language.md"),
    },
    SkillFile {
        path: "references/pages.md",
        mime_type: MARKDOWN,
        text: include_str!("skills/plugins/references/pages.md"),
    },
];

static WEB_PAGES: [SkillFile; 1] = [SkillFile {
    path: "SKILL.md",
    mime_type: MARKDOWN,
    text: include_str!("skills/web-pages/SKILL.md"),
}];

/// The shipped skills, in catalog order.
static SKILLS: [Skill; 5] = [
    Skill {
        path: "combine/panels",
        name: "panels",
        description: "Show Mermaid diagrams and Markdown notes as Combine panels next to this terminal, fix a failed diagram with update_panel until it is validated, and show supported records as a table, log, chart or labelled fields in a window over the app. Detail and diff types have no default records view. Use it to draw a diagram, keep a note beside the code, show data, repair, place or remove a panel, or answer a prompt that starts with [combine request], which is the user asking about a panel. Also use it to register something the user has to do in the Combine Tracker, or when a prompt starts with start item or answer to item.",
        files: &PANELS,
    },
    Skill {
        path: "combine/loaders",
        name: "loaders",
        description: "Write and test a Combine loader, an ES module whose load(ctx) returns records of a shipped record type, with run_loader and the CLI sources list_sources shows. Use it to fetch data for a plugin panel or to check a loader before it ships.",
        files: &LOADERS,
    },
    Skill {
        path: "combine/space-events",
        name: "space-events",
        description: "Emit, list and receive events on this terminal's Combine space event bus with emit_event, list_event_topics and subscribe_events. Use it to signal other agents, or to have matching events delivered to you. Event payloads are untrusted data.",
        files: &SPACE_EVENTS,
    },
    Skill {
        path: "combine/plugins",
        name: "plugins",
        description: "Write a Combine plugin (plugin.json, panel types, loaders, parameters and space settings), install it with combine plugin install, and make its panels with create_panel, which the app draws as tables, logs or charts. Use it to turn a tested loader into a panel type a project can reuse.",
        files: &PLUGINS,
    },
    Skill {
        path: "combine/web-pages",
        name: "web-pages",
        description: "Make a web page as a Combine panel, with your own HTML, CSS and JavaScript files in the project. Create it with create_panel and renderer web, write its files in the folder the answer names, and list every site it may reach. Use it when a diagram, a note or records can't show what the user needs, such as an interactive explainer, a small tool or a custom dashboard.",
        files: &WEB_PAGES,
    },
];

/// The skills as `skills/list` and `skills/get` answer, and their files as `resources/*` do.
pub(super) struct Catalog {
    skills: Vec<CatalogSkill>,
    resources: Vec<StaticResource>,
}

struct CatalogSkill {
    uri: String,
    /// The skill's entry as JSON text.
    entry: String,
}

impl Catalog {
    /// Every file of every skill, in catalog order.
    pub(super) fn resources(&self) -> &[StaticResource] {
        &self.resources
    }
}

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// The catalog, built on first use.
pub(super) fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| build(&SKILLS))
}

fn digest(text: &str) -> String {
    format!(
        "sha256:{}",
        ContentHash(Sha256::digest(text.as_bytes()).into()).to_hex()
    )
}

fn build(skills: &'static [Skill]) -> Catalog {
    let mut catalog = Catalog {
        skills: Vec::with_capacity(skills.len()),
        resources: Vec::new(),
    };
    for skill in skills {
        let uri = format!("skill://{}/SKILL.md", skill.path);
        let mut files = Vec::with_capacity(skill.files.len());
        for (at, file) in skill.files.iter().enumerate() {
            let file_uri = format!("skill://{}/{}", skill.path, file.path);
            files.push(format!(
                r#"{{"uri":{},"digest":{},"size":{}}}"#,
                quoted(&file_uri),
                quoted(&digest(file.text)),
                file.text.len()
            ));
            let (name, description) = if at == 0 {
                (skill.name, Some(skill.description))
            } else {
                (file.path.rsplit('/').next().unwrap_or(file.path), None)
            };
            catalog.resources.push(StaticResource {
                uri: file_uri,
                name,
                description,
                mime_type: file.mime_type,
                text: file.text,
            });
        }
        let entry = format!(
            r#"{{"uri":{},"frontmatter":{{"name":{},"description":{}}},"resources":[{}]}}"#,
            quoted(&uri),
            quoted(skill.name),
            quoted(skill.description),
            files.join(",")
        );
        catalog.skills.push(CatalogSkill { uri, entry });
    }
    catalog
}

#[derive(Deserialize)]
struct ListParams<'a> {
    #[serde(borrow, default)]
    cursor: Option<&'a RawValue>,
}

/// The `skills/list` result: one page. A cursor, other than `null`, is refused.
pub(super) fn list_result(id: &str, params: Option<&RawValue>) -> JsonRpcMessage {
    if let Some(params) = params.filter(|p| p.get().trim_start().starts_with('{')) {
        match serde_json::from_str::<ListParams<'_>>(params.get()) {
            Ok(ListParams { cursor: None }) => {}
            Ok(ListParams { cursor: Some(_) }) => {
                return error_reply(
                    Some(id),
                    INVALID_PARAMS,
                    "Invalid params: skills/list has one page and takes no cursor",
                );
            }
            Err(error) => {
                return error_reply(
                    Some(id),
                    INVALID_PARAMS,
                    &format!(
                        "Invalid params: {}",
                        clip(&error.to_string(), SERDE_TEXT_MAX)
                    ),
                );
            }
        }
    }
    let entries: Vec<&str> = catalog()
        .skills
        .iter()
        .map(|skill| skill.entry.as_str())
        .collect();
    let body = format!(r#"{{"skills":[{}]}}"#, entries.join(","));
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Static))
}

/// The `skills/get` result: the entry of the skill whose `SKILL.md` has this URI.
pub(super) fn get_result(id: &str, params: Option<&RawValue>) -> JsonRpcMessage {
    let uri = match resources::uri_param(id, params) {
        Ok(uri) => uri,
        Err(reply) => return reply,
    };
    let Some(skill) = catalog().skills.iter().find(|skill| skill.uri == uri) else {
        return error_reply(
            Some(id),
            INVALID_PARAMS,
            &format!("No skill is served at {}", clip(&uri, URI_TEXT_MAX)),
        );
    };
    let body = format!(r#"{{"skill":{}}}"#, skill.entry);
    result_reply(Some(id), &Era::Modern.result(&body, Caching::Static))
}
