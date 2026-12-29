//! Tauri commands for setting up this Mac: they join the setup with the hosts. The page gives only
//! the ID of the plan it showed.

use std::path::Path;
use std::sync::mpsc::Receiver;

use combine_protocol::HostId;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use crate::hosts::config::StoreError;
use crate::hosts::model::ConnectionState;
use crate::hosts::service::HostsService;
use crate::hosts::this_mac;
use crate::setup::archive::{release_name, Archive};
use crate::setup::helper;
use crate::setup::model::{Host, SetupState};
use crate::setup::service::{Joined, Places, SetupService, SetupSink, ThisMac};
use crate::state::license_notice::LicenseNotice;

/// The event the webview listens on for every new state of the setup.
pub const SETUP_EVENT: &str = "setup-changed";

/// The app menu's **Set up this Mac** was chosen. Only macOS has that menu.
#[cfg(any(target_os = "macos", test))]
pub const SETUP_REQUESTED_EVENT: &str = "setup-requested";

/// Has the page open Set up this Mac, in front of other windows.
#[cfg(target_os = "macos")]
pub fn request<R: Runtime>(app: &AppHandle<R>) {
    super::quit::bring_forward(app);
    if let Err(err) = app.emit(SETUP_REQUESTED_EVENT, ()) {
        eprintln!("could not emit {SETUP_REQUESTED_EVENT}: {err}");
    }
}

struct TauriSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> SetupSink for TauriSink<R> {
    fn publish(&self, state: &SetupState) {
        if let Err(err) = self.0.emit(SETUP_EVENT, state) {
            eprintln!("could not emit {SETUP_EVENT}: {err}");
        }
    }
}

pub(super) struct HostsMac<R: Runtime>(pub(super) AppHandle<R>);

impl<R: Runtime> HostsMac<R> {
    fn hosts(&self) -> State<'_, HostsService> {
        self.0.state()
    }
}

/// The error with its detail.
fn why(error: StoreError) -> String {
    match error.detail() {
        Some(detail) => format!("{error}: {detail}"),
        None => error.to_string(),
    }
}

impl<R: Runtime> ThisMac for HostsMac<R> {
    fn is_connected(&self, id: Option<&str>) -> bool {
        let hosts = self.hosts();
        let is_local = hosts.is_local();
        hosts.snapshot().hosts.iter().any(|host| {
            matches!(host.connection, ConnectionState::Connected)
                && (host.host_id.as_ref())
                    .is_some_and(|host| Some(host.0.as_str()) == id || is_local(host))
        })
    }

    fn may_add(&self) -> Result<(), String> {
        self.hosts().may_add_this_mac().map_err(why)
    }

    fn add(&self, host: &Host) -> Result<Joined, String> {
        let hosts = self.hosts();
        let id = HostId(host.id.clone());
        let added = hosts
            .add_this_mac(&this_mac::computer_name(), &host.socket, &id)
            .map_err(why)?;
        match added {
            this_mac::ThisMac::Added(host) => Ok(Joined {
                name: host.name,
                already: false,
            }),
            this_mac::ThisMac::Listed { name } => {
                // One that gave up tries again now that its daemon answers.
                hosts.retry(&name).map_err(|e| e.to_string())?;
                Ok(Joined {
                    name,
                    already: true,
                })
            }
            this_mac::ThisMac::OtherId { name, recorded } => Err(format!(
                "host \"{name}\" in hosts.json has this Mac's socket, but another host ID ({})",
                recorded.0
            )),
        }
    }
}

/// The archive that the app carries for its own version and architecture, on a Mac.
fn archive(resources: &Path) -> Option<Archive> {
    let target = match std::env::consts::ARCH {
        _ if !cfg!(target_os = "macos") => return None,
        "aarch64" => "aarch64-apple-darwin",
        "x86_64" => "x86_64-apple-darwin",
        _ => return None,
    };
    let version = env!("CARGO_PKG_VERSION");
    let name = format!("{}.tar.gz", release_name(version, target));
    let path = resources.join("daemon").join(name);
    path.is_file().then(|| Archive {
        path,
        version: version.to_owned(),
        target: target.to_owned(),
    })
}

/// The daemon archive in this app, if it carries one. The menu asks too, and is built before Tauri
/// has the state that `app.path().resource_dir()` reads, so this finds the folder without it.
pub fn own_archive<R: Runtime>(app: &AppHandle<R>) -> Option<Archive> {
    let env = tauri::Env::default();
    let resources = tauri::utils::platform::resource_dir(app.package_info(), &env).ok()?;
    archive(&resources)
}

/// Starts the setup's service, once the app manages its [`HostsService`]. `connections` comes from
/// the hosts' sink.
pub fn start<R: Runtime>(
    app: &AppHandle<R>,
    data_dir: &Path,
    cache_dir: &Path,
    connections: Receiver<()>,
) -> SetupService {
    let places = Places {
        archive: own_archive(app),
        cache: cache_dir.join("setup"),
        data: data_dir.to_owned(),
        tar: "/usr/bin/tar".into(),
        env: helper::environment(),
    };
    SetupService::start(
        places,
        Box::new(HostsMac(app.clone())),
        Box::new(TauriSink(app.clone())),
        connections,
    )
}

/// Returns the setup's state; each later one comes as an event.
#[tauri::command]
pub fn setup_state(service: State<'_, SetupService>) -> SetupState {
    service.state()
}

/// Looks at this Mac for a plan. It changes nothing.
#[tauri::command]
pub fn plan_setup(service: State<'_, SetupService>) -> Result<(), String> {
    service.look()
}

/// The user chose the plan `id`. Its page shows Combine's license, so the license's notice is not
/// due any more.
#[tauri::command]
pub async fn run_setup<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), String> {
    app.state::<SetupService>().run(&id)?;
    // The file's lock can be held, so on a worker, and nothing waits for it.
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(err) = app.state::<LicenseNotice>().close() {
            eprintln!("combine: could not remember that the license notice was closed: {err}");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::{json, Value};

    use super::*;
    use crate::setup::model::{During, Finding, Line, Now, Plan, Progress, Step, StepState};

    /// Tauri builds the menu before most of its own state is there, and asking for that ends the app.
    /// A real menu needs the main thread (tests/starts_mac), so this one stops once it has asked.
    #[test]
    fn the_menu_can_ask_for_the_archive() {
        let (asked, answer) = std::sync::mpsc::channel();
        let built = tauri::test::mock_builder()
            .menu(move |app| {
                asked.send(own_archive(app).is_some()).unwrap();
                Err(tauri::Error::UnknownPath)
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()));
        assert!(built.is_err());
        assert_eq!(answer.recv(), Ok(false), "a test's program carries none");
    }

    #[test]
    fn event_and_states_match_the_ipc_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../web/test/fixtures/ipc-contract.json"))
                .unwrap();
        assert_eq!(contract["setupEvent"], SETUP_EVENT);
        assert_eq!(contract["setupRequestedEvent"], SETUP_REQUESTED_EVENT);
        let line = json!({
            "type": "plan", "id": "p1", "plan": "set_up", "version": "0.3.0",
            "target": "aarch64-apple-darwin", "steps": ["programs", "host"], "found": [],
            "herdr_core": {"installed": {"path": "/opt/hc", "version": "0.9.1"}},
            "log": ["started"],
        });
        let Line::Plan(plan) = serde_json::from_value(line).unwrap() else {
            panic!("a plan");
        };
        let bundled = Plan {
            herdr_core: Some(crate::setup::model::HerdrCore::Bundled),
            log: Vec::new(),
            host: Some(Host {
                socket: "/home/combined.sock".into(),
                id: "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c".into(),
            }),
            combine: Some("/home/combine".into()),
            ..plan.clone()
        };
        let mut finding = Finding::new("locked", "Another setup runs.");
        finding.command = Some("rmdir lock".into());
        let found = vec![finding];
        let combine = Some(PathBuf::from("/home/combine"));
        let states = [
            Now::Unavailable,
            Now::Idle,
            Now::Looking,
            Now::IsSetUp,
            Now::Planned {
                plan,
                changed: false,
            },
            Now::Running {
                plan: bundled,
                steps: vec![Progress {
                    step: Step::Programs,
                    state: StepState::Running,
                }],
                output: vec!["copied".into()],
            },
            Now::Added {
                name: "Studio".into(),
                already: false,
                combine: combine.clone(),
                found: Vec::new(),
            },
            Now::NotAdded {
                why: "hosts.json changed".into(),
                combine,
                found: Vec::new(),
            },
            Now::Failed {
                during: During::Look,
                step: None,
                steps: Vec::new(),
                found: vec![Finding::new("archive", "The disk is full.")],
                log: Vec::new(),
            },
            Now::Failed {
                during: During::Run,
                step: Some(Step::Start),
                steps: [
                    (Step::Programs, StepState::Done),
                    (Step::HerdrCore, StepState::MayStillRun),
                    (Step::Start, StepState::Failed),
                    (Step::Host, StepState::NotStarted),
                ]
                .map(|(step, state)| Progress { step, state })
                .into(),
                found,
                log: vec!["no".into()],
            },
        ];
        let states: Vec<SetupState> = (1..)
            .zip(states)
            .map(|(revision, now)| SetupState { revision, now })
            .collect();
        assert_eq!(
            serde_json::to_value(states).unwrap(),
            contract["setupStates"]
        );
    }

    #[test]
    fn the_archive_is_the_one_of_this_build() {
        let dir = combined::testing::ShortTempDir::new();
        let daemon = dir.path().join("daemon");
        std::fs::create_dir(&daemon).unwrap();
        assert_eq!(archive(dir.path()), None);
        let of = |version: &str| {
            let target = format!("{}-apple-darwin", std::env::consts::ARCH);
            daemon.join(format!("{}.tar.gz", release_name(version, &target)))
        };
        std::fs::write(of("0.0.1"), "").unwrap();
        assert_eq!(archive(dir.path()), None, "another version's");
        let own = of(env!("CARGO_PKG_VERSION"));
        std::fs::write(&own, "").unwrap();
        let expected = cfg!(target_os = "macos").then_some(own);
        assert_eq!(archive(dir.path()).map(|archive| archive.path), expected);
    }
}
