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

/// Ends a program that keeps Lerevar from a port of its own, and no other: it may have
/// ended since the dialog named it, and its number belongs to another program by now.
#[tauri::command]
pub fn kill_port_process(state: State<'_, Mutex<AppState>>, pid: u32) -> Result<(), String> {
    if !is_in_the_way(pid, &check_port_conflicts(state)?) {
        return Err("That program no longer uses the port, so it was left alone.".to_string());
    }
    kill_process(pid)
}

fn is_in_the_way(pid: u32, conflicts: &[PortConflict]) -> bool {
    conflicts.iter().any(|conflict| conflict.pid == pid)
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
    fn only_a_program_on_one_of_our_ports_is_ended() {
        let conflict = PortConflict {
            port: 25567,
            role: PortRole::LerevarSync,
            pid: 4242,
            process_name: "something".to_string(),
            executable_path: None,
            instance_id: None,
            instance_name: None,
        };
        assert!(is_in_the_way(4242, &[conflict.clone()]));
        assert!(!is_in_the_way(4243, &[conflict]));
        assert!(!is_in_the_way(4242, &[]));
    }
}
