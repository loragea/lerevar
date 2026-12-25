use std::path::Path;
use std::process::Command;

use netstat2::{get_sockets_info, AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessesToUpdate, System};
use ts_rs::TS;

use crate::data::LerevarConfig;
use crate::instance_setup::{instance_tes3mp_dir, read_tes3mp_server_settings};
use crate::reporter::{emit_event, EventSink};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PortRole {
    LerevarSync,
    Tes3mpServer,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PortConflict {
    pub port: u16,
    pub role: PortRole,
    pub pid: u32,
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_name: Option<String>,
}

pub fn is_addr_in_use_error(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("address already in use")
        || message.contains("only one usage of each socket address")
        || message.contains("os error 10048")
        || message.contains("os error 98")
}

/// The process that listens on the TCP port `port`, unless that is this one.
pub fn find_listening_process(port: u16) -> Result<Option<(u32, String, Option<String>)>, String> {
    let holder = holder_of(port, PortRole::LerevarSync, |pid| pid == std::process::id())?;
    Ok(holder.map(|pid| {
        let (process_name, executable_path) = process_details(pid);
        (pid, process_name, executable_path)
    }))
}

/// The process that has the port `port` of the kind that `role` needs, and is none of
/// `ours`. The sync server listens on TCP. A TES3MP server has a UDP port.
fn holder_of(port: u16, role: PortRole, ours: impl Fn(u32) -> bool) -> Result<Option<u32>, String> {
    let protocol = match role {
        PortRole::LerevarSync => ProtocolFlags::TCP,
        PortRole::Tes3mpServer => ProtocolFlags::UDP,
    };
    let sockets = get_sockets_info(
        AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6,
        protocol,
    )
    .map_err(|error| format!("Failed to inspect network sockets: {error}"))?;

    let holders = sockets.into_iter().filter(|socket| {
        let info = &socket.protocol_socket_info;
        match info {
            ProtocolSocketInfo::Tcp(tcp) => tcp.state == TcpState::Listen && tcp.local_port == port,
            ProtocolSocketInfo::Udp(udp) => udp.local_port == port,
        }
    });
    Ok(holders
        .filter_map(|socket| socket.associated_pids.first().copied())
        .find(|pid| !ours(*pid)))
}

/// Whether `pid` is this process or was started by it, also by way of a wrapper script.
fn is_this_or_below(pid: u32) -> bool {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    let parent = |pid: &Pid| system.process(*pid)?.parent();
    let this = Pid::from_u32(std::process::id());
    // Windows gives numbers out again, so a line of parents may be a circle.
    std::iter::successors(Some(Pid::from_u32(pid)), parent)
        .take(16)
        .any(|pid| pid == this)
}

fn process_details(pid: u32) -> (String, Option<String>) {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);

    match system.process(Pid::from_u32(pid)) {
        Some(process) => (
            process.name().to_string_lossy().into_owned(),
            process
                .exe()
                .map(|path| path.to_string_lossy().into_owned()),
        ),
        None => (format!("PID {pid}"), None),
    }
}

fn is_protected_pid(pid: u32) -> bool {
    pid == 0 || pid == 4
}

/// Who keeps `role` from having the port `port`. The game server that this app runs is not in
/// its own way.
pub fn conflict_for_port(
    port: u16,
    role: PortRole,
    instance_id: Option<String>,
    instance_name: Option<String>,
) -> Result<Option<PortConflict>, String> {
    let Some(pid) = holder_of(port, role, is_this_or_below)? else {
        return Ok(None);
    };
    let (process_name, executable_path) = process_details(pid);

    Ok(Some(PortConflict {
        port,
        role,
        pid,
        process_name,
        executable_path,
        instance_id,
        instance_name,
    }))
}

pub fn check_startup_conflicts(config: &LerevarConfig) -> Result<Vec<PortConflict>, String> {
    let mut conflicts = Vec::new();

    if config.needs_sync_server() {
        if let Some(conflict) =
            conflict_for_port(config.sync_port as u16, PortRole::LerevarSync, None, None)?
        {
            conflicts.push(conflict);
        }
    }

    if let Some(owned) = &config.owned_instances {
        for instance in owned {
            let tes3mp_dir = instance_tes3mp_dir(Path::new(&instance.path));
            let settings = match read_tes3mp_server_settings(&tes3mp_dir) {
                Ok(settings) => settings,
                Err(_) => continue,
            };

            let Some(conflict) = conflict_for_port(
                settings.port,
                PortRole::Tes3mpServer,
                Some(instance.id.clone()),
                Some(instance.name.clone()),
            )?
            else {
                continue;
            };

            if conflicts
                .iter()
                .any(|existing| existing.port == conflict.port && existing.pid == conflict.pid)
            {
                continue;
            }

            conflicts.push(conflict);
        }
    }

    Ok(conflicts)
}

pub fn kill_process(pid: u32) -> Result<(), String> {
    if is_protected_pid(pid) {
        return Err(format!(
            "Refusing to terminate protected process (PID {pid})"
        ));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The app has no console, so this would open one for a moment.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| format!("Failed to run taskkill: {error}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let message = format!("Failed to terminate PID {pid}: {stdout} {stderr}");
            return Err(message.trim().to_string());
        }
    }

    #[cfg(not(windows))]
    {
        let output = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output()
            .map_err(|error| format!("Failed to run kill: {error}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = format!("Failed to terminate PID {pid}: {stderr}");
            return Err(message.trim().to_string());
        }
    }

    Ok(())
}

pub fn emit_port_conflicts(sink: &dyn EventSink, conflicts: Vec<PortConflict>) {
    if conflicts.is_empty() {
        return;
    }
    emit_event(sink, "port-conflicts-detected", &conflicts);
}

// The three `#[tauri::command]` wrappers (`check_port_conflicts`, `kill_port_process`,
// `retry_sync_server`) stay app-side in `src-tauri/src/port_conflict.rs` — they read
// `State<Mutex<AppState>>`, which doesn't move into core until step 7.

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, UdpSocket};

    /// Such as one that is left of an app that crashed.
    #[test]
    fn a_game_server_is_found_by_its_udp_port() {
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let holder = |role| holder_of(port, role, |_| false).unwrap();
        assert_eq!(holder(PortRole::Tes3mpServer), Some(std::process::id()));
        assert_eq!(holder(PortRole::LerevarSync), None);
        assert!(conflict_for_port(port, PortRole::Tes3mpServer, None, None)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_sync_server_is_found_by_its_tcp_port() {
        let socket = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let holder = |role| holder_of(port, role, |_| false).unwrap();
        assert_eq!(holder(PortRole::LerevarSync), Some(std::process::id()));
        assert_eq!(holder(PortRole::Tes3mpServer), None);
    }

    /// The game server of this app is its child, or on Linux that of a wrapper script.
    #[test]
    fn what_this_process_started_is_told_from_the_rest() {
        let mut child = Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) {
                &["-n", "60", "127.0.0.1"][..]
            } else {
                &["60"][..]
            })
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ours = is_this_or_below(child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert!(ours);
        assert!(is_this_or_below(std::process::id()));

        let mut system = System::new();
        system.refresh_processes(ProcessesToUpdate::All, true);
        let this = system.process(Pid::from_u32(std::process::id())).unwrap();
        assert!(!is_this_or_below(this.parent().unwrap().as_u32()));
    }
}
