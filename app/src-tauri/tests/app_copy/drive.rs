//! What the copy does for whoever may open `drive.sock` in its folder: a JSON object on a line, and
//! its answer on another. One call after the other.
//!
//! - `{"op":"facts"}`: where it is and what it is.
//! - `{"op":"act","steps":[…]}`, with steps as the protocol has them.
//! - `{"op":"read","visible":false,"text":true}`: the page as an agent reads one, and of Combine's
//!   own page the errors and the console.
//! - `{"op":"close"}`: what the window's red button does, which may ask first.
//!
//! `act` and `read` are for Combine's own page, or with `"page":"<title>"` for one in sight in it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::pages::hold::Hold;
use combine_app::pages::mac::own_view::use_this_view;
use combine_app::pages::steps::{CommandKeys, Held, Trouble};
use combine_protocol::PageStep;
use objc2::MainThreadMarker;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::copy::{end, Given, REFUSED};
use super::{console, place};

/// The longest the steps of one call may take together.
const STEPS: Duration = Duration::from_secs(60);
/// The longest the main thread or a page may take for anything else.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn serve(app: &AppHandle, given: &Given) {
    let path = given.root.join("drive.sock");
    let listener = UnixListener::bind(&path)
        .unwrap_or_else(|error| end(REFUSED, &format!("{}: {error}", path.display())));
    let copy = Arc::new(Copy {
        app: app.clone(),
        given: given.clone(),
        turn: Mutex::new(()),
    });
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let copy = Arc::clone(&copy);
            thread::spawn(move || copy.answers(stream));
        }
    });
}

struct Copy {
    app: AppHandle,
    given: Given,
    turn: Mutex<()>,
}

impl Copy {
    fn answers(&self, stream: UnixStream) {
        let Ok(mut out) = stream.try_clone() else {
            return;
        };
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let answer = match serde_json::from_str(&line) {
                Ok(asked) => {
                    let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
                    self.answer(&asked).unwrap_or_else(problem)
                }
                Err(error) => problem(error.to_string()),
            };
            if writeln!(out, "{answer}").is_err() {
                return;
            }
        }
    }

    fn answer(&self, asked: &Value) -> Result<Value, String> {
        // Before every call: still the one host, and still on no screen.
        self.given.check();
        self.on_main(|_, mtm| place::check(mtm))?;
        let page = asked["page"].as_str().map(str::to_owned);
        match asked["op"].as_str().unwrap_or_default() {
            "facts" => self.on_main(|app, mtm| {
                let mut facts = place::facts(mtm);
                let page = app.asset_resolver().get("index.html".to_owned());
                facts["policy_of_page"] = json!(page.and_then(|page| page.csp_header));
                facts
            }),
            "act" => {
                let steps = serde_json::from_value(asked["steps"].clone());
                let steps: Vec<PageStep> = steps.map_err(|error| error.to_string())?;
                Ok(act(&self.hold(page)?, &steps))
            }
            "read" => {
                let is_own = page.is_none();
                let held = self.hold(page)?;
                let what =
                    json!({ "visible": asked["visible"] == true, "text": asked["text"] != false });
                let read = held.ask("read", what);
                held.release();
                let mut said = match read {
                    Ok(view) => json!({ "view": view }),
                    Err(trouble) => told(trouble),
                };
                if is_own {
                    let console = self.console()?;
                    for (name, value) in console.as_object().into_iter().flatten() {
                        said[name] = value.clone();
                    }
                }
                Ok(said)
            }
            "close" => {
                let window = self.app.get_webview_window("main").ok_or("no window")?;
                window.close().map_err(|error| error.to_string())?;
                Ok(json!({}))
            }
            "screens" if self.given.for_test => {
                let screens = serde_json::from_value(asked["screens"].clone());
                let screens = screens.map_err(|error| error.to_string())?;
                self.on_main(|_, _| place::make_up_screens(screens))?;
                Ok(json!({}))
            }
            other => Err(format!("a copy knows no {other:?}")),
        }
    }

    /// Runs `call` on the main thread and waits for what it gives.
    fn on_main<T: Send + 'static>(
        &self,
        call: impl FnOnce(&AppHandle, MainThreadMarker) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (tell, told) = mpsc::channel();
        let app = self.app.clone();
        let call = move || {
            if let Some(mtm) = MainThreadMarker::new() {
                let _ = tell.send(call(&app, mtm));
            }
        };
        let asked = self.app.run_on_main_thread(call);
        asked.map_err(|error| error.to_string())?;
        waited(&told, "the app doesn't answer")
    }

    /// The view a call is for, looked for once. The steps end if it goes.
    fn hold(&self, page: Option<String>) -> Result<Held, String> {
        self.on_main(move |app, mtm| {
            let (web, is_own) = place::view_of(page.as_deref())?;
            let commands = if is_own {
                CommandKeys::OfCombine
            } else {
                CommandKeys::Refused
            };
            let way = app.clone();
            let on_main = Box::new(move |call: Box<dyn FnOnce() + Send>| {
                let _ = way.run_on_main_thread(call);
            });
            let until = Instant::now() + STEPS;
            let hold = Arc::new(Hold::default());
            Ok(use_this_view(&web, on_main, commands, hold, until, mtm))
        })?
    }

    fn console(&self) -> Result<Value, String> {
        let (tell, told) = mpsc::channel();
        self.on_main(move |_, mtm| {
            place::view_of(None).map(|(web, _)| console::ask(&web, tell, mtm))
        })??;
        waited(&told, "the page doesn't say what it logged")
    }
}

fn waited<T>(told: &Receiver<T>, or: &str) -> Result<T, String> {
    told.recv_timeout(PATIENCE).map_err(|_| or.to_owned())
}

fn problem(why: String) -> Value {
    json!({ "problem": why })
}

/// Why steps stopped. Once the view is gone the rest of them have none either.
fn told(trouble: Trouble) -> Value {
    match trouble {
        Trouble::Step(why) => problem(why),
        Trouble::Ended(why) => json!({ "ended": format!("{why:?}") }),
    }
}

fn act(held: &Held, steps: &[PageStep]) -> Value {
    let (mut waited, mut done, mut by_page) = (Duration::ZERO, 0, Vec::new());
    let mut said = json!({});
    for step in steps {
        match held.act(step, &mut waited) {
            Ok(is_by_page) => {
                done += 1;
                if is_by_page {
                    by_page.push(done);
                }
            }
            Err(trouble) => {
                said = told(trouble);
                break;
            }
        }
    }
    held.release();
    said["steps_done"] = json!(done);
    // The page dealt with these texts itself, so what came of them has to be looked at.
    said["by_page"] = json!(by_page);
    said
}
