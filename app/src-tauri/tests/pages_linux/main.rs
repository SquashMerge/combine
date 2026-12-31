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
mod apps;
#[cfg(target_os = "linux")]
mod cases;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(target_os = "linux")]
mod drives;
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
mod sandbox;
#[cfg(target_os = "linux")]
mod steps;
#[cfg(target_os = "linux")]
#[path = "../support/mod.rs"]
mod support;
#[cfg(target_os = "linux")]
mod whole_way;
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
    use std::time::Duration;

    use combine_app::pages::linux::sandbox::try_if_asked;
    use combined::testing::ShortTempDir;

    use super::app::App;
    use super::net::Net;
    use super::pages::program::{asked, print_result, run};
    use super::reach::forget;
    use super::{
        apps, cases, clipboard, drives, ending, own, plugin, reach, sandbox, steps, whole_way,
        window,
    };

    const HOME: &str = "PAGES_LINUX_HOME";
    /// The screen to use: `x11` or `wayland`.
    const DISPLAY: &str = "COMBINE_PAGES_DISPLAY";
    type Case = fn(&App, &Net, &Path);
    const CASES: [(&str, Case); 86] = [
        (
            "keys_count_by_any_name_of_their_source",
            window::keys_count_by_any_name_of_their_source,
        ),
        ("only_named_sites", reach::only_named_sites),
        ("nothing_connects_ahead", reach::nothing_connects_ahead),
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
        (
            "input_is_noted_before_the_page_hears_it",
            plugin::input_is_noted_before_the_page_hears_it,
        ),
        (
            "a_filled_box_gets_the_keyboard",
            plugin::a_filled_box_gets_the_keyboard,
        ),
        (
            "an_agents_input_counts_in_its_copy_alone",
            plugin::an_agents_input_counts_in_its_copy_alone,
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
        ("no_step_pastes", clipboard::no_step_pastes),
        (
            "a_copy_has_the_colours_of_its_scheme",
            own::a_copy_has_the_colours_of_its_scheme,
        ),
        (
            "the_clipboard_is_the_users",
            clipboard::the_clipboard_is_the_users,
        ),
        ("every_named_key", steps::every_named_key),
        (
            "from_the_agents_call_to_the_page_and_back",
            whole_way::from_the_agents_call_to_the_page_and_back,
        ),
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
            "choose_leaves_what_a_clip_hides",
            steps::choose_leaves_what_a_clip_hides,
        ),
        (
            "choose_finds_one_among_very_many_fields",
            steps::choose_finds_one_among_very_many_fields,
        ),
        ("choose_goes_by_a_name", steps::choose_goes_by_a_name),
        (
            "an_agents_keys_reach_that_page_alone",
            steps::an_agents_keys_reach_that_page_alone,
        ),
        (
            "a_click_as_an_agent_takes_the_page_counts",
            steps::a_click_as_an_agent_takes_the_page_counts,
        ),
        (
            "a_step_stays_in_its_document",
            steps::a_step_stays_in_its_document,
        ),
        (
            "a_page_that_cant_be_guarded_gets_no_step",
            steps::a_page_that_cant_be_guarded_gets_no_step,
        ),
        ("user_takes_over", steps::user_takes_over),
        (
            "a_page_an_agent_uses_waits",
            steps::a_page_an_agent_uses_waits,
        ),
        ("a_run_of_steps_ends", steps::a_run_of_steps_ends),
        ("sandbox_on", sandbox::sandbox_on),
        (
            "sandbox_that_cant_run_ends_nothing",
            sandbox::sandbox_that_cant_run_ends_nothing,
        ),
        ("survives_odd_input", cases::survives_odd_input),
        ("replaced_and_revoked", cases::replaced_and_revoked),
        ("revoked_means_gone", cases::revoked_means_gone),
        ("a_panic_ends_the_page", cases::a_panic_ends_the_page),
        ("the_end_of_a_page", ending::the_end_of_a_page),
        (
            "a_running_app_with_hot_reload",
            apps::a_running_app_with_hot_reload,
        ),
        (
            "an_apps_address_is_its_own",
            apps::an_apps_address_is_its_own,
        ),
        (
            "an_app_stays_at_its_origin",
            apps::an_app_stays_at_its_origin,
        ),
        ("no_filter_no_app", apps::no_filter_no_app),
        ("a_self_signed_app_says_so", apps::a_self_signed_app_says_so),
        (
            "go_answers_for_its_own_load",
            apps::go_answers_for_its_own_load,
        ),
        (
            "an_app_is_refused_the_same",
            apps::an_app_is_refused_the_same,
        ),
        ("a_hidden_page_of_an_app", apps::a_hidden_page_of_an_app),
        (
            "a_hidden_page_through_the_forward",
            apps::a_hidden_page_through_the_forward,
        ),
        (
            "an_idle_hidden_page_frees_its_ports",
            apps::an_idle_hidden_page_frees_its_ports,
        ),
        ("an_app_of_another_host", apps::an_app_of_another_host),
        ("two_apps_on_one_port", apps::two_apps_on_one_port),
        (
            "a_port_goes_to_another_host",
            apps::a_port_goes_to_another_host,
        ),
        (
            "one_combine_has_the_pages",
            cases::one_combine_has_the_pages,
        ),
    ];

    pub fn main() {
        try_if_asked();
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
            forget(&app, &net, Duration::from_millis(300));
            case(&app, &net, &dir);
        });
        if failed > 0 {
            std::process::exit(101);
        }
    }
}
