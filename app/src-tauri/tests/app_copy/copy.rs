//! The copy. What it is given:
//!
//! - `COPY_ROOT`, its folder: `home/`, the page in `page/`, and `drive.sock`, which it makes;
//! - `COPY_DAEMON`, the one daemon socket it may know, in that folder;
//! - its standard input: once that ends, so does the copy;
//! - `COPY_ALIVE`, the number of an open file that it holds until it has ended, for whoever waits
//!   for that.
//!
//! It ends by itself, and says why, sooner than it would run with anything but this.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use combine_app::hosts::config::{parse_hosts, Transport};
use objc2::MainThreadMarker;
use objc2_foundation::NSBundle;
use tauri::plugin::TauriPlugin;
use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent, WindowEvent, Wry};

use super::page_files::PageFiles;
use super::{console, drive, guards, place};

pub const ROOT: &str = "COPY_ROOT";
pub const DAEMON: &str = "COPY_DAEMON";
pub const ALIVE: &str = "COPY_ALIVE";
/// Set by this program's own test: what only that may ask for.
pub const FOR_TEST: &str = "COPY_FOR_TEST";
/// Has the test's copy ask for the front before its window has its place.
pub const EARLY: &str = "COPY_ASKS_EARLY";
pub const IDENTIFIERS: &str = "com.squashmerge.combine-copy-";

/// Something isn't as it must be: another host, another folder, a macOS that can't do this.
pub const REFUSED: i32 = 2;
/// A window of it would have been on a screen.
pub const ON_SCREEN: i32 = 3;
/// It was to end, and didn't within [`ENDS_WITHIN`].
pub const HUNG: i32 = 4;
const ENDS_WITHIN: Duration = Duration::from_secs(5);

static APP: OnceLock<AppHandle> = OnceLock::new();
/// Closed by the system when the program has ended, however that comes.
static HELD: OnceLock<OwnedFd> = OnceLock::new();

pub fn end(code: i32, why: &str) -> ! {
    eprintln!("the copy ends: {why}");
    std::process::exit(code)
}

/// What the copy was given, checked.
#[derive(Clone)]
pub struct Given {
    pub root: PathBuf,
    daemon: PathBuf,
    /// Where the app looks for its hosts.
    data: PathBuf,
    pub for_test: bool,
}

pub fn main() -> ! {
    hold_alive();
    end_with_the_caller();
    let (root, daemon) = folder().unwrap_or_else(|why| end(REFUSED, &why));
    let for_test = std::env::var_os(FOR_TEST).is_some();
    let own = NSBundle::mainBundle().bundleIdentifier();
    let own = own.map(|own| own.to_string()).unwrap_or_default();
    if !own.starts_with(IDENTIFIERS) {
        end(REFUSED, &format!("it runs as {own:?}"));
    }
    // The page is read here and not packed in by the compiler, which has the development server's
    // address and so packs none.
    let page = PageFiles::read(&root.join("page")).unwrap_or_else(|why| end(REFUSED, &why));
    let mut context = tauri::generate_context!("tauri.conf.json", test = true);
    context.set_assets(Box::new(page));
    let config = context.config_mut();
    config.identifier = own;
    config.build.dev_url = None;
    for window in &mut config.app.windows {
        window.visible = false;
        window.focus = false;
    }

    guards::put_up();
    let mut builder = tauri::Builder::default()
        .activate_ignoring_other_apps(false)
        .plugin(console::plugin());
    if for_test && std::env::var_os(EARLY).is_some() {
        builder = builder.plugin(asks_early());
    }
    let mut app = combine_app::build(builder, context).expect("the app is built");
    app.set_activation_policy(ActivationPolicy::Prohibited);
    // Tauri makes the window and runs Combine's setup in `run`, so nothing knows a host yet.
    let data = folders(app.handle(), &root, for_test).unwrap_or_else(|why| end(REFUSED, &why));
    let given = Given {
        root,
        daemon,
        data,
        for_test,
    };
    given.check();
    let _ = APP.set(app.handle().clone());
    app.run(move |app, event| {
        let mtm = MainThreadMarker::new().expect("the main thread");
        match &event {
            RunEvent::Ready => {
                place::put(app, mtm);
                drive::serve(app, &given);
            }
            RunEvent::WindowEvent {
                event: WindowEvent::Moved(_) | WindowEvent::Resized(_),
                ..
            } => place::check(mtm),
            RunEvent::MainEventsCleared => place::keep(),
            _ => {}
        }
        combine_app::on_event(app, event);
    });
    std::process::exit(0)
}

impl Given {
    /// Ends the copy unless it knows one host, that of [`DAEMON`]. The file's other parts are the
    /// app's: it writes the host's ID into it.
    pub fn check(&self) {
        if let Err(why) = one_host(&self.data.join("hosts.json"), &self.daemon) {
            end(REFUSED, &why);
        }
    }
}

fn one_host(file: &Path, daemon: &Path) -> Result<(), String> {
    let bytes = fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let hosts = parse_hosts(&bytes).map_err(|error| error.to_string())?;
    match &hosts.hosts[..] {
        [host] if matches!(&host.transport, Transport::Local { socket } if socket == daemon) => {
            Ok(())
        }
        other => Err(format!("its hosts aren't the copy's own daemon: {other:?}")),
    }
}

/// The copy's folder and its daemon's socket. The home folder has to be in it.
fn folder() -> Result<(PathBuf, PathBuf), String> {
    let path = |name: &str| {
        let path = std::env::var_os(name).map(PathBuf::from);
        path.ok_or_else(|| format!("{name} isn't set"))
    };
    let root = path(ROOT)?;
    if !root.is_absolute() || root.canonicalize().ok().as_ref() != Some(&root) {
        return Err(format!("{} is no folder by its own name", root.display()));
    }
    for name in ["HOME", "CFFIXED_USER_HOME"] {
        if path(name)? != root.join("home") {
            return Err(format!("{name} isn't the copy's own"));
        }
    }
    let daemon = path(DAEMON)?;
    if !is_in(&daemon, &root) {
        return Err(format!("{} isn't in the copy's folder", daemon.display()));
    }
    Ok((root, daemon))
}

fn is_in(path: &Path, root: &Path) -> bool {
    use std::path::Component::ParentDir;
    path.starts_with(root) && !path.components().any(|part| part == ParentDir)
}

/// Where the app keeps its data, once it is sure that this and its cache are in the copy's folder.
fn folders(app: &AppHandle, root: &Path, for_test: bool) -> Result<PathBuf, String> {
    let paths = app.path();
    let data = if cfg!(feature = "csp-probe") {
        // That build takes its data from elsewhere, and is no copy of what users have.
        if !for_test {
            return Err("it was built with csp-probe".to_owned());
        }
        let data = std::env::var_os("COMBINE_CSP_PROBE_DATA").map(PathBuf::from);
        data.ok_or("COMBINE_CSP_PROBE_DATA isn't set")?
    } else {
        paths.app_data_dir().map_err(|error| error.to_string())?
    };
    let cache = paths.app_cache_dir().map_err(|error| error.to_string())?;
    for folder in [&data, &cache] {
        if !is_in(folder, root) {
            return Err(format!("it would keep files in {}", folder.display()));
        }
    }
    Ok(data)
}

/// Takes the file of [`ALIVE`]. No program that this one starts gets it.
fn hold_alive() {
    let number = std::env::var(ALIVE)
        .ok()
        .and_then(|it| it.parse::<i32>().ok());
    let Some(number) = number.filter(|number| *number > 2) else {
        end(REFUSED, "COPY_ALIVE names no open file");
    };
    // SAFETY: whoever starts the copy opened this file for it, and nothing else here knows of it.
    let given = File::from(unsafe { OwnedFd::from_raw_fd(number) });
    // The clone is closed in the programs that are started from here, and the first one goes.
    match given.try_clone() {
        Ok(held) => {
            let _ = HELD.set(held.into());
        }
        Err(error) => {
            // It isn't open, so there is nothing to close.
            std::mem::forget(given);
            end(REFUSED, &format!("COPY_ALIVE: {error}"));
        }
    }
}

/// Ends the copy when its standard input ends: whoever started it let go of it, or died.
fn end_with_the_caller() {
    thread::spawn(|| {
        let mut input = io::stdin().lock();
        while !matches!(input.read(&mut [0; 64]), Ok(0) | Err(_)) {}
        let Some(app) = APP.get() else {
            end(REFUSED, "its caller went before it was there");
        };
        eprintln!("the copy ends: its caller is done");
        app.exit(0);
        thread::sleep(ENDS_WITHIN);
        end(HUNG, "it didn't within its time");
    });
}

/// What an app that wants the front would do as soon as it has a window.
fn asks_early() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("copy-asks-early")
        .on_window_ready(|window| {
            let _ = window.show();
            let _ = window.set_focus();
        })
        .build()
}
