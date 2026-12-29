//! Web pages in real WebKit views (#458): what a page reaches, what it is refused, and what
//! becomes of its data. Its own program, since WebKit wants the main thread. Nothing of it can be
//! seen or takes the keyboard, and nothing it does leaves this Mac's loopback. It has a bundle
//! identifier and a home folder of its own, so it never meets Combine's data.
//!
//! It needs the window server, so it runs only for the account logged in at the Mac's screen, which
//! a build server's own account isn't: there every test is ignored, and says so. A locked screen is
//! fine.
//!
//! It takes the arguments of a usual test program: names to pick tests by, `--exact`, `--skip`
//! and `--list`.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("web pages have an engine on macOS only");
    println!("\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod apps;
#[cfg(target_os = "macos")]
mod cases;
#[cfg(target_os = "macos")]
mod drives;
#[cfg(target_os = "macos")]
mod hidden_apps;
#[cfg(target_os = "macos")]
mod net;
#[cfg(target_os = "macos")]
mod own;
#[cfg(target_os = "macos")]
#[path = "../support/pages/mod.rs"]
mod pages;
#[cfg(target_os = "macos")]
mod plugin;
#[cfg(target_os = "macos")]
mod reach;
#[cfg(target_os = "macos")]
mod steps;
#[cfg(target_os = "macos")]
#[path = "../support/mod.rs"]
mod support;
#[cfg(target_os = "macos")]
mod through;
#[cfg(target_os = "macos")]
mod whole_way;
#[cfg(target_os = "macos")]
mod window;

#[cfg(target_os = "macos")]
fn main() {
    harness::main();
}

#[cfg(target_os = "macos")]
mod harness {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Instant;

    use combined::testing::ShortTempDir;

    use super::app::App;
    use super::{
        apps, cases, drives, hidden_apps, own, plugin, reach, steps, through, whole_way, window,
    };

    /// What makes this program an app of its own to macOS, and one without a Dock icon.
    #[used]
    #[link_section = "__TEXT,__info_plist"]
    static INFO: [u8; INFO_TEXT.len()] = *INFO_TEXT;
    const INFO_TEXT: &[u8; 376] = include_bytes!("Info.plist");

    const HOME: &str = "PAGES_MAC_HOME";
    type Case = fn(&App, &Path);
    const CASES: [(&str, Case); 49] = [
        (
            "reaches_nothing_of_combine",
            cases::reaches_nothing_of_combine,
        ),
        ("no_rules_no_page", cases::no_rules_no_page),
        ("nothing_by_default", cases::nothing_by_default),
        ("survives_odd_input", cases::survives_odd_input),
        ("replaced_and_revoked", cases::replaced_and_revoked),
        ("data_lifetime", cases::data_lifetime),
        (
            "a_new_version_starts_where_the_old_one_was",
            own::a_new_version_starts_where_the_old_one_was,
        ),
        (
            "a_page_in_use_waits_with_a_new_version",
            own::a_page_in_use_waits_with_a_new_version,
        ),
        (
            "a_hidden_page_loads_when_shown",
            own::a_hidden_page_loads_when_shown,
        ),
        ("a_page_saves_and_loads", own::a_page_saves_and_loads),
        ("a_copy_saves_nowhere", own::a_copy_saves_nowhere),
        (
            "a_copy_has_the_colours_of_its_scheme",
            own::a_copy_has_the_colours_of_its_scheme,
        ),
        (
            "a_page_an_agent_uses_waits",
            steps::a_page_an_agent_uses_waits,
        ),
        ("a_page_follows_the_theme", own::a_page_follows_the_theme),
        // Before the next case, after which this program trusts every certificate.
        ("a_self_signed_app_says_so", apps::a_self_signed_app_says_so),
        ("only_named_sites", reach::only_named_sites),
        ("a_socket_isnt_sent_on", reach::a_socket_isnt_sent_on),
        ("nothing_is_sent_on", reach::nothing_is_sent_on),
        (
            "a_plugin_page_reaches_nothing",
            plugin::a_plugin_page_reaches_nothing,
        ),
        (
            "a_plugin_page_draws_its_data",
            plugin::a_plugin_page_draws_its_data,
        ),
        ("in_its_place", window::in_its_place),
        ("never_takes_the_keyboard", window::never_takes_the_keyboard),
        ("revoked_means_gone", window::revoked_means_gone),
        ("crash_and_hang", window::crash_and_hang),
        ("a_test_copy_is_apart", drives::a_test_copy_is_apart),
        (
            "a_copys_picture_is_its_page",
            drives::a_copys_picture_is_its_page,
        ),
        (
            "a_copy_never_takes_the_keyboard",
            drives::a_copy_never_takes_the_keyboard,
        ),
        ("a_copy_ends", drives::a_copy_ends),
        ("an_agent_uses_its_copy", steps::an_agent_uses_its_copy),
        (
            "a_number_names_one_control_for_good",
            steps::a_number_names_one_control_for_good,
        ),
        (
            "steps_that_cant_be_done_say_so",
            steps::steps_that_cant_be_done_say_so,
        ),
        (
            "what_is_in_sight_goes_first",
            steps::what_is_in_sight_goes_first,
        ),
        (
            "what_a_scaled_frame_or_a_dialog_shows",
            steps::what_a_scaled_frame_or_a_dialog_shows,
        ),
        (
            "choose_finds_one_among_very_many_fields",
            steps::choose_finds_one_among_very_many_fields,
        ),
        (
            "choose_leaves_what_a_clip_hides",
            steps::choose_leaves_what_a_clip_hides,
        ),
        ("choose_goes_by_a_name", steps::choose_goes_by_a_name),
        (
            "an_agents_keys_reach_that_page_alone",
            steps::an_agents_keys_reach_that_page_alone,
        ),
        ("user_takes_over", steps::user_takes_over),
        (
            "a_click_as_an_agent_takes_the_page_counts",
            steps::a_click_as_an_agent_takes_the_page_counts,
        ),
        ("a_run_of_steps_ends", steps::a_run_of_steps_ends),
        (
            "a_running_app_with_hot_reload",
            apps::a_running_app_with_hot_reload,
        ),
        (
            "an_app_stays_at_its_origin",
            apps::an_app_stays_at_its_origin,
        ),
        (
            "an_apps_address_is_its_own",
            apps::an_apps_address_is_its_own,
        ),
        ("an_app_of_another_host", through::an_app_of_another_host),
        ("two_apps_on_one_port", through::two_apps_on_one_port),
        (
            "a_hidden_page_of_an_app",
            hidden_apps::a_hidden_page_of_an_app,
        ),
        (
            "a_hidden_page_through_the_forward",
            hidden_apps::a_hidden_page_through_the_forward,
        ),
        (
            "an_idle_hidden_page_frees_its_ports",
            hidden_apps::an_idle_hidden_page_frees_its_ports,
        ),
        (
            "from_the_agents_call_to_the_page_and_back",
            whole_way::from_the_agents_call_to_the_page_and_back,
        ),
    ];

    /// Whether this account is the one logged in at the Mac's screen, also from a background job.
    fn has_window_session() -> bool {
        use std::os::unix::fs::MetadataExt;
        let owner = |path: &Path| std::fs::metadata(path).map(|found| found.uid()).ok();
        let program = std::env::current_exe().ok();
        owner(Path::new("/dev/console")) == program.and_then(|program| owner(&program))
    }

    struct Asked {
        names: Vec<String>,
        skip: Vec<String>,
        exact: bool,
        list: bool,
        ignored: bool,
    }

    fn asked() -> Asked {
        let mut asked = Asked {
            names: Vec::new(),
            skip: Vec::new(),
            exact: false,
            list: false,
            ignored: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--exact" => asked.exact = true,
                "--list" => asked.list = true,
                "--ignored" => asked.ignored = true,
                "--skip" => asked.skip.extend(args.next()),
                "--test-threads" | "--format" | "--color" | "-Z" | "--logfile" => {
                    args.next();
                }
                flag if flag.starts_with('-') => {}
                name => asked.names.push(name.to_owned()),
            }
        }
        asked
    }

    impl Asked {
        fn takes(&self, name: &str) -> bool {
            let is = |other: &String| {
                if self.exact {
                    name == other
                } else {
                    name.contains(other.as_str())
                }
            };
            !self.ignored
                && (self.names.is_empty() || self.names.iter().any(is))
                && !self.skip.iter().any(is)
        }
    }

    /// Names a file that gets a line when the tests can't run here: tools/verify ends with it.
    const NOT_RUN: &str = "COMBINE_VERIFY_NOT_RUN";

    fn say_not_run(tests: usize) {
        use std::io::Write;
        let Some(path) = std::env::var_os(NOT_RUN) else {
            return;
        };
        let file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path);
        let mut file = file.expect("the list of tests that didn't run");
        let why = "this account isn't logged in at the screen";
        writeln!(
            file,
            "{tests} tests of web pages in real views (pages_mac): {why}"
        )
        .expect("a line in the list");
    }

    pub fn main() {
        if let Some(dir) = std::env::var_os(cases::STORED) {
            cases::print_stored(&App::new(), Path::new(&dir));
            return;
        }
        let asked = asked();
        let wanted: Vec<_> = CASES.iter().filter(|(name, _)| asked.takes(name)).collect();
        if asked.list {
            for (name, _) in &wanted {
                println!("{name}: test");
            }
            return;
        }
        if wanted.is_empty() {
            print_result(0, 0, 0, CASES.len());
            return;
        }
        if !has_window_session() {
            for (name, _) in &wanted {
                println!("test {name} ... ignored, this account isn't logged in at the screen");
            }
            say_not_run(wanted.len());
            print_result(0, 0, wanted.len(), CASES.len() - wanted.len());
            return;
        }
        // Everything macOS keeps for this program by itself goes to a folder that is deleted.
        let Some(home) = std::env::var_os(HOME) else {
            let temp = ShortTempDir::new();
            let mut again = Command::new(std::env::current_exe().expect("this program"));
            again
                .args(std::env::args_os().skip(1))
                .env(HOME, temp.path())
                .env("CFFIXED_USER_HOME", temp.path());
            let status = again.status().expect("this program runs again");
            drop(temp);
            std::process::exit(status.code().unwrap_or(1));
        };
        let home = PathBuf::from(home);
        let app = App::new();
        println!("\nrunning {} tests", wanted.len());
        let mut failed = Vec::new();
        for (name, case) in &wanted {
            let dir = home.join(name);
            std::fs::create_dir_all(&dir).expect("a folder");
            let started = Instant::now();
            let passed = catch_unwind(AssertUnwindSafe(|| {
                case(&app, &dir);
                assert!(!app.is_in_front(), "the program came to the front");
                let left = app.until(|| app.views().is_empty());
                assert!(
                    left,
                    "a page is there after its case: {}",
                    app.views().len()
                );
            }));
            let word = if passed.is_ok() { "ok" } else { "FAILED" };
            println!("test {name} ... {word} ({:.1?})", started.elapsed());
            if passed.is_err() {
                failed.push(*name);
            }
        }
        for name in &failed {
            println!("failed: {name}");
        }
        let passed = wanted.len() - failed.len();
        print_result(passed, failed.len(), 0, CASES.len() - wanted.len());
        if !failed.is_empty() {
            std::process::exit(101);
        }
    }

    fn print_result(passed: usize, failed: usize, ignored: usize, filtered: usize) {
        let word = if failed == 0 { "ok" } else { "FAILED" };
        println!(
            "\ntest result: {word}. {passed} passed; {failed} failed; {ignored} ignored; \
             0 measured; {filtered} filtered out\n"
        );
    }
}
