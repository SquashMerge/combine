//! The app starts: Combine's own builder with its real menu and setup, up to its first window.
//! Its own program, since macOS wants a menu on the main thread.
//!
//! It runs as an app of its own, from a bundle in a folder that is deleted: with another bundle
//! identifier, a home folder of its own and no hosts. So it never meets Combine's data or a daemon.
//! Its window is never shown and it never comes to the front.
//!
//! Like pages_mac it needs the account logged in at the Mac's screen, and is ignored for others.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("the app's menu is tested on macOS only");
    println!("\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::process::{Command, ExitStatus};
    use std::thread;
    use std::time::{Duration, Instant};

    use combined::testing::ShortTempDir;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSBundle;
    use tauri::{ActivationPolicy, AppHandle, Manager, RunEvent};

    const TEST: &str = "the_app_starts";
    /// Set for the program in the bundle. It names the file that says how far the app came.
    const STARTED: &str = "STARTS_MAC_STARTED";
    const IDENTIFIER: &str = "com.squashmerge.combine-start-test";
    const LIMIT: Duration = Duration::from_secs(60);

    pub fn main() {
        if let Some(started) = std::env::var_os(STARTED) {
            start(Path::new(&started).to_owned());
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut names = args.iter().filter(|arg| !arg.starts_with('-')).peekable();
        let is_asked = names.peek().is_none() || names.any(|name| TEST.contains(name.as_str()));
        if args.iter().any(|arg| arg == "--list") {
            println!("{TEST}: test");
        } else if !is_asked || args.iter().any(|arg| arg == "--ignored") {
            print_result("ok", [0, 0, 0, 1]);
        } else if !has_window_session() {
            println!("test {TEST} ... ignored, this account isn't logged in at the screen");
            say_not_run();
            print_result("ok", [0, 0, 1, 0]);
        } else if let Err(why) = the_app_starts() {
            println!("test {TEST} ... FAILED\n{why}");
            print_result("FAILED", [0, 1, 0, 0]);
            std::process::exit(101);
        } else {
            println!("test {TEST} ... ok");
            print_result("ok", [1, 0, 0, 0]);
        }
    }

    /// Starts this program as an app from a bundle, and waits until it has ended itself.
    fn the_app_starts() -> Result<(), String> {
        let temp = ShortTempDir::new();
        // Tauri finds no resources for a program that is reached through a link, as /tmp is.
        let home = temp.path().canonicalize().expect("the folder");
        let contents = home.join("Start.app/Contents");
        let program = contents.join("MacOS/starts_mac");
        fs::create_dir_all(contents.join("MacOS")).expect("a folder");
        fs::write(contents.join("Info.plist"), include_bytes!("Info.plist")).expect("its facts");
        fs::copy(std::env::current_exe().expect("this program"), &program).expect("a copy");
        // Only that it is there counts for the menu. Nobody asks for a setup here.
        let daemon = contents.join("Resources/daemon");
        fs::create_dir_all(&daemon).expect("a folder");
        let arch = std::env::consts::ARCH;
        let version = env!("CARGO_PKG_VERSION");
        fs::write(
            daemon.join(format!("combined-{version}-{arch}-apple-darwin.tar.gz")),
            b"",
        )
        .expect("an archive");

        let started = home.join("started");
        let mut app = Command::new(&program)
            .env_clear()
            .env("HOME", &home)
            .env("CFFIXED_USER_HOME", &home)
            .env("TMPDIR", &home)
            .env("PATH", "/usr/bin:/bin")
            // What a build with csp-probe wants to know.
            .env("COMBINE_CSP_PROBE_OUT", home.join("probe.json"))
            .env("COMBINE_CSP_PROBE_DATA", home.join("probe"))
            .env(STARTED, &started)
            .spawn()
            .expect("the app");
        let end = Instant::now() + LIMIT;
        let status: Option<ExitStatus> = loop {
            match app.try_wait().expect("its status") {
                Some(status) => break Some(status),
                None if Instant::now() > end => break None,
                None => thread::sleep(Duration::from_millis(50)),
            }
        };
        if status.is_none() {
            let _ = app.kill();
            let _ = app.wait();
        }
        let said = fs::read_to_string(&started).unwrap_or_default();
        match status {
            Some(status) if status.success() && said == "ok" => Ok(()),
            Some(status) => Err(format!("the app ended with {status}, and said {said:?}")),
            None => Err(format!(
                "the app didn't end in {LIMIT:?}, and said {said:?}"
            )),
        }
    }

    /// The app, in the bundle. It never returns.
    fn start(started: std::path::PathBuf) -> ! {
        let own = NSBundle::mainBundle().bundleIdentifier();
        assert_eq!(own.map(|own| own.to_string()).as_deref(), Some(IDENTIFIER));
        let mut context = tauri::generate_context!("tauri.conf.json", test = true);
        let config = context.config_mut();
        config.identifier = IDENTIFIER.to_owned();
        // Somebody's development server could answer there.
        config.build.dev_url = None;
        for window in &mut config.app.windows {
            window.visible = false;
            window.focus = false;
        }
        let builder = tauri::Builder::default().activate_ignoring_other_apps(false);
        let mut app = combine_app::build(builder, context).expect("the app is built");
        app.set_activation_policy(ActivationPolicy::Prohibited);
        app.run(move |app, event| {
            if let RunEvent::Ready = event {
                let word = look(app).err().unwrap_or_else(|| "ok".to_owned());
                fs::write(&started, word).expect("the file");
                app.exit(0);
            }
            combine_app::on_event(app, event);
        });
        unreachable!("the app ends the program");
    }

    /// What a user would find.
    fn look(app: &AppHandle) -> Result<(), String> {
        app.get_webview_window("main").ok_or("no window")?;
        let menu = app.menu().ok_or("no menu")?;
        let items = menu.items().map_err(|error| error.to_string())?;
        let first = items.first().and_then(|item| item.as_submenu());
        let items = first.ok_or("no app menu")?.items();
        let texts: Vec<String> = (items.map_err(|error| error.to_string())?.iter())
            .filter_map(|item| item.as_menuitem()?.text().ok())
            .collect();
        for wanted in ["About Combine", "Set up this Mac…", "Quit Combine"] {
            if !texts.iter().any(|text| text == wanted) {
                return Err(format!("the app menu has no {wanted}: {texts:?}"));
            }
        }
        let mtm = MainThreadMarker::new().ok_or("not the main thread")?;
        if NSApplication::sharedApplication(mtm).isActive() {
            return Err("it came to the front".to_owned());
        }
        Ok(())
    }

    /// Whether this account is the one logged in at the Mac's screen, also from a background job.
    fn has_window_session() -> bool {
        let owner = |path: &Path| fs::metadata(path).map(|found| found.uid()).ok();
        let program = std::env::current_exe().ok();
        owner(Path::new("/dev/console")) == program.and_then(|program| owner(&program))
    }

    /// tools/verify ends with the lines of this file.
    fn say_not_run() {
        let Some(path) = std::env::var_os("COMBINE_VERIFY_NOT_RUN") else {
            return;
        };
        let file = fs::OpenOptions::new().append(true).create(true).open(path);
        let mut file = file.expect("the list of tests that didn't run");
        let why = "this account isn't logged in at the screen";
        writeln!(file, "the app's start (starts_mac): {why}").expect("a line in the list");
    }

    fn print_result(word: &str, [passed, failed, ignored, filtered]: [usize; 4]) {
        println!(
            "\ntest result: {word}. {passed} passed; {failed} failed; {ignored} ignored; \
             0 measured; {filtered} filtered out\n"
        );
    }
}
