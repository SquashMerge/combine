//! What the copy does for whoever may open `drive.sock` in its folder: a JSON object on a line, and
//! its answer on another. One call after the other.
//!
//! - `{"op":"facts"}`: where it is and what it is.
//! - `{"op":"act","steps":[…]}`, with steps as the protocol has them.
//! - `{"op":"read","visible":false,"text":true}`: the page as an agent reads one, and of Combine's
//!   own page the errors and the console.
//! - `{"op":"picture","name":"<number>"}`: writes `pictures/<number>.jpg` in its folder, of the whole
//!   window.
//! - `{"op":"lists","space":"<folder>"}`: whether Combine's rail has a row for that space.
//! - `{"op":"close"}`: what the window's red button does, which may ask first.
//!
//! `act` and `read` are for Combine's own page, or with `"page":"<title>"` for one in sight in it. A
//! point is one of that page, and what is at it goes to the topmost page there. A key, or a text
//! without a place, goes where the call clicked last.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::pages::hold::Hold;
use combine_app::pages::mac::own_view::use_this_view;
use combine_app::pages::steps::{CommandKeys, Held, Trouble};
use combine_protocol::{PageAt, PageStep};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::copy::{end, Given, REFUSED};
use super::{console, picture, place};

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
                self.act(page, steps)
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
            "picture" => {
                let name = asked["name"]
                    .as_u64()
                    .ok_or("a picture's name is a number")?;
                let folder = self.given.root.join("pictures");
                fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
                let to = folder.join(format!("{name}.jpg"));
                let (tell, told) = mpsc::channel();
                self.on_main(move |_, mtm| picture::take(to, tell, mtm))?;
                if let Ok(said) = told.recv_timeout(PATIENCE) {
                    return said;
                }
                self.on_main(|_, _| picture::without_the_rest())?;
                waited(&told, "the pages aren't drawn")?
            }
            "lists" => {
                let (tell, told) = mpsc::channel();
                let ask = move |web: Retained<WKWebView>, mtm| console::spaces(&web, tell, mtm);
                self.on_main(move |_, mtm| place::view_of(None).map(|web| ask(web, mtm)))??;
                let folders = waited(&told, "the page doesn't say what it lists")?;
                let is = |folder: &String| asked["space"] == *folder;
                Ok(json!({ "listed": folders.iter().any(is) }))
            }
            "close" => {
                let window = self.app.get_webview_window("main").ok_or("no window")?;
                window.close().map_err(|error| error.to_string())?;
                Ok(json!({}))
            }
            "cover" if self.given.for_test => {
                let which = place::COVERS.iter().position(|it| asked["title"] == *it);
                let which = which.ok_or("the test has no such page")?;
                let place = serde_json::from_value(asked["place"].clone());
                let place = place.map_err(|error| error.to_string())?;
                let Some(after) = asked["after_ms"].as_u64() else {
                    self.on_main(move |_, mtm| place::cover(which, place, mtm))?;
                    return Ok(json!({}));
                };
                // In the middle of the next call.
                let app = self.app.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(after));
                    let _ = app.run_on_main_thread(move || {
                        let mtm = MainThreadMarker::new().expect("the main thread");
                        place::cover(which, place, mtm);
                    });
                });
                Ok(json!({}))
            }
            "hide" if self.given.for_test => {
                let which = place::COVERS.iter().position(|it| asked["title"] == *it);
                let which = which.ok_or("the test has no such page")?;
                let is_clear = asked["clear"] == true;
                self.on_main(move |_, mtm| place::hide(which, is_clear, mtm))??;
                Ok(json!({}))
            }
            // The main thread does nothing for longer than the copy waits for it.
            "hang" if self.given.for_test => {
                let hangs = || thread::sleep(Duration::from_secs(60));
                let asked = self.app.run_on_main_thread(hangs);
                asked.map_err(|error| error.to_string())?;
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
        let until = Instant::now() + STEPS;
        self.on_main(move |app, mtm| {
            let web = place::view_of(page.as_deref())?;
            Ok(held(app, &web, until, mtm))
        })?
    }

    fn act(&self, page: Option<String>, steps: Vec<PageStep>) -> Result<Value, String> {
        let until = Instant::now() + STEPS;
        // The views this call has used, first the one it is for, which is looked for once. A view has
        // one run at a time, and stays the same one as long as that run holds it.
        let is_named = page.is_some();
        let first = self.on_main(move |app, mtm| {
            let web = place::view_of(page.as_deref())?;
            let view = Retained::as_ptr(&web) as usize;
            Ok::<_, String>((view, held(app, &web, until, mtm)))
        })??;
        let mut used = vec![first];
        let (mut cursor, mut waited) = (0, Duration::ZERO);
        let (mut done, mut by_page) = (0, Vec::new());
        let mut said = json!({});
        for mut step in steps {
            let writes = matches!(step, PageStep::Key { .. } | PageStep::Type { .. });
            let at = match place_of(&mut step) {
                Some(PageAt::Point { x, y }) => {
                    let known = used.iter().map(|(view, _)| *view).collect();
                    match self.view_at(known, is_named, (*x, *y), until) {
                        Ok(found) => {
                            (*x, *y) = found.point;
                            used.extend(found.held.map(|held| (found.view, held)));
                            let is = |(view, _): &(usize, Held)| *view == found.view;
                            used.iter().position(is).expect("a view that is known")
                        }
                        Err(why) => {
                            said = problem(why);
                            break;
                        }
                    }
                }
                Some(_) => 0,
                None if writes => cursor,
                None => 0,
            };
            if matches!(step, PageStep::Click { .. } | PageStep::Type { .. }) {
                cursor = at;
            }
            match used[at].1.act(&step, &mut waited) {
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
        for (_, held) in used {
            held.release();
        }
        said["steps_done"] = json!(done);
        // The page dealt with these texts itself, so what came of them has to be looked at.
        said["by_page"] = json!(by_page);
        Ok(said)
    }

    /// The topmost view at a point of the first of `known`, the views of this call. If the call named
    /// that one, another one over it there is refused.
    fn view_at(
        &self,
        known: Vec<usize>,
        is_named: bool,
        point: (u32, u32),
        until: Instant,
    ) -> Result<Found, String> {
        self.on_main(move |app, mtm| {
            // Not by its title again, which another one may have by now.
            let web = place::still(known[0]).ok_or("the page is gone")?;
            let (web, point) = match place::at_point(&web, point) {
                Some((top, _)) if is_named && top != web => {
                    return Err("another page lies over that point".to_owned());
                }
                Some(found) => found,
                // Outside of it, which the step says itself.
                None => (web, point),
            };
            let view = Retained::as_ptr(&web) as usize;
            let is_new = !known.contains(&view);
            Ok(Found {
                view,
                point,
                held: is_new.then(|| held(app, &web, until, mtm)),
            })
        })?
    }

    fn console(&self) -> Result<Value, String> {
        let (tell, told) = mpsc::channel();
        self.on_main(move |_, mtm| place::view_of(None).map(|web| console::ask(&web, tell, mtm)))??;
        waited(&told, "the page doesn't say what it logged")
    }
}

struct Found {
    /// Which view it is. Compared, never read through.
    view: usize,
    /// The point in it.
    point: (u32, u32),
    /// Its steps, if the call had none in it yet.
    held: Option<Held>,
}

fn held(app: &AppHandle, web: &Retained<WKWebView>, until: Instant, mtm: MainThreadMarker) -> Held {
    let commands = if place::is_own(web) {
        CommandKeys::OfCombine
    } else {
        CommandKeys::Refused
    };
    let way = app.clone();
    let on_main = Box::new(move |call: Box<dyn FnOnce() + Send>| {
        let _ = way.run_on_main_thread(call);
    });
    let hold = Arc::new(Hold::default());
    use_this_view(web, on_main, commands, hold, until, mtm)
}

/// Where a step says that it is done.
fn place_of(step: &mut PageStep) -> Option<&mut PageAt> {
    match step {
        PageStep::Click { at } | PageStep::Choose { at, .. } => Some(at),
        PageStep::Type { at, .. } | PageStep::Scroll { at, .. } => at.as_mut(),
        PageStep::Key { .. } | PageStep::Go { .. } | PageStep::Wait { .. } => None,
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
