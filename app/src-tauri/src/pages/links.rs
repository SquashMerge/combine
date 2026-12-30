//! Where a page may go, decided over plain values: its engine says what it asks for, and hears
//! whether it may. A link to a site is handed on for the user to open.

use combine_protocol::AppAddress;

use super::address::PageKey;
use super::console::{cut, ConsoleLine};
use super::engine::ViewEvent;

/// What a refusal shows of an address or a dialog's text.
pub const SHOWN_MAX_BYTES: usize = 300;
pub const NO_WINDOW: &str = "A page can't open a window:";

/// Whose page a view shows.
pub enum Home {
    /// A web panel's: its own files, and nothing else.
    Page(PageKey),
    /// A running app's: its origin, with any frame it likes in it.
    App(AppAddress),
}

/// Where something is to be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// In the page's place.
    Page,
    /// In a frame of the page.
    Frame,
    /// In a window of its own.
    Window,
}

/// What a page asks to be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// Its address, or the start of one longer than any link is.
    pub to: String,
    pub into: Where,
    pub download: bool,
    /// A link was pressed, by the user or a script.
    pub pressed: bool,
}

pub fn refused(what: impl Into<String>) -> ViewEvent {
    ViewEvent::Console(ConsoleLine::refused(what))
}

/// Hands on a pressed link to a site, or refuses what it was.
pub fn link_or_refusal(load: &Load, what: &str) -> ViewEvent {
    let to = load.to.clone();
    if load.pressed && to.starts_with("https://") {
        ViewEvent::LinkPressed(to)
    } else {
        refused(format!("{what} {}", cut(to, SHOWN_MAX_BYTES)))
    }
}

/// None when the page may go there: to its own files, or a frame it writes itself.
pub fn judge(home: &Home, load: &Load) -> Option<ViewEvent> {
    if load.download {
        return Some(refused("A page can't download files."));
    }
    let key = match home {
        Home::Page(key) => key,
        Home::App(app) => return judge_app(app, load),
    };
    let own = match load.into {
        Where::Window => return Some(link_or_refusal(load, NO_WINDOW)),
        Where::Page => key.owns(&load.to),
        Where::Frame => load.to.starts_with("about:"),
    };
    (!own).then(|| link_or_refusal(load, "A page can't go to"))
}

/// None when an app's page may go there. A frame of it may go anywhere, as in a browser.
fn judge_app(app: &AppAddress, load: &Load) -> Option<ViewEvent> {
    if load.into == Where::Frame || app.owns(&load.to) || load.to == "about:blank" {
        return None;
    }
    Some(elsewhere(load.to.clone(), "A page can't go to"))
}

/// A new window of an app's page: None when what it shows takes the page's place.
pub fn judge_window(app: &AppAddress, to: String) -> Option<ViewEvent> {
    (!app.owns(&to)).then(|| elsewhere(to, NO_WINDOW))
}

/// Offers a site an app leads to, or refuses what it was.
pub fn elsewhere(to: String, what: &str) -> ViewEvent {
    if to.starts_with("https://") || to.starts_with("http://") {
        ViewEvent::LinkPressed(to)
    } else {
        refused(format!("{what} {}", cut(to, SHOWN_MAX_BYTES)))
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::HostId;

    use super::super::address::PageRef;
    use super::super::console::Level;
    use super::*;

    const SITE: &str = "https://example.com/a";

    fn key(panel: &str) -> PageKey {
        let page = PageRef {
            host: HostId("h".to_owned()),
            space: "/s".to_owned(),
            panel: panel.to_owned(),
        };
        PageKey::new(&page, "r")
    }

    fn load(to: &str, into: Where) -> Load {
        Load {
            to: to.to_owned(),
            into,
            download: false,
            pressed: false,
        }
    }

    fn pressed(to: &str, into: Where) -> Load {
        Load {
            pressed: true,
            ..load(to, into)
        }
    }

    fn link(to: &str) -> Option<ViewEvent> {
        Some(ViewEvent::LinkPressed(to.to_owned()))
    }

    #[track_caller]
    fn says(event: Option<ViewEvent>, what: &str) {
        let Some(ViewEvent::Console(line)) = event else {
            panic!("not refused: {event:?}");
        };
        assert_eq!(line.level, Level::Refused);
        assert!(line.text.starts_with(what), "{}", line.text);
    }

    #[test]
    fn a_page_stays_at_its_own_files() {
        let home = Home::Page(key("p"));
        let own = format!("{}/docs/", key("p").origin());
        let other = format!("{}/", key("q").origin());
        assert_eq!(judge(&home, &load(&own, Where::Page)), None);
        for to in ["about:blank", "about:srcdoc"] {
            assert_eq!(judge(&home, &load(to, Where::Frame)), None);
            says(judge(&home, &load(to, Where::Page)), "A page can't go to");
        }
        for to in [&*other, SITE, "data:text/html,x", "file:///x", ""] {
            for into in [Where::Page, Where::Frame] {
                says(judge(&home, &load(to, into)), "A page can't go to");
            }
            says(judge(&home, &load(to, Where::Window)), NO_WINDOW);
        }
        // Its own files in a frame or a window would be another page of it.
        says(
            judge(&home, &load(&own, Where::Frame)),
            "A page can't go to",
        );
        says(judge(&home, &load(&own, Where::Window)), NO_WINDOW);
    }

    #[test]
    fn only_a_pressed_link_to_a_site_is_handed_on() {
        let home = Home::Page(key("p"));
        for into in [Where::Page, Where::Frame, Where::Window] {
            assert_eq!(judge(&home, &pressed(SITE, into)), link(SITE));
        }
        says(
            judge(&home, &pressed("http://example.com/", Where::Page)),
            "A page can't go to http://example.com/",
        );
        let long = format!("data:,{}", "x".repeat(5_000));
        let Some(ViewEvent::Console(line)) = judge(&home, &load(&long, Where::Page)) else {
            panic!("not refused");
        };
        assert!(line.text.len() <= SHOWN_MAX_BYTES + 30);
    }

    #[test]
    fn an_app_stays_at_its_origin_and_its_frames_go_anywhere() {
        let app = AppAddress::parse("http://localhost:3000/").unwrap();
        let home = Home::App(app.clone());
        for to in ["http://localhost:3000/cart?a#b", "about:blank"] {
            assert_eq!(judge(&home, &load(to, Where::Page)), None, "{to}");
        }
        for to in [SITE, "blob:x", "data:,x", "http://localhost:4000/"] {
            assert_eq!(judge(&home, &load(to, Where::Frame)), None, "{to}");
        }
        for into in [Where::Page, Where::Window] {
            for to in [SITE, "http://localhost:4000/", "http://127.0.0.1:3000/"] {
                assert_eq!(judge(&home, &load(to, into)), link(to));
            }
            for to in ["blob:http://localhost:3000/x", "data:,x", "file:///x"] {
                says(judge(&home, &load(to, into)), "A page can't go to");
            }
        }
        let window = |to: &str| judge_window(&app, to.to_owned());
        assert_eq!(window("http://localhost:3000/cart"), None);
        assert_eq!(window(SITE), link(SITE));
        says(
            window("about:blank"),
            "A page can't open a window: about:blank",
        );
    }

    #[test]
    fn nothing_is_downloaded() {
        let app = AppAddress::parse("http://localhost:3000/").unwrap();
        let own = format!("{}/a.zip", key("p").origin());
        let of_page = (Home::Page(key("p")), own);
        let of_app = (Home::App(app), "http://localhost:3000/a.zip".to_owned());
        for (home, to) in [of_page, of_app] {
            for into in [Where::Page, Where::Frame, Where::Window] {
                let file = Load {
                    download: true,
                    ..pressed(&to, into)
                };
                says(judge(&home, &file), "A page can't download files.");
            }
        }
    }
}
