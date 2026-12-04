//! What Combine reads of herdr's client config: where it lives, which layout it shows, and the
//! look that results. Read-only. This file is the only one that names herdr's folder, and
//! `home_from_process_env` is the only read of the process environment in the look layer.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use super::settings::{is_preset_name, is_valid_font_name};

/// herdr's client config folder: the real path, and the text to show for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrHome {
    pub path: PathBuf,
    /// The path with the user's home folder shown as `~`.
    pub display: String,
}

fn absolute(text: Option<OsString>) -> Option<PathBuf> {
    text.map(PathBuf::from).filter(|p| p.is_absolute())
}

/// `herdr_app_home` (`$HERDR_APP_HOME`) when it is an absolute path, else `<home>/.config/herdr-app`
/// when `home` (`$HOME`) is an absolute path. `XDG_CONFIG_HOME` is not read.
pub fn home_from_env(
    herdr_app_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<HerdrHome> {
    let home = absolute(home);
    let path = absolute(herdr_app_home)
        .or_else(|| home.as_ref().map(|h| h.join(".config").join("herdr-app")))?;
    let display = display_home(&path, home.as_deref());
    Some(HerdrHome { path, display })
}

/// The herdr folder for this process's environment.
pub fn home_from_process_env() -> Option<HerdrHome> {
    home_from_env(std::env::var_os("HERDR_APP_HOME"), std::env::var_os("HOME"))
}

/// `path` with the `home` prefix shown as `~`.
pub fn display_home(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// `^[A-Za-z0-9][A-Za-z0-9 _.-]{0,127}$`: a name safe to use as a file name under herdr's folder.
pub fn is_safe_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
}

/// The layout herdr shows: `shared.json`'s `layout` when it is a safe name, else `main`.
pub fn shown_layout(shared: Option<&Map<String, Value>>) -> String {
    shared
        .and_then(|shared| shared.get("layout"))
        .and_then(Value::as_str)
        .filter(|name| is_safe_name(name))
        .unwrap_or("main")
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HerdrStatus {
    Present,
    Absent,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
}

/// The theme herdr shows: a name, or a light and dark pair whose halves may be unset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HerdrTheme {
    Name(String),
    Pair {
        light: Option<String>,
        dark: Option<String>,
    },
}

/// herdr's look, resolved per key: the layout file's own value, else `settings.json`'s. Unset
/// keys stay `None`; the web fills them with herdr's defaults.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HerdrLook {
    pub layout: String,
    pub theme: Option<HerdrTheme>,
    /// The raw theme files for the non-preset theme names, as read.
    pub themes: BTreeMap<String, Value>,
    pub colors: BTreeMap<String, String>,
    pub font: Option<String>,
    pub font_size: Option<f64>,
    pub font_weight: Option<f64>,
    pub font_weight_bold: Option<f64>,
    pub ui_font: Option<String>,
    pub terminal_line_height: Option<f64>,
    pub terminal_cell_width: Option<f64>,
    pub minimum_contrast: Option<f64>,
    pub appearance: Option<Appearance>,
    pub zoom: Option<f64>,
}

/// What Combine reports about herdr's folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HerdrReport {
    /// 1 after the first read; up by 1 with each changed report.
    pub revision: u64,
    pub status: HerdrStatus,
    pub home: String,
    /// `<relative file>: <reason>` when unreadable.
    pub detail: Option<String>,
    pub look: Option<HerdrLook>,
}

fn string_of(level: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    level?.get(key)?.as_str().map(str::to_string)
}

fn font_of(level: Option<&Map<String, Value>>, key: &str) -> Option<String> {
    string_of(level, key).filter(|name| is_valid_font_name(name))
}

fn number_of(level: Option<&Map<String, Value>>, key: &str) -> Option<f64> {
    level?.get(key)?.as_f64().filter(|n| n.is_finite())
}

fn theme_of(level: Option<&Map<String, Value>>) -> Option<HerdrTheme> {
    match level?.get("theme")? {
        Value::String(name) => Some(HerdrTheme::Name(name.clone())),
        Value::Object(pair) => Some(HerdrTheme::Pair {
            light: string_of(Some(pair), "light"),
            dark: string_of(Some(pair), "dark"),
        }),
        _ => None,
    }
}

fn colors_of(level: Option<&Map<String, Value>>, into: &mut BTreeMap<String, String>) {
    let Some(colors) = level
        .and_then(|l| l.get("colors"))
        .and_then(Value::as_object)
    else {
        return;
    };
    for (name, colour) in colors {
        if let Some(colour) = colour.as_str() {
            into.insert(name.clone(), colour.to_string());
        }
    }
}

/// Resolves herdr's look for `layout`. A key takes the layout file's root value, else
/// `settings.json`'s; `colors` merge name by name, the layout's on top. `minimum_contrast`,
/// `appearance` and `zoom` come from `settings.json` only. A value of the wrong type, or a font
/// that fails the font-name rule, counts as unset at its level. `themes` is left for the caller
/// to fill from the theme files.
pub fn look_from(
    settings: &Map<String, Value>,
    layout_root: Option<&Map<String, Value>>,
    layout: &str,
) -> HerdrLook {
    let levels = [layout_root, Some(settings)];
    let first_number = |key: &str| levels.iter().find_map(|level| number_of(*level, key));
    let mut colors = BTreeMap::new();
    colors_of(Some(settings), &mut colors);
    colors_of(layout_root, &mut colors);
    let appearance = match string_of(Some(settings), "appearance").as_deref() {
        Some("light") => Some(Appearance::Light),
        Some("dark") => Some(Appearance::Dark),
        _ => None,
    };
    HerdrLook {
        layout: layout.to_string(),
        theme: levels.iter().find_map(|level| theme_of(*level)),
        themes: BTreeMap::new(),
        colors,
        font: levels.iter().find_map(|level| font_of(*level, "font")),
        font_size: first_number("font_size"),
        font_weight: first_number("font_weight"),
        font_weight_bold: first_number("font_weight_bold"),
        ui_font: levels.iter().find_map(|level| font_of(*level, "ui_font")),
        terminal_line_height: first_number("terminal_line_height"),
        terminal_cell_width: first_number("terminal_cell_width"),
        minimum_contrast: number_of(Some(settings), "minimum_contrast"),
        appearance,
        zoom: number_of(Some(settings), "zoom"),
    }
}

/// The theme files to read: each safe, non-preset name the theme choice uses, once, sorted.
pub fn theme_file_names(theme: Option<&HerdrTheme>) -> Vec<String> {
    let names: Vec<&String> = match theme {
        None => Vec::new(),
        Some(HerdrTheme::Name(name)) => vec![name],
        Some(HerdrTheme::Pair { light, dark }) => light.iter().chain(dark.iter()).collect(),
    };
    let mut names: Vec<String> = names
        .into_iter()
        .filter(|name| !is_preset_name(name) && is_safe_name(name))
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().expect("an object").clone()
    }

    #[test]
    fn home_prefers_absolute_herdr_app_home() {
        let home = Some(OsString::from("/Users/example"));
        let explicit = home_from_env(Some("/srv/herdr-config".into()), home.clone());
        assert_eq!(
            explicit,
            Some(HerdrHome {
                path: "/srv/herdr-config".into(),
                display: "/srv/herdr-config".to_string()
            })
        );
        let under_home = home_from_env(Some("/Users/example/cfg/herdr".into()), home.clone());
        assert_eq!(under_home.expect("home").display, "~/cfg/herdr");
        for unusable in [
            Some(OsString::from("relative/path")),
            Some(OsString::new()),
            None,
        ] {
            let fallback = home_from_env(unusable, home.clone()).expect("falls back");
            assert_eq!(fallback.path, Path::new("/Users/example/.config/herdr-app"));
            assert_eq!(fallback.display, "~/.config/herdr-app");
        }
        assert_eq!(home_from_env(None, None), None);
        assert_eq!(home_from_env(None, Some("relative".into())), None);
        assert_eq!(
            home_from_env(Some("/srv/x".into()), None)
                .expect("no home needed")
                .display,
            "/srv/x"
        );
    }

    #[test]
    fn safe_names_and_the_shown_layout() {
        for good in ["main", "Terminals", "my layout.v2", "a-b_c"] {
            assert!(is_safe_name(good), "{good}");
        }
        for bad in ["", ".hidden", "-x", "a/b", "../x", " lead", "a\\b", "é"] {
            assert!(!is_safe_name(bad), "{bad}");
        }
        assert!(is_safe_name(&"a".repeat(128)));
        assert!(!is_safe_name(&"a".repeat(129)));
        assert_eq!(shown_layout(None), "main");
        assert_eq!(
            shown_layout(Some(&object(json!({"layout": "work"})))),
            "work"
        );
        assert_eq!(
            shown_layout(Some(&object(json!({"layout": "../x"})))),
            "main"
        );
        assert_eq!(shown_layout(Some(&object(json!({"layout": 3})))), "main");
    }

    #[test]
    fn layout_root_wins_per_key() {
        let settings = object(json!({
            "theme": "ink", "font": "Settings Mono", "font_size": 13, "font_weight": 400,
            "terminal_cell_width": 1.2, "minimum_contrast": 3, "appearance": "dark", "zoom": 1.5
        }));
        let layout = object(json!({
            "theme": {"light": "paper"}, "font": "Layout Mono", "font_size": 16,
            "minimum_contrast": 9, "appearance": "light", "zoom": 3
        }));
        let look = look_from(&settings, Some(&layout), "work");
        assert_eq!(look.layout, "work");
        assert_eq!(
            look.theme,
            Some(HerdrTheme::Pair {
                light: Some("paper".to_string()),
                dark: None
            })
        );
        assert_eq!(look.font.as_deref(), Some("Layout Mono"));
        assert_eq!(look.font_size, Some(16.0));
        assert_eq!(look.font_weight, Some(400.0));
        assert_eq!(look.terminal_cell_width, Some(1.2));
        assert_eq!(look.font_weight_bold, None);
        // From settings only.
        assert_eq!(look.minimum_contrast, Some(3.0));
        assert_eq!(look.appearance, Some(Appearance::Dark));
        assert_eq!(look.zoom, Some(1.5));
        let alone = look_from(&settings, None, "main");
        assert_eq!(alone.theme, Some(HerdrTheme::Name("ink".to_string())));
        assert_eq!(alone.font.as_deref(), Some("Settings Mono"));
    }

    #[test]
    fn colors_merge_settings_then_layout() {
        let settings = object(json!({"colors": {"accent": "#111111", "muted": "ansi8", "bad": 3}}));
        let layout = object(json!({"colors": {"accent": "#222222", "dim": "ansi7"}}));
        let look = look_from(&settings, Some(&layout), "main");
        let expected: BTreeMap<String, String> =
            [("accent", "#222222"), ("dim", "ansi7"), ("muted", "ansi8")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        assert_eq!(look.colors, expected);
    }

    #[test]
    fn invalid_font_name_falls_to_next_level() {
        let settings = object(json!({"font": "Settings Mono", "ui_font": "Settings Sans"}));
        let layout = object(json!({"font": "Bad'Font", "ui_font": 4, "font_size": "big"}));
        let look = look_from(&settings, Some(&layout), "main");
        assert_eq!(look.font.as_deref(), Some("Settings Mono"));
        assert_eq!(look.ui_font.as_deref(), Some("Settings Sans"));
        assert_eq!(look.font_size, None);
        let neither = look_from(&object(json!({"font": "A,B"})), Some(&layout), "main");
        assert_eq!(neither.font, None);
    }

    #[test]
    fn theme_file_names_skip_presets_and_unsafe_names() {
        let pair = HerdrTheme::Pair {
            light: Some("paper".to_string()),
            dark: Some("midnight".to_string()),
        };
        assert_eq!(theme_file_names(Some(&pair)), ["midnight"]);
        let both = HerdrTheme::Pair {
            light: Some("dusk".to_string()),
            dark: Some("dusk".to_string()),
        };
        assert_eq!(theme_file_names(Some(&both)), ["dusk"]);
        let unsafe_name = HerdrTheme::Name("../outside".to_string());
        assert!(theme_file_names(Some(&unsafe_name)).is_empty());
        assert!(theme_file_names(None).is_empty());
    }
}
