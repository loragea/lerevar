//! What Windows does with Lerevar when somebody signs out, restarts the computer or shuts it
//! down. It asks each program in turn whether it can end, and then ends it. A game server
//! that it ends saves nothing. So Lerevar asks to have its turn before the servers, and ends
//! its own while Windows waits for the answer.

#[cfg(not(windows))]
pub fn end_the_server_first(_: &tauri::App) {}

#[cfg(windows)]
pub use windows::end_the_server_first;

#[cfg(windows)]
mod windows {
    use std::sync::{Arc, OnceLock};

    use tauri::{App, Manager};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Shutdown::{
        ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy,
    };
    use windows_sys::Win32::System::Threading::SetProcessShutdownParameters;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_QUERYENDSESSION;

    use crate::closing::server_runs;
    use crate::process_manager::ProcessManager;

    /// Programs with a higher number go first. A game server has 0x280, as every program
    /// has that asks for nothing.
    const BEFORE_THE_SERVER: u32 = 0x2ff;

    static MANAGER: OnceLock<Arc<ProcessManager>> = OnceLock::new();

    pub fn end_the_server_first(app: &App) {
        let _ = MANAGER.set(app.state::<Arc<ProcessManager>>().inner().clone());
        // SAFETY: takes two numbers.
        let mut done = unsafe { SetProcessShutdownParameters(BEFORE_THE_SERVER, 0) } != 0;
        for window in app.webview_windows().values() {
            // SAFETY: the window is open and belongs to this thread, and `on_message` is
            // there as long as the program.
            done &= window.hwnd().is_ok_and(|window| unsafe {
                SetWindowSubclass(window.0 as HWND, Some(on_message), 1, 0) != 0
            });
        }
        if !done {
            log::warn!("Windows may end a game server before Lerevar can");
        }
    }

    unsafe extern "system" fn on_message(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if message == WM_QUERYENDSESSION {
            if let Some(manager) = MANAGER.get() {
                stop_server(window, manager);
            }
        }
        DefSubclassProc(window, message, wparam, lparam)
    }

    /// Windows ends a program five seconds after it has said yes, and waits longer for the
    /// answer. The reason is for the list of programs that it waits for, on which whoever
    /// sits there can go on at once. Where somebody forces the restart, as an administrator
    /// can from elsewhere, there are about five seconds in all.
    fn stop_server(window: HWND, manager: &ProcessManager) {
        if !server_runs(manager) {
            return;
        }
        let why: Vec<u16> = "The game server is ending, so that it saves its world.\0"
            .encode_utf16()
            .collect();
        // SAFETY: the text ends with a zero, and Windows copies it.
        unsafe { ShutdownBlockReasonCreate(window, why.as_ptr()) };
        if let Err(error) = manager.stop_server_blocking() {
            log::warn!("The game server may not have ended in order: {error}");
        }
        // SAFETY: takes the window alone.
        unsafe { ShutdownBlockReasonDestroy(window) };
    }
}
