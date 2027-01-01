//! The copy. What it is given:
//!
//! - `COPY_ROOT`, its folder: `home/`, the page in `page/`, and `drive.sock`, which it makes;
//! - `COPY_DAEMON`, the one daemon socket it may know, in that folder;
//! - its standard input: once that ends, so does the copy;
//! - `COPY_ALIVE`, the number of an open file that it holds until it has ended, for whoever waits
//!   for that;
//! - `COPY_OUTSIDE` and `COPY_OUTSIDE_HOME`, a file and a folder it must not be able to read, to test
//!   its wall with;
//! - `COPY_SIZE`, such as `1200x800`, and `COPY_SCHEME`, `light` or `dark`, if its window is to have
//!   another size than the app's or another scheme than the Mac's;
//! - `COPY_DECOY`, a port. With that it is no copy: it asks for the port in every way a page can and
//!   ends (`decoy.rs`).
//!
//! It ends by itself, and says why, sooner than it would run with anything but this. Every path it
//! relies on is in its folder, with no link on the way.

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
use tauri::utils::config::WindowConfig;
use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent, Theme, WindowEvent, Wry};

use super::page_files::PageFiles;
use super::{console, decoy, drive, guards, place, wall};

pub const ROOT: &str = "COPY_ROOT";
pub const DAEMON: &str = "COPY_DAEMON";
pub const ALIVE: &str = "COPY_ALIVE";
pub const DECOY: &str = "COPY_DECOY";
pub const SIZE: &str = "COPY_SIZE";
pub const SCHEME: &str = "COPY_SCHEME";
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

/// The same without the exit handlers, which a main thread that hangs may be in.
fn end_by_force(why: &str) -> ! {
    extern "C" {
        fn _exit(code: i32) -> !;
    }
    eprintln!("the copy ends: {why}");
    // SAFETY: it takes any code and ends the program.
    unsafe { _exit(HUNG) }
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
    if let Some(port) = std::env::var_os(DECOY) {
        let port = port.to_str().and_then(|port| port.parse().ok());
        let port = port.unwrap_or_else(|| end(REFUSED, "COPY_DECOY is no port"));
        let (root, _) = folder().unwrap_or_else(|why| end(REFUSED, &why));
        decoy::ask(&root, port);
    }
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
    // The test's small page asks for nothing outside, and its bundle can't set up this Mac.
    if !(for_test && page.is_the_tests()) || has_resources() {
        if let Some(why) = wall::missing() {
            let only = "only the test's page and bundle run without a wall";
            end(REFUSED, &format!("{only}: {why}"));
        }
    }
    let mut context = tauri::generate_context!("tauri.conf.json", test = true);
    context.set_assets(Box::new(page));
    let config = context.config_mut();
    config.identifier = own;
    config.build.dev_url = None;
    for window in &mut config.app.windows {
        window.visible = false;
        window.focus = false;
        looks(window).unwrap_or_else(|why| end(REFUSED, &why));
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
            RunEvent::MainEventsCleared => place::keep(mtm),
            _ => {}
        }
        combine_app::on_event(app, event);
    });
    std::process::exit(0)
}

/// The size and the scheme it was asked for.
fn looks(window: &mut WindowConfig) -> Result<(), String> {
    let asked = |name: &str| std::env::var(name).ok();
    if let Some(size) = asked(SIZE) {
        let sides = size.split_once('x').and_then(|(width, height)| {
            Some((width.parse::<u16>().ok()?, height.parse::<u16>().ok()?))
        });
        let (width, height) = sides.ok_or_else(|| format!("{SIZE} is {size:?}"))?;
        (window.width, window.height) = (width.into(), height.into());
    }
    window.theme = match asked(SCHEME).as_deref() {
        None => None,
        Some("light") => Some(Theme::Light),
        Some("dark") => Some(Theme::Dark),
        Some(other) => return Err(format!("{SCHEME} is {other:?}")),
    };
    Ok(())
}

impl Given {
    /// Ends the copy unless it knows one host, that of [`DAEMON`]. The file's other parts are the
    /// app's: it writes the host's ID into it.
    ///
    /// The app reads the file again by itself. Nobody else writes in the copy's folder, which only
    /// this account can open, and what could is for the wall to keep out.
    pub fn check(&self) {
        let file = self.data.join("hosts.json");
        let checked = is_own(&file, &self.root)
            .and_then(|()| is_own(&self.daemon, &self.root))
            .and_then(|()| one_host(&file, &self.daemon));
        if let Err(why) = checked {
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

/// The copy's folder and its daemon's socket. The home folder and the page have to be in it.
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
    // The app would take the look of its window from there, home folder or not.
    if std::env::var_os("HERDR_APP_HOME").is_some() {
        return Err("HERDR_APP_HOME is set".to_owned());
    }
    let daemon = path(DAEMON)?;
    // All that the app reads and writes. Below home that is its data, its cache and the look of
    // herdr's app in .config. A build with csp-probe has its data and its result in the last two.
    let of_probe = ["COMBINE_CSP_PROBE_DATA", "COMBINE_CSP_PROBE_OUT"];
    let of_probe = of_probe.iter().filter_map(|name| path(name).ok());
    let own = [root.join("home"), root.join("page"), daemon.clone()];
    for path in own.into_iter().chain(of_probe) {
        is_own(&path, &root)?;
        has_no_links(&path)?;
    }
    Ok((root, daemon))
}

/// Whether `path` is in the copy's folder, also once every link is followed. Of one that isn't there
/// yet this holds for the folder it would be in.
fn is_own(path: &Path, root: &Path) -> Result<(), String> {
    use std::path::Component::ParentDir;
    let not = |why: &str| Err(format!("{} {why}", path.display()));
    if !path.starts_with(root) || path.components().any(|part| part == ParentDir) {
        return not("isn't in the copy's folder");
    }
    let look = || {
        // A link to nothing is there too.
        let there = path.ancestors().find(|at| at.symlink_metadata().is_ok());
        there.map(|at| (at, at.canonicalize()))
    };
    let seen = match look() {
        // It went between the two looks, as a daemon's socket may, or it is a link to nothing.
        Some((_, Err(error))) if error.kind() == io::ErrorKind::NotFound => look(),
        seen => seen,
    };
    match seen {
        Some((at, Ok(real))) if at.starts_with(root) && real == at => Ok(()),
        _ => not("is behind a link"),
    }
}

/// Whether nothing in a folder is a link. One that isn't there has none, and neither has a file.
///
/// The copy's daemon shares the home folder, so what is there may go meanwhile, and nothing that a
/// copy runs may put a link in it.
fn has_no_links(folder: &Path) -> Result<(), String> {
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        if !folder.is_dir() {
            continue;
        }
        let failed = |error: io::Error| format!("{}: {error}", folder.display());
        let entries = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries.map_err(failed)?,
        };
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_symlink() {
                return Err(format!("{} is a link", entry.path().display()));
            }
            if kind.is_dir() {
                left.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Whether the bundle has anything but the program, such as the daemon it could install.
fn has_resources() -> bool {
    let program = std::env::current_exe().ok();
    let contents = program.as_deref().and_then(|it| it.parent()?.parent());
    contents.is_none_or(|contents| contents.join("Resources").exists())
}

/// Where the app keeps its data, once it is sure that this and its cache are in the copy's folder.
fn folders(app: &AppHandle, root: &Path, for_test: bool) -> Result<PathBuf, String> {
    let paths = app.path();
    let (data, cache) = if cfg!(feature = "csp-probe") {
        // That build takes its data from elsewhere, and is no copy of what users have.
        if !for_test {
            return Err("it was built with csp-probe".to_owned());
        }
        let data = std::env::var_os("COMBINE_CSP_PROBE_DATA").map(PathBuf::from);
        let data = data.ok_or("COMBINE_CSP_PROBE_DATA isn't set")?;
        let cache = data.join("cache");
        (data, cache)
    } else {
        let failed = |error: tauri::Error| error.to_string();
        (
            paths.app_data_dir().map_err(failed)?,
            paths.app_cache_dir().map_err(failed)?,
        )
    };
    for folder in [&data, &cache] {
        is_own(folder, root)?;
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
        loop {
            match input.read(&mut [0; 64]) {
                Ok(0) => break,
                Err(error) if error.kind() != io::ErrorKind::Interrupted => {
                    // Then nobody could end it any more.
                    end(REFUSED, &format!("its standard input: {error}"));
                }
                _ => {}
            }
        }
        let Some(app) = APP.get() else {
            end(REFUSED, "its caller went before it was there");
        };
        eprintln!("the copy ends: its caller is done");
        app.exit(0);
        thread::sleep(ENDS_WITHIN);
        end_by_force("it didn't within its time");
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
