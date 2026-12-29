//! Web pages in real WebKitGTK views (#555): what a page reaches, what it is refused, and what
//! becomes of it when it ends. The Linux counterpart of `pages_mac`: a case with the same name shows
//! the same of the other engine.
//!
//! `tools/linux-pages-test` runs it, with a screen, a network and home folder of its own, and names
//! the screen in `COMBINE_PAGES_DISPLAY`. Without that, as under `cargo test --workspace`, every case
//! says that it was ignored. With it nothing may be left out, so a missing screen is a failure.

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("these views are Linux's");
}

#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod cases;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod ending;
#[cfg(target_os = "linux")]
mod net;
#[cfg(target_os = "linux")]
mod own;
#[cfg(target_os = "linux")]
// What only macOS's tests use of it is of no use here.
#[allow(dead_code)]
#[path = "../support/pages/mod.rs"]
mod pages;
#[cfg(target_os = "linux")]
mod plugin;
#[cfg(target_os = "linux")]
mod reach;
#[cfg(target_os = "linux")]
mod window;

#[cfg(target_os = "linux")]
fn main() {
    harness::main();
}

#[cfg(target_os = "linux")]
mod harness {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use combined::testing::ShortTempDir;

    use super::app::App;
    use super::net::Net;
    use super::pages::program::{asked, print_result, run};
    use super::{cases, clipboard, ending, own, plugin, reach, window};

    const HOME: &str = "PAGES_LINUX_HOME";
    /// The screen to use: `x11` or `wayland`.
    const DISPLAY: &str = "COMBINE_PAGES_DISPLAY";
    type Case = fn(&App, &Net, &Path);
    const CASES: [(&str, Case); 35] = [
        (
            "keys_count_by_any_name_of_their_source",
            window::keys_count_by_any_name_of_their_source,
        ),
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
        (
            "the_checks_rule_is_for_one_address",
            reach::the_checks_rule_is_for_one_address,
        ),
        ("each_layer_alone", reach::each_layer_alone),
        ("what_is_switched_off", reach::what_is_switched_off),
        (
            "reaches_nothing_of_combine",
            cases::reaches_nothing_of_combine,
        ),
        ("no_rules_no_page", cases::no_rules_no_page),
        ("nothing_by_default", cases::nothing_by_default),
        (
            "a_password_is_never_given",
            cases::a_password_is_never_given,
        ),
        ("an_untrusted_certificate", cases::an_untrusted_certificate),
        (
            "a_dropped_file_isnt_taken",
            cases::a_dropped_file_isnt_taken,
        ),
        ("a_frame_finds_no_handler", own::a_frame_finds_no_handler),
        (
            "a_page_asks_before_its_bridge_is_there",
            own::a_page_asks_before_its_bridge_is_there,
        ),
        ("a_page_saves_and_loads", own::a_page_saves_and_loads),
        ("a_copy_saves_nowhere", own::a_copy_saves_nowhere),
        ("a_page_follows_the_theme", own::a_page_follows_the_theme),
        (
            "the_media_query_is_the_apps",
            own::the_media_query_is_the_apps,
        ),
        (
            "a_new_version_starts_where_the_old_one_was",
            own::a_new_version_starts_where_the_old_one_was,
        ),
        ("data_lifetime", own::data_lifetime),
        ("in_its_place", window::in_its_place),
        ("never_takes_the_keyboard", window::never_takes_the_keyboard),
        (
            "a_held_key_ends_with_its_page",
            window::a_held_key_ends_with_its_page,
        ),
        ("crash_and_hang", window::crash_and_hang),
        (
            "the_shield_is_in_every_frame",
            clipboard::the_shield_is_in_every_frame,
        ),
        ("the_shield_comes_back", clipboard::the_shield_comes_back),
        ("survives_odd_input", cases::survives_odd_input),
        ("replaced_and_revoked", cases::replaced_and_revoked),
        ("revoked_means_gone", cases::revoked_means_gone),
        ("a_panic_ends_the_page", cases::a_panic_ends_the_page),
        ("the_end_of_a_page", ending::the_end_of_a_page),
        (
            "one_combine_has_the_pages",
            cases::one_combine_has_the_pages,
        ),
    ];

    pub fn main() {
        if let Some(folder) = std::env::var_os(cases::OWNS) {
            return cases::owns(Path::new(&folder));
        }
        if std::env::var_os(cases::DRAGGED).is_some() {
            return cases::dragged();
        }
        if let Some(folder) = std::env::var_os(own::STORED) {
            return own::print_stored(&App::new(), Path::new(&folder));
        }
        let asked = asked();
        let wanted: Vec<_> = CASES.iter().filter(|(name, _)| asked.takes(name)).collect();
        let filtered = CASES.len() - wanted.len();
        if asked.list {
            for (name, _) in &wanted {
                println!("{name}: test");
            }
            return;
        }
        let Some(display) = std::env::var_os(DISPLAY) else {
            for (name, _) in &wanted {
                println!("test {name} ... ignored, {DISPLAY} names no screen");
            }
            print_result(0, 0, wanted.len(), filtered);
            return;
        };
        if wanted.is_empty() {
            print_result(0, 0, 0, filtered);
            return;
        }
        // What GTK and WebKit keep for this program by themselves goes to a folder that is deleted.
        let Some(home) = std::env::var_os(HOME) else {
            let temp = ShortTempDir::new();
            let mut again = Command::new(std::env::current_exe().expect("this program"));
            again
                .args(std::env::args_os().skip(1))
                .env(HOME, temp.path())
                .env("HOME", temp.path())
                .env("GDK_BACKEND", display);
            for folder in ["XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME"] {
                again.env_remove(folder);
            }
            let status = again.status().expect("this program runs again");
            drop(temp);
            std::process::exit(status.code().unwrap_or(1));
        };
        let home = PathBuf::from(home);
        let app = App::new();
        let net = Net::new();
        let names: Vec<&str> = wanted.iter().map(|(name, _)| *name).collect();
        let failed = run(&names, filtered, |name| {
            let (_, case) = wanted.iter().find(|(of, _)| *of == name).expect("a case");
            let dir = home.join(name);
            std::fs::create_dir_all(&dir).expect("a folder");
            app.clear();
            case(&app, &net, &dir);
        });
        if failed > 0 {
            std::process::exit(101);
        }
    }
}
