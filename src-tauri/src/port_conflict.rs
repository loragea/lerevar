use std::sync::Mutex;

use tauri::State;

use crate::AppState;

// Mid-layer split (step 6): detection (`find_listening_process`, `conflict_for_port`,
// `check_startup_conflicts`, `kill_process`, `is_addr_in_use_error`), the `PortConflict`/
// `PortRole` ts-rs types, and `emit_port_conflicts` all moved into lerevar-core. Only the
// three `#[tauri::command]` wrappers below, which read `State<Mutex<AppState>>`, stay
// app-side.
pub use lerevar_core::port_conflict::*;

#[tauri::command]
pub fn check_port_conflicts(
    state: State<'_, Mutex<AppState>>,
) -> Result<Vec<PortConflict>, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    check_startup_conflicts(&guard.lerevar_config)
}

/// Ends a game server that an earlier Lerevar left on a port of this one, and no other
/// program: it may have ended since the dialog named it, and its number belongs to another
/// program by now.
#[tauri::command]
pub fn kill_port_process(state: State<'_, Mutex<AppState>>, pid: u32) -> Result<(), String> {
    if !may_be_ended(pid, &check_port_conflicts(state)?) {
        return Err(
            "That is no game server that Lerevar left behind, so it was left alone.".to_string(),
        );
    }
    kill_process(pid)
}

fn may_be_ended(pid: u32, conflicts: &[PortConflict]) -> bool {
    conflicts
        .iter()
        .any(|conflict| conflict.pid == pid && conflict.left_by_lerevar)
}

#[tauri::command]
pub fn retry_sync_server(state: State<'_, Mutex<AppState>>) -> Result<(), String> {
    let mut guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;

    if !guard.lerevar_config.onboarding_complete {
        return Ok(());
    }

    let port = guard.lerevar_config.sync_port;
    let next_retry = guard.server_retry_generation.wrapping_add(1);
    guard.server_retry_generation = next_retry;

    if let Some(tx) = guard.server_retry_tx.clone() {
        let _ = tx.send(next_retry);
    }
    if let Some(tx) = guard.server_port_tx.clone() {
        let _ = tx.send(port);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_leftover_on_one_of_our_ports_is_ended() {
        let leftover = PortConflict {
            port: 25565,
            role: PortRole::Tes3mpServer,
            pid: 4242,
            process_name: "tes3mp-server".to_string(),
            executable_path: None,
            instance_id: None,
            instance_name: None,
            left_by_lerevar: true,
        };
        let another = PortConflict {
            pid: 4243,
            left_by_lerevar: false,
            ..leftover.clone()
        };
        let conflicts = [leftover, another];
        assert!(may_be_ended(4242, &conflicts));
        assert!(!may_be_ended(4243, &conflicts));
        assert!(!may_be_ended(4244, &conflicts));
        assert!(!may_be_ended(4242, &[]));
    }
}
