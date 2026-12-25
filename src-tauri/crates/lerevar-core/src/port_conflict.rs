use std::path::{Path, PathBuf};
use std::process::Command;

use netstat2::{get_sockets_info, AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState};
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, Process, ProcessesToUpdate, System};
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
    /// A game server of one of this app's own instances that no Lerevar runs any more. The
    /// app ends no other program.
    pub left_by_lerevar: bool,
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
    let this = Pid::from_u32(std::process::id());
    let system = all_processes();
    let found = line_of_parents(&system, pid).any(|pid| pid == this);
    found
}

fn all_processes() -> System {
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system
}

/// `pid`, what started it, what started that, and so on.
fn line_of_parents(system: &System, pid: u32) -> impl Iterator<Item = Pid> + '_ {
    let parent = |pid: &Pid| system.process(*pid)?.parent();
    // Windows gives numbers out again, so a line of parents may be a circle.
    std::iter::successors(Some(Pid::from_u32(pid)), parent).take(16)
}

/// Whether `pid` is a game server from one of `tes3mp_folders` that no Lerevar runs.
fn is_left_by_lerevar(pid: u32, tes3mp_folders: &[PathBuf]) -> bool {
    let system = all_processes();
    let program = system.process(Pid::from_u32(pid)).and_then(Process::exe);
    let parents: Vec<_> = line_of_parents(&system, pid)
        .skip(1)
        .filter_map(|pid| Some(system.process(pid)?.name().to_string_lossy().into_owned()))
        .collect();
    program.is_some_and(|program| is_leftover(program, &parents, tes3mp_folders))
}

fn is_leftover(program: &Path, parents: &[String], tes3mp_folders: &[PathBuf]) -> bool {
    // Links on the way to an instance do not show in the path of a running program.
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let program = real(program);
    let is_game_server = program
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("tes3mp-server"));
    // The app or a headless host, which may run beside this app with the same instances.
    let is_run = parents.iter().any(|name| {
        let name = name.to_ascii_lowercase();
        ["lerevar", "lerevar-host"].contains(&name.trim_end_matches(".exe"))
    });
    let ours = |folder: &PathBuf| program.starts_with(real(folder));
    is_game_server && !is_run && tes3mp_folders.iter().any(ours)
}

fn process_details(pid: u32) -> (String, Option<String>) {
    match all_processes().process(Pid::from_u32(pid)) {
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
        left_by_lerevar: false,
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
        let tes3mp_folders: Vec<_> = owned
            .iter()
            .map(|instance| instance_tes3mp_dir(Path::new(&instance.path)))
            .collect();
        for instance in owned {
            let tes3mp_dir = instance_tes3mp_dir(Path::new(&instance.path));
            let settings = match read_tes3mp_server_settings(&tes3mp_dir) {
                Ok(settings) => settings,
                Err(_) => continue,
            };

            let Some(mut conflict) = conflict_for_port(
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

            conflict.left_by_lerevar = is_left_by_lerevar(conflict.pid, &tes3mp_folders);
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

    #[test]
    fn only_a_game_server_of_ours_that_nobody_runs_is_a_leftover() {
        let root = std::env::temp_dir().join(format!("lerevar-leftover-{}", uuid::Uuid::new_v4()));
        let ours = root.join("friday/tes3mp");
        let program = ours.join("TES3MP/tes3mp-server.x86_64");
        let elsewhere = root.join("own-server/tes3mp-server.x86_64");
        for path in [&program, &elsewhere] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let leftover = |program: &Path, parents: &[&str]| {
            let parents: Vec<_> = parents.iter().map(|name| name.to_string()).collect();
            is_leftover(
                program,
                &parents,
                &[root.join("monday/tes3mp"), ours.clone()],
            )
        };
        let found = [
            leftover(&program, &["systemd"]),
            leftover(&program, &[]),
            leftover(&elsewhere, &["systemd"]),
            leftover(&ours.join("TES3MP/tes3mp"), &["systemd"]),
            leftover(&program, &["bash", "lerevar-host", "systemd"]),
            leftover(&program, &["Lerevar.exe", "explorer.exe"]),
        ];
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(found, [true, true, false, false, false, false]);
    }
}
