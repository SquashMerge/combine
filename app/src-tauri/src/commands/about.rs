//! About Combine: which build this is, its license, and whether the license's notice is due.

use combine_protocol::PROTOCOL_VERSION;
use serde::Serialize;
#[cfg(target_os = "macos")]
use tauri::Emitter;
use tauri::{AppHandle, Manager, Runtime};

use crate::state::license_notice::LicenseNotice;

/// The app menu's **About Combine** was chosen. Only macOS has that menu.
#[cfg(any(target_os = "macos", test))]
pub const ABOUT_REQUESTED_EVENT: &str = "about-requested";

/// The texts every artifact ships (SPEC.md, Licenses and notices).
pub const LICENSE: &str = include_str!("../../../../LICENSE");
const THIRD_PARTY_NOTICES: &str = include_str!("../../../../THIRD-PARTY-NOTICES.txt");

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    version: &'static str,
    /// `tools/release/build` names the commit it builds; any other build has none.
    commit: Option<&'static str>,
    protocol: u32,
    /// The system the app was built for, as `macos aarch64`.
    system: String,
    license: &'static str,
    notice_due: bool,
}

/// Runs `work`, which reads or writes a file, on a blocking worker: a held lock or a slow disk
/// holds up no window.
async fn with_notice<R: Runtime, T: Send + 'static>(
    app: AppHandle<R>,
    work: fn(&LicenseNotice) -> T,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || work(&app.state::<LicenseNotice>()))
        .await
        .map_err(|err| format!("the license notice's file work stopped: {err}"))
}

#[tauri::command]
pub async fn about<R: Runtime>(app: AppHandle<R>) -> Result<About, String> {
    // The probe's window measures the page as it is without one.
    let notice_due = !cfg!(feature = "csp-probe") && with_notice(app, LicenseNotice::due).await?;
    Ok(About {
        version: env!("CARGO_PKG_VERSION"),
        commit: option_env!("COMBINE_COMMIT").filter(|commit| !commit.is_empty()),
        protocol: PROTOCOL_VERSION,
        system: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        license: LICENSE,
        notice_due,
    })
}

/// Two megabytes, so apart from [`about`] and off the main thread.
#[tauri::command(async)]
pub fn third_party_notices() -> &'static str {
    THIRD_PARTY_NOTICES
}

#[tauri::command]
pub async fn close_license_notice<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    with_notice(app, LicenseNotice::close)
        .await?
        .map_err(|err| format!("could not remember that the license notice was closed: {err}"))
}

/// Has the page open About, in front of other windows.
#[cfg(target_os = "macos")]
pub fn request<R: Runtime>(app: &AppHandle<R>) {
    super::quit::bring_forward(app);
    if let Err(err) = app.emit(ABOUT_REQUESTED_EVENT, ()) {
        eprintln!("could not emit {ABOUT_REQUESTED_EVENT}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use serde_json::{json, Value};
    use tauri::ipc::{CallbackFn, InvokeBody, InvokeResponse};
    use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::WebviewWindowBuilder;

    use super::*;

    #[test]
    fn commands_and_event_match_the_ipc_contract() {
        let contract: Value =
            serde_json::from_str(include_str!("../../../web/test/fixtures/ipc-contract.json"))
                .unwrap();
        assert_eq!(contract["aboutRequestedEvent"], ABOUT_REQUESTED_EVENT);
        let dir = combined::testing::ShortTempDir::new();
        let app = mock_builder()
            .manage(LicenseNotice::new(dir.path().to_owned(), LICENSE))
            .invoke_handler(tauri::generate_handler![
                about,
                third_party_notices,
                close_license_notice
            ])
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let request = |command: &str| InvokeRequest {
            cmd: contract["commands"][command].as_str().unwrap().into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(json!({})),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        };
        let invoke = |command: &str| -> Value {
            get_ipc_response(&window, request(command))
                .unwrap()
                .deserialize()
                .unwrap()
        };
        let due = !cfg!(feature = "csp-probe");
        let first = invoke("about");
        let keys =
            |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(keys(&first), keys(&contract["about"]));
        assert_eq!(first["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(first["protocol"], PROTOCOL_VERSION);
        assert_eq!(first["license"], LICENSE);
        assert_eq!(first["noticeDue"], due);
        assert_eq!(invoke("thirdPartyNotices"), THIRD_PARTY_NOTICES);

        // While another program holds the file's lock, the call comes back and the answer waits.
        let lock = std::fs::File::create(dir.path().join("license-notice.json.lock")).unwrap();
        lock.lock().unwrap();
        let (let_go, wait) = mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let asked = wait.recv_timeout(Duration::from_secs(10)).is_ok();
            drop(lock);
            asked
        });
        let (answered, answer) = mpsc::channel();
        window.as_ref().clone().on_message(
            request("closeLicenseNotice"),
            Box::new(move |_, _, response, _, _| {
                let _ = answered.send(matches!(response, InvokeResponse::Ok(_)));
            }),
        );
        let _ = let_go.send(());
        assert!(holder.join().unwrap(), "the call waited for the lock");
        assert!(answer.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(invoke("about")["noticeDue"], false);
    }
}
