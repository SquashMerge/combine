//! Asks before the page's unsent comments are lost: on Quit, on the window's close and on a reload.
//!
//! The page says how many it has, so nothing waits when there are none. When there are, the way out
//! is refused and the page asks. A page that doesn't answer can't keep the app open: see [`Ways`].

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

/// The event that has the page ask its question.
pub const QUIT_REQUESTED_EVENT: &str = "quit-requested";

/// How long the page has to show its question before the next way out no longer asks.
const SHOWN_WITHIN: Duration = Duration::from_secs(2);

/// What the user is about to do to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Leave {
    Quit,
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitAnswer {
    /// The question is in the page.
    Shown,
    /// The user chose to lose the comments.
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Open,
    /// Refused, and the page has to ask.
    Ask,
    /// Refused: the page was only just asked.
    Refused,
}

#[derive(Debug, Clone, Copy)]
struct Asked {
    leave: Leave,
    at: Instant,
    shown: bool,
}

/// The rules. There is no timer: a busy page loses nothing by being slow, and a hung one lets the
/// first way out through that comes `SHOWN_WITHIN` or more after an unanswered one.
#[derive(Debug, Default)]
struct Ways {
    unsent: u32,
    asked: Option<Asked>,
    /// The user chose to reload, so the next navigation is that one.
    reloading: bool,
}

impl Ways {
    fn way(&mut self, leave: Leave, now: Instant) -> Way {
        if self.unsent == 0 {
            return Way::Open;
        }
        if leave == Leave::Reload && std::mem::take(&mut self.reloading) {
            return Way::Open;
        }
        match self.asked {
            Some(asked) if !asked.shown => {
                if now.saturating_duration_since(asked.at) < SHOWN_WITHIN {
                    return Way::Refused;
                }
                self.asked = None;
                Way::Open
            }
            _ => {
                self.asked = Some(Asked {
                    leave,
                    at: now,
                    shown: false,
                });
                Way::Ask
            }
        }
    }

    /// With nothing left to lose the question is over too.
    fn count(&mut self, unsent: u32) {
        self.unsent = unsent;
        if unsent == 0 {
            self.asked = None;
        }
    }

    /// What to do now, if the user chose to leave.
    fn answer(&mut self, answer: QuitAnswer) -> Option<Leave> {
        match answer {
            QuitAnswer::Shown => {
                if let Some(asked) = &mut self.asked {
                    asked.shown = true;
                }
                None
            }
            QuitAnswer::Leave => {
                let leave = self.asked.take()?.leave;
                self.reloading = leave == Leave::Reload;
                Some(leave)
            }
        }
    }
}

/// What the page has to lose, and what it was asked. Managed before the first page loads.
#[derive(Debug, Default)]
pub struct QuitGuard(Mutex<Ways>);

impl QuitGuard {
    /// The rules hold after any single step, so a panic elsewhere must not keep the app open.
    fn ways(&self) -> MutexGuard<'_, Ways> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new page has nothing to lose yet, and a crashed one nothing any more.
    pub fn page_gone(&self) {
        *self.ways() = Ways::default();
    }
}

/// The page's process ended: what it held is lost, and reloading it brings the window back. Taking
/// this event replaces the runtime's own handler, which did the reload.
#[cfg(any(target_os = "macos", test))]
pub fn page_crashed<E: std::fmt::Display>(
    guard: &QuitGuard,
    reload: impl FnOnce() -> Result<(), E>,
) {
    guard.page_gone();
    if let Err(error) = reload() {
        eprintln!("combine: could not reload the window after its page ended: {error}");
    }
}

/// Whether to refuse this way out for now. The page is then asking, or was just asked to.
pub fn holds<R: Runtime>(app: &AppHandle<R>, leave: Leave) -> bool {
    let Some(guard) = app.try_state::<QuitGuard>() else {
        return false;
    };
    let way = guard.ways().way(leave, Instant::now());
    if way == Way::Ask {
        ask(app, leave);
    }
    way != Way::Open
}

/// Nothing here waits for the page. Failures leave it unanswered, so the next way out goes on.
fn ask<R: Runtime>(app: &AppHandle<R>, leave: Leave) {
    #[derive(Clone, Serialize)]
    struct Requested {
        leave: Leave,
    }
    bring_forward(app);
    if let Err(err) = app.emit(QUIT_REQUESTED_EVENT, Requested { leave }) {
        eprintln!("could not emit {QUIT_REQUESTED_EVENT}: {err}");
    }
}

/// What the menu has the page show may be behind other windows, or in the Dock.
pub fn bring_forward<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        for shown in [window.unminimize(), window.show(), window.set_focus()] {
            if let Err(err) = shown {
                eprintln!("could not bring the window forward: {err}");
            }
        }
    }
}

/// How many comments the page holds that nobody got yet.
#[tauri::command]
pub fn set_unsent_comments(guard: State<'_, QuitGuard>, count: u32) {
    guard.ways().count(count);
}

/// The page's own Quit does what the menu's does.
#[tauri::command]
pub fn quit_app<R: Runtime>(app: AppHandle<R>) {
    if !holds(&app, Leave::Quit) {
        app.exit(0);
    }
}

#[tauri::command]
pub fn answer_quit<R: Runtime>(app: AppHandle<R>, guard: State<'_, QuitGuard>, answer: QuitAnswer) {
    let leave = guard.ways().answer(answer);
    match leave {
        None => {}
        Some(Leave::Quit) => app.exit(0),
        Some(Leave::Reload) => {
            let reloaded = match app.get_webview_window("main") {
                Some(window) => window.reload(),
                None => Ok(()),
            };
            if let Err(err) = reloaded {
                eprintln!("could not reload the page: {err}");
                guard.ways().reloading = false;
            }
        }
    }
}

/// Holds a reload, which reaches the app as a navigation. The window comes from the configuration,
/// so a plugin is the only place for this hook.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("quit")
        .on_navigation(|webview, _| !holds(webview.app_handle(), Leave::Reload))
        .build()
}

/// The app menu's own Quit and About, and Set up this Mac. The standard Quit is AppKit's `terminate:`, which nothing can
/// hold, and the standard About is a panel that knows neither the license nor the hosts.
#[cfg(target_os = "macos")]
pub mod menu {
    use tauri::menu::{Menu, MenuEvent, MenuItem};
    use tauri::{AppHandle, Runtime};

    use super::super::{about, setup};
    use super::{holds, Leave};

    const QUIT_ID: &str = "quit";
    const ABOUT_ID: &str = "about";
    const SETUP_ID: &str = "setup";

    /// Tauri's standard menu with the first and last items of the app's submenu, About and Quit,
    /// replaced. An app that can set up this Mac has that below About.
    pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
        let menu = Menu::default(app)?;
        let items = menu.items()?;
        if let Some(submenu) = items.first().and_then(|item| item.as_submenu()) {
            let items = submenu.items()?;
            for replaced in [items.first(), items.last()].into_iter().flatten() {
                submenu.remove(replaced)?;
            }
            let name = &app.package_info().name;
            let label = format!("About {name}");
            submenu.prepend(&MenuItem::with_id(
                app,
                ABOUT_ID,
                label,
                true,
                None::<&str>,
            )?)?;
            if setup::own_archive(app).is_some() {
                let label = "Set up this Mac…";
                let item = MenuItem::with_id(app, SETUP_ID, label, true, None::<&str>)?;
                submenu.insert(&item, 1)?;
            }
            let label = format!("Quit {name}");
            let quit = MenuItem::with_id(app, QUIT_ID, label, true, Some("CmdOrCtrl+Q"))?;
            submenu.append(&quit)?;
        }
        Ok(menu)
    }

    pub fn on_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
        if event.id() == ABOUT_ID {
            about::request(app);
        } else if event.id() == SETUP_ID {
            setup::request(app);
        } else if event.id() == QUIT_ID && !holds(app, Leave::Quit) {
            app.exit(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use serde_json::{json, Value};
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::{Listener, WebviewWindowBuilder};

    use super::*;

    const EVERY: [Leave; 2] = [Leave::Quit, Leave::Reload];

    fn with(unsent: u32) -> (Ways, Instant) {
        let mut ways = Ways::default();
        ways.count(unsent);
        (ways, Instant::now())
    }

    fn after(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn nothing_unsent_leaves_at_once() {
        for leave in EVERY {
            let (mut ways, now) = with(0);
            assert_eq!(ways.way(leave, now), Way::Open);
            assert!(ways.asked.is_none());
        }
    }

    #[test]
    fn unsent_comments_hold_every_way_out() {
        for leave in EVERY {
            let (mut ways, now) = with(3);
            assert_eq!(ways.way(leave, now), Way::Ask);
            assert_eq!(ways.asked.unwrap().leave, leave);
        }
    }

    #[test]
    fn an_unanswered_question_yields_to_the_next_quit() {
        for leave in EVERY {
            let (mut ways, now) = with(3);
            assert_eq!(ways.way(Leave::Quit, now), Way::Ask);
            assert_eq!(ways.way(leave, now), Way::Refused);
            assert_eq!(ways.way(leave, after(now, 1_999)), Way::Refused);
            // A refused one doesn't start the time again.
            assert_eq!(ways.way(leave, after(now, 2_000)), Way::Open);
            assert_eq!(ways.unsent, 3);
        }
    }

    #[test]
    fn a_page_that_hangs_later_cant_keep_the_app_open() {
        let (mut ways, now) = with(3);
        assert_eq!(ways.way(Leave::Quit, now), Way::Ask);
        assert_eq!(ways.answer(QuitAnswer::Shown), None);
        // However long the question stands, the next one is asked anew.
        assert_eq!(ways.way(Leave::Reload, after(now, 60_000)), Way::Ask);
        assert_eq!(ways.asked.unwrap().leave, Leave::Reload);
        assert_eq!(ways.answer(QuitAnswer::Shown), None);
        assert_eq!(ways.way(Leave::Quit, after(now, 60_001)), Way::Ask);
        assert_eq!(ways.way(Leave::Quit, after(now, 62_000)), Way::Refused);
        assert_eq!(ways.way(Leave::Quit, after(now, 62_001)), Way::Open);
    }

    #[test]
    fn only_an_open_question_can_leave() {
        let (mut ways, now) = with(3);
        assert_eq!(ways.answer(QuitAnswer::Leave), None);
        assert_eq!(ways.answer(QuitAnswer::Shown), None);
        assert_eq!(ways.way(Leave::Quit, now), Way::Ask);
        ways.answer(QuitAnswer::Shown);
        assert_eq!(ways.answer(QuitAnswer::Leave), Some(Leave::Quit));
        assert_eq!(ways.answer(QuitAnswer::Leave), None);

        assert_eq!(ways.way(Leave::Reload, now), Way::Ask);
        ways.answer(QuitAnswer::Shown);
        assert_eq!(ways.answer(QuitAnswer::Leave), Some(Leave::Reload));
        // One navigation, and no quit, is let through.
        assert_eq!(ways.way(Leave::Quit, now), Way::Ask);
        ways.answer(QuitAnswer::Shown);
        assert_eq!(ways.way(Leave::Reload, now), Way::Open);
        assert_eq!(ways.way(Leave::Reload, now), Way::Ask);
    }

    #[test]
    fn a_new_page_starts_with_nothing_unsent() {
        let guard = QuitGuard::default();
        let now = Instant::now();
        guard.ways().count(3);
        assert_eq!(guard.ways().way(Leave::Reload, now), Way::Ask);
        guard.ways().answer(QuitAnswer::Leave);
        guard.page_gone();
        assert_eq!(guard.ways().way(Leave::Quit, now), Way::Open);
        // Nor does it inherit the reload.
        guard.ways().count(1);
        assert_eq!(guard.ways().way(Leave::Reload, now), Way::Ask);
        // And with the last comment goes the question.
        guard.ways().count(0);
        assert_eq!(guard.ways().answer(QuitAnswer::Leave), None);
        guard.ways().count(1);
        assert_eq!(guard.ways().way(Leave::Quit, now), Way::Ask);
    }

    #[test]
    fn commands_and_event_match_the_ipc_contract() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let contract: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(contract["quitRequestedEvent"], QUIT_REQUESTED_EVENT);

        let app = mock_builder()
            .manage(QuitGuard::default())
            .invoke_handler(tauri::generate_handler![
                set_unsent_comments,
                answer_quit,
                quit_app
            ])
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let (events, received) = mpsc::channel();
        app.listen(QUIT_REQUESTED_EVENT, move |event| {
            let payload = serde_json::from_str::<Value>(event.payload()).unwrap();
            events.send(payload).unwrap();
        });
        let invoke = |command: &str, args: &Value| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: contract["commands"][command].as_str().unwrap().into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args.clone()),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.into(),
                },
            )
        };
        let handle = app.handle();
        assert!(!holds(handle, Leave::Quit));
        invoke("setUnsentComments", &contract["setUnsentCommentsInvoke"]).unwrap();
        for (leave, name) in [(Leave::Quit, "quit"), (Leave::Reload, "reload")] {
            assert!(holds(handle, leave));
            assert_eq!(
                received.try_recv(),
                Ok(contract["quitRequested"][name].clone())
            );
            // Asked once, however often the key repeats.
            assert!(holds(handle, leave));
            assert!(received.try_recv().is_err());
            invoke("answerQuit", &contract["answerQuitInvokes"]["shown"]).unwrap();
        }
        // The page's own Quit asks as well.
        invoke("quitApp", &json!({})).unwrap();
        assert_eq!(
            received.try_recv(),
            Ok(contract["quitRequested"]["quit"].clone())
        );
        invoke("answerQuit", &contract["answerQuitInvokes"]["shown"]).unwrap();
        assert!(holds(handle, Leave::Reload));
        assert!(received.try_recv().is_ok());
        // The mock runtime can't exit, so what is chosen here is the reload.
        invoke("answerQuit", &contract["answerQuitInvokes"]["leave"]).unwrap();
        assert!(!holds(handle, Leave::Reload));
        assert!(invoke("answerQuit", &json!({"answer": "keep"})).is_err());
    }

    #[test]
    fn a_crashed_page_is_reloaded_once_it_holds_nothing() {
        let guard = QuitGuard::default();
        guard.ways().count(3);
        let mut reloaded = 0;
        page_crashed(&guard, || -> Result<(), String> {
            reloaded += 1;
            assert_eq!(guard.ways().way(Leave::Reload, Instant::now()), Way::Open);
            Ok(())
        });
        assert_eq!(reloaded, 1);
    }
}
