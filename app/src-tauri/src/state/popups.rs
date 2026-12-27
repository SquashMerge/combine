//! Where the user left the app's popups, one place and size for each: `<client data>/popups.json`.
//! It belongs to the app and not to a host. What can't be read counts as never moved, and the next
//! write replaces it: the file holds nothing but sizes and places.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::file::{read_bounded, StateFile};

pub const FILE_NAME: &str = "popups.json";
const VERSION: u64 = 1;
const MAX_FILE_BYTES: u64 = 16 * 1024;
/// The largest coordinate or size kept, as in the webview (`popupBox.ts`).
const MAX_STORED: u32 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Popup {
    Detail,
    Records,
}

/// In CSS pixels from the window's top left corner. No width or no height means the popup's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupBox {
    pub left: u32,
    pub top: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl PopupBox {
    /// The webview's rules for a box it can draw (`parsePopupBox`).
    fn usable(&self) -> bool {
        let size = |length: Option<u32>| length.is_none_or(|px| (1..=MAX_STORED).contains(&px));
        self.left <= MAX_STORED && self.top <= MAX_STORED && size(self.width) && size(self.height)
    }
}

pub struct PopupBoxes {
    disk: StateFile,
}

impl PopupBoxes {
    pub fn new(data_dir: PathBuf) -> PopupBoxes {
        PopupBoxes {
            disk: StateFile::new(data_dir.join(FILE_NAME)),
        }
    }

    /// The places the file holds. One that can't be used is left out, and doesn't take the other
    /// popup's with it.
    pub fn load(&self) -> BTreeMap<Popup, PopupBox> {
        let Some(mut file) = self.read() else {
            return BTreeMap::new();
        };
        if file["version"] != json!(VERSION) {
            return BTreeMap::new();
        }
        [(Popup::Detail, "detail"), (Popup::Records, "records")]
            .into_iter()
            .filter_map(|(popup, name)| {
                let value = file["popups"].get_mut(name)?.take();
                let place: PopupBox = serde_json::from_value(value).ok()?;
                place.usable().then_some((popup, place))
            })
            .collect()
    }

    fn read(&self) -> Option<Value> {
        let bytes = read_bounded(self.disk.path(), MAX_FILE_BYTES).ok()??;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return None;
        }
        let file: Value = serde_json::from_slice(&bytes).ok()?;
        (file.is_object() && file["popups"].is_object()).then_some(file)
    }

    /// Stores one popup's place, or removes it with `None`. The lock is held from the read to the
    /// rename, so another Combine's change to the other popup isn't lost.
    pub fn set(&self, popup: Popup, place: Option<PopupBox>) -> io::Result<()> {
        if place.is_some_and(|place| !place.usable()) {
            return Err(io::Error::other("the place is out of range"));
        }
        let _lock = self.disk.lock()?;
        let mut popups = self.load();
        match place {
            Some(place) => popups.insert(popup, place),
            None => popups.remove(&popup),
        };
        let mut bytes = serde_json::to_vec_pretty(&json!({"version": VERSION, "popups": popups}))?;
        bytes.push(b'\n');
        self.disk.write(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::super::testing::TestDir;
    use super::*;

    const MOVED: PopupBox = PopupBox {
        left: 40,
        top: 60,
        width: None,
        height: None,
    };
    const SIZED: PopupBox = PopupBox {
        left: 12,
        top: 12,
        width: Some(1400),
        height: Some(900),
    };

    fn at(dir: &TestDir) -> PopupBoxes {
        PopupBoxes::new(dir.path().to_owned())
    }

    #[test]
    fn each_popup_keeps_its_own_place_across_a_restart() {
        let dir = TestDir::new();
        assert!(at(&dir).load().is_empty());
        at(&dir).set(Popup::Detail, Some(SIZED)).unwrap();
        at(&dir).set(Popup::Records, Some(MOVED)).unwrap();
        let both = BTreeMap::from([(Popup::Detail, SIZED), (Popup::Records, MOVED)]);
        assert_eq!(at(&dir).load(), both);
        at(&dir).set(Popup::Detail, None).unwrap();
        assert_eq!(at(&dir).load(), BTreeMap::from([(Popup::Records, MOVED)]));
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [FILE_NAME, "popups.json.lock"],
            "no temp file is left"
        );
        let mode = fs::metadata(dir.path().join(FILE_NAME))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn what_cant_be_used_counts_as_never_moved_and_the_next_write_replaces_it() {
        let huge = format!(
            r#"{{"version":1,"popups":{{}},"x":"{}"}}"#,
            "x".repeat(MAX_FILE_BYTES as usize)
        );
        for text in [
            "",
            "{",
            "[]",
            "{}",
            r#"{"version":1}"#,
            r#"{"version":2,"popups":{"detail":{"left":1,"top":1}}}"#,
            &huge,
        ] {
            let dir = TestDir::new();
            fs::write(dir.path().join(FILE_NAME), text).unwrap();
            assert!(at(&dir).load().is_empty(), "{:.60}", text);
            at(&dir).set(Popup::Detail, Some(SIZED)).unwrap();
            assert_eq!(at(&dir).load(), BTreeMap::from([(Popup::Detail, SIZED)]));
        }
    }

    #[test]
    fn a_bad_place_doesnt_take_the_other_popups_with_it() {
        let cases = include_str!("../../../web/test/fixtures/popup-box-rules.json");
        let cases: Value = serde_json::from_str(cases).unwrap();
        let list = |name: &str| cases[name].as_array().unwrap().clone();
        for good in list("good") {
            let dir = TestDir::new();
            let text = json!({"version": 1, "popups": {"detail": good}});
            fs::write(dir.path().join(FILE_NAME), text.to_string()).unwrap();
            assert_eq!(at(&dir).load().len(), 1, "{good}");
        }
        for bad in list("bad") {
            let dir = TestDir::new();
            let text = format!(
                r#"{{"version":1,"popups":{{"detail":{bad},"records":{{"left":40,"top":60}}}}}}"#
            );
            fs::write(dir.path().join(FILE_NAME), text).unwrap();
            assert_eq!(
                at(&dir).load(),
                BTreeMap::from([(Popup::Records, MOVED)]),
                "{bad}"
            );
            at(&dir).set(Popup::Records, Some(SIZED)).unwrap();
            let file: Value =
                serde_json::from_slice(&fs::read(dir.path().join(FILE_NAME)).unwrap()).unwrap();
            assert!(file["popups"].get("detail").is_none(), "{bad}");
        }
    }
    #[test]
    fn a_place_out_of_range_is_not_stored() {
        let dir = TestDir::new();
        at(&dir).set(Popup::Detail, Some(MOVED)).unwrap();
        let wide = PopupBox {
            width: Some(MAX_STORED + 1),
            ..MOVED
        };
        assert!(at(&dir).set(Popup::Detail, Some(wide)).is_err());
        assert_eq!(at(&dir).load(), BTreeMap::from([(Popup::Detail, MOVED)]));
    }

    /// Two `PopupBoxes` share nothing but the lock file, as two processes do.
    #[test]
    fn two_combines_never_lose_each_others_place() {
        for _ in 0..30 {
            let dir = TestDir::new();
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                for (popup, place) in [(Popup::Detail, SIZED), (Popup::Records, MOVED)] {
                    let (dir, start) = (&dir, &start);
                    scope.spawn(move || {
                        let boxes = at(dir);
                        start.wait();
                        boxes.set(popup, Some(place)).unwrap();
                    });
                }
            });
            assert_eq!(at(&dir).load().len(), 2);
        }
    }
}
