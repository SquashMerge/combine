//! Tauri commands and the event for the look.

use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::look::herdr::HerdrReport;
use crate::look::service::{LookService, LookSink};
use crate::look::settings::AppSettings;

/// The event the webview listens on for every changed herdr look.
pub const HERDR_LOOK_EVENT: &str = "herdr-look-changed";

/// The `app_settings` reply: the stored settings, why they could not be loaded, and the base
/// that names the snapshot they came from, for `set_app_settings`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsLoadDto {
    pub settings: AppSettings,
    pub error: Option<String>,
    pub base: u64,
}

/// Publishes each changed herdr report to the webview as a `herdr-look-changed` event.
struct TauriLookSink {
    app: AppHandle,
}

impl LookSink for TauriLookSink {
    fn herdr_look_changed(&self, report: &HerdrReport) {
        if let Err(err) = self.app.emit(HERDR_LOOK_EVENT, report) {
            eprintln!("could not emit {HERDR_LOOK_EVENT}: {err}");
        }
    }
}

/// The sink the look service publishes through.
pub fn sink(app: AppHandle) -> Arc<dyn LookSink> {
    Arc::new(TauriLookSink { app })
}

/// Combine's own look settings, read from disk. A missing or invalid file gives the version
/// alone, and an invalid one also gives the error to show.
#[tauri::command]
pub fn app_settings(service: State<'_, LookService>) -> AppSettingsLoadDto {
    let view = service.app_settings();
    AppSettingsLoadDto {
        settings: view.settings,
        error: view.error,
        base: view.base,
    }
}

/// Checks and saves the settings built on the snapshot `base` names, and returns the new base.
/// An invalid file on disk is replaced only with `overwrite_invalid`; a `base` that isn't the
/// current baseline is refused as changed on disk.
#[tauri::command]
pub fn set_app_settings(
    service: State<'_, LookService>,
    settings: Value,
    overwrite_invalid: bool,
    base: u64,
) -> Result<u64, String> {
    let settings = AppSettings::from_value(settings).map_err(|err| err.to_string())?;
    service
        .set_app_settings(&settings, overwrite_invalid, base)
        .map_err(|err| err.to_string())
}

/// What the app last read of herdr's client config.
#[tauri::command]
pub fn herdr_look(service: State<'_, LookService>) -> HerdrReport {
    service.herdr_look()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::look::herdr::{Appearance, HerdrLook, HerdrStatus, HerdrTheme};
    use crate::look::testing::same_json;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn ipc_contract_names_match_fixture() {
        let contract = fixture("ipc-contract.json");
        assert_eq!(contract["herdrLookEvent"], HERDR_LOOK_EVENT);
        assert_eq!(contract["commands"]["appSettings"], "app_settings");
        assert_eq!(contract["commands"]["setAppSettings"], "set_app_settings");
        assert_eq!(contract["commands"]["herdrLook"], "herdr_look");
    }

    #[test]
    fn herdr_report_matches_fixture() {
        let fixture = fixture("herdr-look.json");
        let midnight = fixture["look"]["themes"]["midnight"].clone();
        let report = HerdrReport {
            revision: 3,
            status: HerdrStatus::Present,
            home: "~/example-herdr-home".to_string(),
            detail: None,
            look: Some(HerdrLook {
                layout: "main".to_string(),
                theme: Some(HerdrTheme::Pair {
                    light: Some("paper".to_string()),
                    dark: Some("midnight".to_string()),
                }),
                themes: BTreeMap::from([("midnight".to_string(), midnight)]),
                colors: BTreeMap::from([
                    ("accent".to_string(), "#44aaff".to_string()),
                    ("muted".to_string(), "ansi8".to_string()),
                ]),
                font: Some("Example Mono".to_string()),
                font_size: Some(14.0),
                font_weight: Some(500.0),
                font_weight_bold: Some(700.0),
                ui_font: None,
                terminal_line_height: Some(1.1),
                terminal_cell_width: None,
                minimum_contrast: None,
                appearance: Some(Appearance::Dark),
                zoom: Some(1.25),
            }),
        };
        let written = serde_json::to_value(&report).expect("serialize");
        assert!(same_json(&written, &fixture), "{written}");
        let absent =
            json!({"revision": 1, "status": "absent", "home": "", "detail": null, "look": null});
        let report = HerdrReport {
            revision: 1,
            status: HerdrStatus::Absent,
            home: String::new(),
            detail: None,
            look: None,
        };
        assert_eq!(serde_json::to_value(report).expect("serialize"), absent);
    }

    #[test]
    fn app_settings_load_matches_fixture() {
        for name in ["app-settings-load.json", "app-settings-load-sparse.json"] {
            let fixture = fixture(name);
            let settings = AppSettings::from_value(fixture["settings"].clone()).expect(name);
            let dto = AppSettingsLoadDto {
                settings,
                error: None,
                base: 7,
            };
            let written = serde_json::to_value(&dto).expect("serialize");
            assert!(same_json(&written, &fixture), "{name}: {written}");
        }
        let with_error = AppSettingsLoadDto {
            settings: AppSettings::empty(),
            error: Some("the settings file is invalid".to_string()),
            base: 2,
        };
        assert_eq!(
            serde_json::to_value(with_error).expect("serialize"),
            json!({"settings": {"version": 1}, "error": "the settings file is invalid", "base": 2})
        );
    }
}
