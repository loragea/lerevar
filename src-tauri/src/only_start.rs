//! Lerevar runs once for each user. Two would write the same config from what each has in
//! memory, and the second would find its ports taken by the first.

use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Wry};

/// Ends a second start, and has the first come to the front instead. Where that cannot be
/// done it does nothing, and Lerevar starts as often as somebody starts it.
pub fn plugin() -> TauriPlugin<Wry> {
    if let Some(reason) = why_not() {
        eprintln!("Lerevar cannot see whether it runs already: {reason}");
        return tauri::plugin::Builder::new("only-start").build();
    }
    tauri_plugin_single_instance::init(|app, _, _| bring_to_front(app))
}

/// Why no other start can be found. On Linux they find each other on the session bus, and
/// the plugin panics when the address of that cannot be read. It takes it well when nobody
/// answers there.
fn why_not() -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Err(error) = zbus::Address::session() {
        return Some(error.to_string());
    }
    None
}

pub fn bring_to_front(app: &AppHandle) {
    for window in app.webview_windows().values() {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    const INNER: &str = "LEREVAR_TEST_WITHOUT_A_BUS";

    /// Runs itself again, since the address of the bus is that of the whole process.
    #[test]
    fn an_address_that_names_no_bus_does_not_keep_the_app_from_starting() {
        if std::env::var_os(INNER).is_some() {
            assert!(super::why_not().is_some());
            return;
        }
        let test =
            "only_start::tests::an_address_that_names_no_bus_does_not_keep_the_app_from_starting";
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(INNER, "1")
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .output()
            .unwrap();
        assert!(
            ran.status.success(),
            "{}",
            String::from_utf8_lossy(&ran.stdout)
        );
    }
}
