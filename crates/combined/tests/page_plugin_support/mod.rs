#![allow(dead_code)]
//! Test support for the pages of plugins: a daemon on real project folders, a trust the test sets
//! by hand, and one panel whose type draws a page.

use std::fs;
use std::sync::Arc;
use std::time::Instant;

use combine_protocol::PageChanged;
use combined::adapters::fs::file_store::FsFileStore;
use combined::model::{Scope, SpaceId};
use combined::ports::{HostTrust as _, PageDataStore, PageFiles};
use combined::testing::{
    FixedHostTrust, HeldLoaderEngine, PanelServer, PanelServerConfig, ANSWER_WAIT,
};
use serde_json::json;

use crate::mcp_support::wire_options;
use crate::page_support::{App, Project};

/// The panel type most tests use.
pub const ITEMS: &str = "acme@1/items";
pub const INDEX: &str = "<h1>items</h1>";
pub const SCRIPT: &str = "combine.data();";

/// The files of the plugin `name`, whose types `items` and `others` each draw a page. `loader` is
/// a line of its loader, so that a release can differ in nothing of its pages.
pub fn plugin(name: &str, release: &str, loader: &str) -> Vec<(String, String)> {
    let site = json!({
        "type": "object", "additionalProperties": false, "properties": {
            "site": {"type": "string", "x-combine-setting": "acme.site"}}});
    let manifest = json!({
        "version": 1, "name": name, "release": release,
        "panels": {
            "items": {
                "title": "Items", "page": "pages/items", "loader": "l.js", "params": site,
                "selects": ["item"], "follows": ["day"], "without_pages": "rows"},
            "others": {"title": "Others", "page": "pages/others", "loader": "l.js"},
            "rows": {
                "title": "Rows", "produces": "combine/row@1", "loader": "l.js",
                "columns": [{"id": "a", "label": "A", "type": "text"}]}}});
    let loader = format!("// {loader}\nexport default function load(ctx) {{ return []; }}");
    [
        ("plugin.json", manifest.to_string()),
        ("l.js", loader),
        ("pages/items/index.html", INDEX.to_owned()),
        ("pages/items/js/app.js", SCRIPT.to_owned()),
        ("pages/others/index.html", "<h1>others</h1>".to_owned()),
    ]
    .map(|(path, text)| (path.to_owned(), text))
    .to_vec()
}

pub struct PluginRig {
    pub server: PanelServer,
    pub trust: Arc<FixedHostTrust>,
    pub project: Project,
}

impl PluginRig {
    pub fn new() -> PluginRig {
        PluginRig::with(None, None)
    }

    pub fn with(
        page_data: Option<Arc<dyn PageDataStore>>,
        page_files: Option<Arc<dyn PageFiles>>,
    ) -> PluginRig {
        combined::core::allow_page_types();
        let trust = Arc::new(FixedHostTrust::new());
        let server = PanelServer::start(PanelServerConfig {
            served: Some(Arc::new(FsFileStore::new())),
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(HeldLoaderEngine::new())),
            page_data,
            page_files,
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        server.spawn_terminal();
        let space = server.space.clone();
        PluginRig {
            server,
            trust,
            project: Project { space },
        }
    }

    /// Another project with a terminal, which makes it a space.
    pub fn second_project(&self) -> Project {
        let at = self.server.dir.path().join("second");
        fs::create_dir_all(at.join(".git")).unwrap();
        let at = at.canonicalize().unwrap();
        self.server.spawn_terminal_in(&at);
        Project {
            space: SpaceId(at.to_str().unwrap().to_owned()),
        }
    }

    /// Installs these files for every project, and answers the plugin's hash.
    pub fn install(&self, files: &[(String, String)]) -> String {
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        self.trust.install(Scope::Host, &files)
    }

    /// Writes the panel's file, as a checkout does.
    pub fn declare(&self, reference: &str) {
        self.declare_as(reference, "Items");
    }

    pub fn declare_as(&self, reference: &str, title: &str) {
        let text = json!({"version": 1, "plugin": reference, "title": title});
        fs::create_dir_all(self.project.panel()).unwrap();
        fs::write(self.project.panel().join("panel.json"), text.to_string()).unwrap();
    }

    /// Writes a file in the project's `.workspace`.
    pub fn write(&self, path: &str, text: &str) {
        let at = std::path::Path::new(&self.project.space.0).join(".workspace");
        fs::write(at.join(path), text).unwrap();
    }

    pub fn app(&self) -> App {
        App::open(&self.server.socket, &self.project)
    }

    /// Approves what the panel would run now, once that isn't what was approved before.
    pub fn approve(&self, app: &mut App) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let file = self.trust.current().file;
            if let Some(now) = app.manifest() {
                let hash = &now.manifest_hash;
                if file.approval(hash).is_none() {
                    let settings = now.params.into_iter();
                    let settings = settings.filter_map(|p| Some((p.setting?, p.value)));
                    let settings = settings.collect();
                    let space = &self.project.space.0;
                    self.trust
                        .approve(hash, space, crate::page_support::PAGE, settings);
                    return;
                }
            }
            assert!(Instant::now() < deadline, "nothing new to approve");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Installs the plugin, and approves a panel that draws `items`.
    pub fn opened(&self, app: &mut App) -> PageChanged {
        self.install(&plugin("acme", "1.0.0", "one"));
        self.declare(ITEMS);
        self.approve(app);
        allowed(app)
    }
}

/// The next time the page may run. The app asks as that page from then on.
pub fn allowed(app: &mut App) -> PageChanged {
    let now = app.notice(|page| page.allowed);
    assert!(now.version.is_some() && now.key.is_some() && now.edition.is_some());
    app.edition.clone_from(&now.edition);
    now
}

/// The next time the page may not run, which names the page that ran.
pub fn denied(app: &mut App) -> PageChanged {
    app.notice(|page| !page.allowed && page.version.is_some())
}
