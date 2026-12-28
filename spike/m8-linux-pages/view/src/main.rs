//! THROWAWAY (#555). A Tauri window with web pages beside its own page, as Combine's are on macOS.
//! Reads one JSON command a line on stdin and answers each with one JSON line on stdout.
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::io::{BufRead, Write};
use std::ptr::{null, null_mut};
use std::rc::Rc;

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use serde_json::{json, Value};
use tauri::Manager;
use webkit2gtk::*;
use webkit2gtk::SettingsExt;
use wry::{WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

struct Page {
    web: wry::WebView,
    /// The box of its own that holds the view; the overlay places the box.
    holder: gtk::Box,
    rect: [i32; 4],
    under: bool,
    _context: wry::WebContext,
}

#[derive(Default)]
struct State {
    overlay: Option<gtk::Overlay>,
    app: Option<webkit2gtk::WebView>,
    pages: HashMap<String, Page>,
}

thread_local! { static STATE: RefCell<State> = RefCell::default(); }

fn say(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

#[tauri::command]
fn secret() -> &'static str {
    say(json!({"event": "SECRET CALLED"}));
    "secret"
}

/// GTK asks where each child of the overlay goes.
unsafe extern "C" fn child_position(_: *mut c_void, widget: *mut gtk::ffi::GtkWidget, rect: *mut gtk::gdk::ffi::GdkRectangle, _: *mut c_void) -> i32 {
    STATE.with(|s| {
        let Ok(s) = s.try_borrow() else { return 0 };
        for p in s.pages.values() {
            let w: *mut gtk::ffi::GtkWidget = p.holder.upcast_ref::<gtk::Widget>().to_glib_none().0;
            if w == widget {
                let [x, y, width, height] = p.rect;
                *rect = gtk::gdk::ffi::GdkRectangle { x, y, width, height };
                return 1;
            }
        }
        0
    })
}

/// Puts Tauri's view into an overlay, over an empty background, so that others can lie under and over it.
fn rebuild(app: &webkit2gtk::WebView) -> gtk::Overlay {
    let parent = app.parent().unwrap().downcast::<gtk::Container>().unwrap();
    say(json!({"event": "parent", "of": parent.type_().name(), "window": parent.has_window()}));
    let overlay = gtk::Overlay::new();
    let ground = gtk::DrawingArea::new();
    overlay.add(&ground);
    parent.remove(app);
    overlay.add_overlay(app);
    parent.add(&overlay);
    if let Some(b) = parent.downcast_ref::<gtk::Box>() {
        b.set_child_packing(&overlay, true, true, 0, gtk::PackType::Start);
    }
    app.set_background_color(&gtk::gdk::RGBA::new(0., 0., 0., 0.));
    unsafe {
        let o: *mut gtk::ffi::GtkOverlay = overlay.to_glib_none().0;
        let f: unsafe extern "C" fn() = std::mem::transmute(child_position as *const ());
        gtk::glib::gobject_ffi::g_signal_connect_data(o.cast(), c"get-child-position".as_ptr(), Some(f), null_mut(), None, 0);
    }
    overlay.show_all();
    overlay
}

fn order(s: &State, id: &str) {
    // Pages under the app's page come before it in the overlay's children, the others after it.
    let (o, app, p) = (s.overlay.as_ref().unwrap(), s.app.as_ref().unwrap(), &s.pages[id]);
    if p.under {
        o.reorder_overlay(&p.holder, 0);
    } else {
        let _ = app;
        o.reorder_overlay(&p.holder, -1);
    }
}

fn rect(c: &Value) -> [i32; 4] {
    let r = &c["rect"];
    [0, 1, 2, 3].map(|i| r[i].as_i64().unwrap_or(0) as i32)
}

type Then = Box<dyn FnOnce(Result<*mut webkit2gtk_sys::WebKitUserContentFilter, String>)>;

unsafe extern "C" fn saved(store: *mut gtk::glib::gobject_ffi::GObject, res: *mut gtk::gio::ffi::GAsyncResult, data: *mut c_void) {
    let then = Box::from_raw(data as *mut Then);
    let mut error = null_mut();
    let f = webkit2gtk_sys::webkit_user_content_filter_store_save_finish(store.cast(), res, &mut error);
    then(if error.is_null() { Ok(f) } else { Err(CStr::from_ptr((*error).message).to_string_lossy().into_owned()) });
}

fn compile(rules: &str, then: Then) {
    unsafe {
        let store = webkit2gtk_sys::webkit_user_content_filter_store_new(c"/tmp/view-filters".as_ptr());
        let bytes = gtk::glib::Bytes::from(rules.as_bytes());
        webkit2gtk_sys::webkit_user_content_filter_store_save(store, c"page".as_ptr(), bytes.to_glib_none().0, null_mut(), Some(saved), Box::into_raw(Box::new(then)).cast());
    }
}

fn open(c: Value) {
    let id = c["id"].as_str().unwrap().to_owned();
    let rules = c["rules"].as_str().map(str::to_owned);
    let go = move |filter: Option<*mut webkit2gtk_sys::WebKitUserContentFilter>| {
        let html = c["html"].as_str().unwrap_or("").to_owned();
        let csp = c["csp"].as_str().map(str::to_owned);
        let mut context = wry::WebContext::new(c["store"].as_str().map(Into::into));
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let visible = c["visible"].as_bool().unwrap_or(true);
        let events = id.clone();
        let nav = id.clone();
        let web = WebViewBuilder::new_with_web_context(&mut context)
            .with_incognito(c["store"].is_null())
            .with_focused(false)
            .with_custom_protocol("combine-page".into(), move |_, request| {
                let mut r = wry::http::Response::builder().header("Content-Type", "text/html");
                if let Some(csp) = &csp {
                    r = r.header("Content-Security-Policy", csp);
                }
                say(json!({"event": "served", "id": events, "uri": request.uri().to_string()}));
                r.body(html.clone().into_bytes().into()).unwrap()
            })
            .with_navigation_handler(move |u| {
                let ok = u.starts_with("combine-page://k555/") || u == "about:blank";
                say(json!({"event": "navigate", "id": nav, "to": u, "ok": ok}));
                ok
            })
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .build_gtk(&holder);
        let web = match web {
            Ok(w) => w,
            Err(e) => return say(json!({"done": "open", "error": e.to_string()})),
        };
        let view = web.webview();
        let settings = WebViewExt::settings(&view).unwrap();
        settings.set_enable_webrtc(false);
        settings.set_enable_developer_extras(false);
        if c["sandbox"].as_bool() == Some(true) {
            view.context().unwrap().set_sandbox_enabled(true);
        }
        if let Some(f) = filter {
            let m = view.user_content_manager().unwrap();
            unsafe { webkit2gtk_sys::webkit_user_content_manager_add_filter(m.to_glib_none().0, f) };
        }
        let me = id.clone();
        view.connect_load_changed(move |_, e| {
            if e == LoadEvent::Finished {
                say(json!({"event": "loaded", "id": me}));
            }
        });
        let me = id.clone();
        view.connect_button_press_event(move |_, e| {
            say(json!({"event": "pressed", "id": me, "made up": unsafe { (*(e.as_ptr() as *const gtk::gdk::ffi::GdkEventButton)).send_event != 0 }}));
            gtk::glib::Propagation::Proceed
        });
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            let o = s.overlay.clone().unwrap();
            s.pages.insert(id.clone(), Page { web, holder: holder.clone(), rect: rect(&c), under: c["under"].as_bool().unwrap_or(false), _context: context });
            drop(s);
            o.add_overlay(&holder);
        });
        STATE.with(|s| order(&s.borrow(), &id));
        holder.show_all();
        if !visible {
            holder.hide();
        }
        STATE.with(|s| s.borrow().pages[&id].web.load_url("combine-page://k555/index.html").unwrap());
        say(json!({"done": "open"}));
    };
    match rules {
        Some(r) => compile(&r, Box::new(move |f| match f {
            Ok(f) => go(Some(f)),
            Err(e) => say(json!({"done": "open", "error": e})),
        })),
        None => go(None),
    }
}

fn view_of(id: &str) -> Option<webkit2gtk::WebView> {
    STATE.with(|s| {
        let s = s.borrow();
        if id == "app" { s.app.clone() } else { s.pages.get(id).map(|p| p.web.webview()) }
    })
}

fn run(c: Value, app: tauri::AppHandle) {
    let id = c["id"].as_str().unwrap_or("").to_owned();
    let op = c["do"].as_str().unwrap_or("").to_owned();
    match op.as_str() {
        "open" => return open(c),
        "place" => STATE.with(|s| {
            let holder = {
                let mut s = s.borrow_mut();
                let p = s.pages.get_mut(&id).unwrap();
                p.rect = rect(&c);
                p.under = c["under"].as_bool().unwrap_or(false);
                p.holder.clone()
            };
            order(&s.borrow(), &id);
            holder.queue_resize();
        }),
        "show" => {
            let holder = STATE.with(|s| s.borrow().pages[&id].holder.clone());
            holder.set_visible(c["visible"].as_bool().unwrap());
        }
        "close" => {
            let p = STATE.with(|s| s.borrow_mut().pages.remove(&id)).unwrap();
            let holder = p.holder.clone();
            drop(p);
            unsafe { holder.destroy() };
        }
        "focus" => view_of(&id).unwrap().grab_focus(),
        "js" => {
            let done = c["n"].clone();
            view_of(&id).unwrap().call_async_javascript_function(
                &format!("return JSON.stringify(await (async()=>{{{}}})()??null)", c["body"].as_str().unwrap()),
                None, c["world"].as_str(), None, gtk::gio::Cancellable::NONE,
                move |r| say(match r {
                    Ok(v) => json!({"done": "js", "n": done, "value": serde_json::from_str::<Value>(&v.to_string()).unwrap_or(Value::Null)}),
                    Err(e) => json!({"done": "js", "n": done, "error": e.to_string()}),
                }),
            );
            return;
        }
        "picture" => {
            let path = c["path"].as_str().unwrap().to_owned();
            view_of(&id).unwrap().snapshot(SnapshotRegion::Visible, SnapshotOptions::NONE, gtk::gio::Cancellable::NONE, move |r| match r {
                Ok(s) => {
                    let image = gtk::cairo::ImageSurface::try_from(s).unwrap();
                    let mut f = std::fs::File::create(path).unwrap();
                    image.write_to_png(&mut f).unwrap();
                    say(json!({"done": "picture", "size": [image.width(), image.height()]}));
                }
                Err(e) => say(json!({"done": "picture", "error": e.to_string()})),
            });
            return;
        }
        "state" => {
            let s = STATE.with(|s| {
                let s = s.borrow();
                let at = |w: &gtk::Widget| { let a = w.allocation(); json!([a.x(), a.y(), a.width(), a.height(), w.is_mapped(), w.has_focus()]) };
                let mut m = serde_json::Map::new();
                m.insert("app".into(), at(s.app.as_ref().unwrap().upcast_ref()));
                for (k, p) in &s.pages {
                    m.insert(k.clone(), at(p.web.webview().upcast_ref()));
                }
                m
            });
            let w = app.get_webview_window("main").unwrap();
            return say(json!({"done": "state", "views": s, "window": w.inner_size().map(|s| [s.width, s.height]).unwrap_or_default(), "minimum": w.gtk_window().map(|w| w.preferred_size().0.width).unwrap_or(-1)}));
        }
        "resize" => {
            let r = rect(&c);
            let _ = app.get_webview_window("main").unwrap().set_size(tauri::LogicalSize::new(r[2], r[3]));
        }
        "quit" => return app.exit(0),
        _ => return say(json!({"done": op, "error": "unknown"})),
    }
    say(json!({"done": op}));
}

fn main() {
    let _ = (null::<u8>(), CString::default(), Rc::new(()));
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![secret])
        .setup(|app| {
            let handle = app.handle().clone();
            app.get_webview_window("main").unwrap().with_webview(move |w| {
                let web = w.inner();
                if std::env::var_os("LEAVE").is_none() {
                    let overlay = rebuild(&web);
                    STATE.with(|s| s.borrow_mut().overlay = Some(overlay));
                }
                STATE.with(|s| s.borrow_mut().app = Some(web));
                say(json!({"event": "ready"}));
            })?;
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    let Ok(c) = serde_json::from_str::<Value>(&line) else { continue };
                    let h = handle.clone();
                    let _ = handle.run_on_main_thread(move || run(c, h));
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .unwrap();
}
