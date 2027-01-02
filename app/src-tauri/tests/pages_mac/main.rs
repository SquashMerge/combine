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
#[path = "../support/at_screen.rs"]
mod at_screen;
#[cfg(target_os = "macos")]
mod cases;
#[cfg(target_os = "macos")]
mod drives;
#[cfg(target_os = "macos")]
mod hidden_apps;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod net;
#[cfg(target_os = "macos")]
mod own;
#[cfg(target_os = "macos")]
mod own_view;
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
mod watch;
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
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use combined::testing::ShortTempDir;

    use super::app::App;
    use super::at_screen::{has_window_session, say_not_run, WHY_NOT};
    use super::pages::program::{asked, print_result, run};
    use super::{
        apps, cases, drives, hidden_apps, live, own, own_view, plugin, reach, steps, through,
        watch, whole_way, window,
    };

    /// What makes this program an app of its own to macOS, and one without a Dock icon.
    #[used]
    #[link_section = "__TEXT,__info_plist"]
    static INFO: [u8; INFO_TEXT.len()] = *INFO_TEXT;
    const INFO_TEXT: &[u8; 376] = include_bytes!("Info.plist");

    const HOME: &str = "PAGES_MAC_HOME";
    type Case = fn(&App, &Path);
    const CASES: [(&str, Case); 69] = [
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
        (
            "what_counts_as_the_users_input",
            plugin::what_counts_as_the_users_input,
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
            "a_watched_test_is_seen_as_it_is",
            watch::a_watched_test_is_seen_as_it_is,
        ),
        (
            "a_test_shown_live_notices_nothing",
            live::a_test_shown_live_notices_nothing,
        ),
        (
            "a_page_taller_than_the_window_is_laid_out_the_same",
            live::a_page_taller_than_the_window_is_laid_out_the_same,
        ),
        (
            "a_live_copy_never_takes_the_keyboard",
            live::a_live_copy_never_takes_the_keyboard,
        ),
        (
            "a_crash_while_live_leaves_a_cover",
            live::a_crash_while_live_leaves_a_cover,
        ),
        (
            "a_reload_of_combine_hides_what_is_live",
            live::a_reload_of_combine_hides_what_is_live,
        ),
        (
            "one_of_two_tests_is_shown_until_it_ends",
            live::one_of_two_tests_is_shown_until_it_ends,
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
        ("a_text_is_taken_or_not", steps::a_text_is_taken_or_not),
        (
            "a_text_waits_for_its_click",
            steps::a_text_waits_for_its_click,
        ),
        (
            "a_text_goes_by_no_other_click",
            steps::a_text_goes_by_no_other_click,
        ),
        (
            "a_text_goes_where_its_click_led",
            steps::a_text_goes_where_its_click_led,
        ),
        (
            "a_text_goes_by_no_other_focus",
            steps::a_text_goes_by_no_other_focus,
        ),
        (
            "a_text_goes_to_no_field_of_before",
            steps::a_text_goes_to_no_field_of_before,
        ),
        (
            "a_text_stays_with_its_field",
            steps::a_text_stays_with_its_field,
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
        (
            "no_page_gets_a_command_key",
            own_view::no_page_gets_a_command_key,
        ),
        (
            "no_other_view_gets_a_command_key",
            own_view::no_other_view_gets_a_command_key,
        ),
        (
            "combines_own_view_takes_its_shortcuts",
            own_view::combines_own_view_takes_its_shortcuts,
        ),
        (
            "a_step_stays_in_its_view_and_document",
            own_view::a_step_stays_in_its_view_and_document,
        ),
        (
            "a_page_that_cant_be_guarded_gets_no_step",
            steps::a_page_that_cant_be_guarded_gets_no_step,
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
                println!("test {name} ... ignored, {WHY_NOT}");
            }
            let count = wanted.len();
            say_not_run(&format!(
                "{count} tests of web pages in real views (pages_mac)"
            ));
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
        let names: Vec<&str> = wanted.iter().map(|(name, _)| *name).collect();
        let failed = run(&names, CASES.len() - wanted.len(), |name| {
            let (_, case) = wanted.iter().find(|(of, _)| *of == name).expect("a case");
            let dir = home.join(name);
            std::fs::create_dir_all(&dir).expect("a folder");
            case(&app, &dir);
            assert!(!app.is_in_front(), "the program came to the front");
            let left = app.until(|| app.views().is_empty());
            assert!(
                left,
                "a page is there after its case: {}",
                app.views().len()
            );
        });
        if failed > 0 {
            std::process::exit(101);
        }
    }
}
