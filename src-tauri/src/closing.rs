//! What happens when somebody closes Lerevar, which takes the game server it runs with it.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, State, WindowEvent};

use crate::only_start::bring_to_front;
use crate::process_manager::{ProcessManager, ProcessRole};

/// What to do with the wish to close the window.
#[derive(Debug, PartialEq)]
enum Answer {
    Close,
    /// The page says why it stays open.
    Hold,
    /// The page asks, and calls [`close_and_stop_server`] when the answer is yes.
    Ask,
}

fn answer(manager: &ProcessManager) -> Answer {
    if manager.has_openmw_session() {
        // The game writes its settings when it quits, and someone has to take the server's
        // out of the player's after that.
        return Answer::Hold;
    }
    if server_runs(manager) {
        return Answer::Ask;
    }
    Answer::Close
}

pub fn server_runs(manager: &ProcessManager) -> bool {
    matches!(
        manager.running_instance_for_role(ProcessRole::Server),
        Ok(Some(_))
    )
}

pub fn on_window_event(app: &AppHandle, manager: &ProcessManager, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let tell = match answer(manager) {
        Answer::Close => return,
        Answer::Hold => "close-held",
        Answer::Ask => "close-asks",
    };
    api.prevent_close();
    bring_to_front(app);
    let _ = app.emit(tell, ());
}

/// The window stays until the server is gone, which can take a while, so that somebody who
/// opens Lerevar meanwhile sees what it is doing.
#[tauri::command]
pub async fn close_and_stop_server(
    app: AppHandle,
    manager: State<'_, Arc<ProcessManager>>,
) -> Result<(), String> {
    stop_server(manager.inner()).await?;
    app.exit(0);
    Ok(())
}

/// Clears the way for an installer, which replaces Lerevar while it is closed. A server is
/// stopped only if somebody was asked, as `may_stop_server` says.
pub async fn before_an_update(
    manager: &Arc<ProcessManager>,
    may_stop_server: bool,
) -> Result<(), String> {
    if !may_stop_server && server_runs(manager) {
        return Err(
            "A game server was launched while the update was downloading. Installing the update \
             stops it. Press \"Download and install\" again if you want that."
                .to_string(),
        );
    }
    stop_server(manager).await
}

async fn stop_server(manager: &Arc<ProcessManager>) -> Result<(), String> {
    let manager = manager.clone();
    let stopped = tauri::async_runtime::spawn_blocking(move || manager.stop_server_blocking());
    stopped
        .await
        .map_err(|error| format!("Stopping the server failed: {error}"))?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Ends when it reads a line, as a TES3MP server does, and by itself before long.
    fn a_manager_with_a_server() -> Arc<ProcessManager> {
        let manager = Arc::new(ProcessManager::new());
        let mut server = Command::new("timeout");
        server.args(["60", "sh", "-c", "read line"]);
        let server = server.stdin(Stdio::piped()).spawn().unwrap();
        let inserted = manager.insert("friday", ProcessRole::Server, server);
        inserted.unwrap();
        manager
    }

    #[test]
    fn closing_asks_only_while_a_server_runs() {
        let manager = a_manager_with_a_server();
        assert_eq!(answer(&manager), Answer::Ask);
        manager.stop_server_blocking().unwrap();
        assert_eq!(answer(&manager), Answer::Close);
    }

    #[test]
    fn an_update_stops_a_server_only_when_somebody_was_asked() {
        let manager = a_manager_with_a_server();
        let update =
            |may_stop| tauri::async_runtime::block_on(before_an_update(&manager, may_stop)).is_ok();
        assert!(!update(false));
        assert_eq!(answer(&manager), Answer::Ask);
        assert!(update(true));
        assert_eq!(answer(&manager), Answer::Close);
        assert!(update(false));
    }
}
