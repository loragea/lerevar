use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::data::RequiredDataFileEntry;
use crate::instance_data::{
    launch_cfg_path, launch_settings_overlay_path, resolve_instance_openmw_config,
    write_instance_launch_cfg, LerevarManifest,
};
use crate::instance_setup::{
    build_required_data_files, folders_to_search, instance_tes3mp_dir, write_required_data_files,
};
use crate::openmw_ini_importer::{begin_openmw_launch, lerevar_openmw_scaffold_path};
use crate::reporter::{emit_event, EventSink};
use crate::runtime::TargetPlatform;
use crate::server_scripts::problem::{GameOutput, Listener};
use crate::sync_client::types::{ProcessOutputEvent, ProcessStatusEvent, ProcessStream};

use super::profile::{direct_server, ClientProfile};
use super::state::{spawn_exit_watcher, ProcessManager};
use super::types::ProcessRole;

// Order matters: within a directory, the first matching name wins. Linux tarball
// wrapper scripts (which set LD_LIBRARY_PATH before exec'ing the real binary) must
// be preferred over the raw .x86_64 ELF binaries they wrap.
pub(crate) const CLIENT_EXE_NAMES: &[&str] = &[
    "tes3mp.exe",
    "openmw.exe",
    "tes3mp",
    "openmw",
    "tes3mp.x86_64",
    "openmw.x86_64",
];
pub(crate) const SERVER_EXE_NAMES: &[&str] =
    &["tes3mp-server.exe", "tes3mp-server", "tes3mp-server.x86_64"];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(super) fn pipe_output(command: &mut Command, working_dir: &Path) {
    command
        .current_dir(working_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

fn configure_tes3mp_command(command: &mut Command, working_dir: &Path) {
    pipe_output(command, working_dir);

    // Console-subsystem children otherwise get a blank terminal when launched from
    // our GUI app. Output is still captured via the pipes above.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    // TES3MP's Linux tarball executables (tes3mp, tes3mp-server) are wrapper
    // scripts that set LD_LIBRARY_PATH then run the real ELF binary as a
    // *plain foreground command*, not `exec` — so it stays a genuine child
    // process rather than replacing the wrapper's PID. `Child::kill()` only
    // signals the one pid we hold (the wrapper); killing just that leaves
    // the real binary running, reparented to init, still holding the game
    // port (confirmed empirically: killing the wrapper's pid does not stop
    // `tes3mp-server.x86_64`). Put the child in its own new process group so
    // `kill_process_group` (state.rs) can signal wrapper + real binary
    // together — a non-interactive script's background command inherits its
    // parent's process group unless something changes it, so both land in
    // this new group.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

/// Has the server end in order, and only by itself: when it is asked to
/// (`orderly_end.rs`), or when a service manager ends everything that is left of a daemon
/// that was killed. TES3MP takes a line break on its input for the one and SIGTERM for the
/// other. It does not end when nobody holds its input any more, nor spin.
///
/// Both signals would otherwise get in the way. SIGTERM ends the wrapper script at once,
/// and what is left of a group whose first process is gone is killed. SIGPIPE ends TES3MP
/// at the next line that it logs, which may be in the middle of what its scripts write,
/// once nobody reads its output. TES3MP itself goes on to handle SIGTERM.
pub(super) fn let_end_in_order(command: &mut Command) {
    // Nobody reads this one on Windows, where the console is typed into.
    if cfg!(not(windows)) {
        command.stdin(Stdio::piped());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: signal(2) may be called between fork and exec, and touches no memory.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                libc::signal(libc::SIGPIPE, libc::SIG_IGN);
                Ok(())
            });
        }
    }
}

pub fn find_executable(root: &Path, names: &[&str], max_depth: u32) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }

    let mut best: Option<(usize, PathBuf)> = None;
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let rank = names
                .iter()
                .position(|name| file_name.eq_ignore_ascii_case(name));
            if let Some(rank) = rank {
                if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
                    best = Some((rank, path));
                }
            }
        }
    }
    if let Some((_, path)) = best {
        return Some(path);
    }

    folders_to_search(root)
        .iter()
        .find_map(|folder| find_executable(folder, names, max_depth - 1))
}

/// The health check's paragraph, when it can explain why a client died on
/// the spot.
///
/// A runtime Lerevar installed was checked at install time, but a player who
/// dropped a Linux tarball in themselves — or who uninstalled a system
/// package since — gets no warning until this moment, and "exited
/// immediately (code 127)" tells them nothing. Only a `Failed` verdict is
/// worth appending: `NotChecked` adds noise, and `Healthy` means the crash
/// had some other cause and the launch error should not misdirect.
///
/// The check runs the client once more, which is affordable here because
/// this is already the error path and the client already proved it exits
/// straight away.
fn missing_library_diagnosis(tes3mp_dir: &Path) -> Option<String> {
    let health = crate::runtime::check_runtime_health(tes3mp_dir, TargetPlatform::current());
    health.is_failed().then(|| health.summary())
}

/// A TES3MP server writes down the password that a refused player gave. After a change
/// that is the server's old one, or the new one of somebody who is early.
fn without_a_password(line: String) -> String {
    const BEFORE: &str = "Wrong server password ";
    const AFTER: &str = " used by client at ";
    let Some(from) = line.find(BEFORE).map(|at| at + BEFORE.len()) else {
        return line;
    };
    match line.rfind(AFTER).filter(|to| *to >= from) {
        Some(to) => format!("{}(not shown){}", &line[..from], &line[to..]),
        None => format!("{}(not shown)", &line[..from]),
    }
}

/// As much of a line as is passed on at once. The rest follows as lines of its own. What a
/// server script prints without a line break would otherwise fill the memory of the daemon,
/// which is outside the fence.
const LONGEST_LINE: u64 = 64 * 1024;

fn pipe_process_output(
    sink: Arc<dyn EventSink>,
    instance_id: String,
    role: ProcessRole,
    stream: ProcessStream,
    mut reader: impl BufRead + Send + 'static,
    listener: Option<Listener>,
) {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        // To the end, whatever the output holds: a player's name may not be
        // UTF-8, and a process whose output nobody reads any more dies of its
        // next line.
        while reader
            .by_ref()
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut bytes)
            .is_ok_and(|read| read > 0)
        {
            let text = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
            let text = text.strip_suffix(b"\r").unwrap_or(text);
            let line = without_a_password(String::from_utf8_lossy(text).into_owned());
            bytes.clear();
            if let Some(listener) = &listener {
                listener.hear(&line);
            }
            emit_event(
                &*sink,
                "process-output",
                &ProcessOutputEvent {
                    instance_id: instance_id.clone(),
                    role: role.as_str().to_string(),
                    stream: stream.clone(),
                    line,
                },
            );
        }
    });
}

fn prepare_launch_cfg(data_dir: &Path) -> Result<(PathBuf, Option<PathBuf>), String> {
    let resolved = resolve_instance_openmw_config(data_dir)?;
    let settings = crate::instance_settings::load_instance_settings(data_dir)?;
    write_instance_launch_cfg(data_dir, &resolved, &settings.openmw_cfg_overrides)?;
    let settings_overlay = launch_settings_overlay_path(data_dir);
    let settings_path = settings_overlay.is_file().then_some(settings_overlay);
    Ok((launch_cfg_path(data_dir), settings_path))
}

pub fn launch_tes3mp_client(
    sink: Arc<dyn EventSink>,
    manager: Arc<ProcessManager>,
    instance_id: &str,
    instance_root: &Path,
    data_dir: &Path,
) -> Result<(), String> {
    let (launch_cfg, launch_settings) = prepare_launch_cfg(data_dir)?;
    let tes3mp_dir = instance_tes3mp_dir(instance_root);
    let exe = find_executable(&tes3mp_dir, CLIENT_EXE_NAMES, 5).ok_or_else(|| {
        format!(
            "Could not find TES3MP client executable under {}",
            tes3mp_dir.display()
        )
    })?;
    let exe_dir = exe.parent().unwrap_or(&tes3mp_dir);

    let mut command = Command::new(&exe);
    configure_tes3mp_command(&mut command, exe_dir);
    let profile = ClientProfile::of(instance_root)?;
    profile.direct(&mut command, exe_dir)?;
    manager.begin_openmw_session(|| {
        let paths = profile.prepare()?;
        log::info!(
            "Launching the TES3MP client with its settings in {}",
            paths.dir.display()
        );
        begin_openmw_launch(
            paths,
            &lerevar_openmw_scaffold_path()?,
            &launch_cfg,
            launch_settings.as_deref(),
        )
    })?;

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            manager.restore_openmw_session_if_any();
            return Err(format!("Failed to launch TES3MP client: {err}"));
        }
    };

    manager.client_started(child.id());

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    if let Some(out) = stdout {
        pipe_process_output(
            sink.clone(),
            instance_id.to_string(),
            ProcessRole::Client,
            ProcessStream::Stdout,
            BufReader::new(out),
            None,
        );
    }
    if let Some(err) = stderr {
        pipe_process_output(
            sink.clone(),
            instance_id.to_string(),
            ProcessRole::Client,
            ProcessStream::Stderr,
            BufReader::new(err),
            None,
        );
    }

    thread::sleep(Duration::from_millis(900));
    if let Ok(Some(status)) = child.try_wait() {
        manager.restore_openmw_session_if_any();
        let mut message = format!(
            "TES3MP client exited immediately (code {:?}). Check the client output console below.",
            status.code()
        );
        if let Some(diagnosis) = missing_library_diagnosis(&tes3mp_dir) {
            message.push(' ');
            message.push_str(&diagnosis);
        }
        return Err(message);
    }

    emit_event(
        &*sink,
        "process-status",
        &ProcessStatusEvent {
            instance_id: instance_id.to_string(),
            role: ProcessRole::Client.as_str().to_string(),
            running: true,
            exit_code: None,
        },
    );

    let child_handle = manager.insert(instance_id, ProcessRole::Client, child)?;
    spawn_exit_watcher(
        sink.clone(),
        manager.clone(),
        instance_id.to_string(),
        ProcessRole::Client,
        child_handle,
    );
    Ok(())
}

/// Launches the dedicated server and has it require the plugins that are on disk
/// now. `scripts` is as for [`launch_tes3mp_server_requiring`].
pub fn launch_tes3mp_server(
    sink: Arc<dyn EventSink>,
    manager: Arc<ProcessManager>,
    instance_id: &str,
    instance_root: &Path,
    data_dir: &Path,
    scripts: Option<&ChosenScripts>,
) -> Result<(), String> {
    // Called for its side effect only: it writes the launch cfg that
    // `resolve_instance_openmw_config` reads back on the next line. The
    // dedicated server never reads openmw.cfg itself, so the paths go unused.
    let (_launch_cfg, _launch_settings) = prepare_launch_cfg(data_dir)?;
    let tes3mp_dir = instance_tes3mp_dir(instance_root);
    let resolved = resolve_instance_openmw_config(data_dir)?;
    let required = build_required_data_files(&resolved, &tes3mp_dir)?;
    launch_tes3mp_server_requiring(
        sink,
        manager,
        instance_id,
        instance_root,
        &required,
        scripts,
    )
}

/// The server scripts that co-admins chose, with which a server starts only in a fence.
pub struct ChosenScripts {
    /// What TES3MP is shown of them.
    pub folder: PathBuf,
    /// What the server prints is handed to this, so that it can say which script stopped it.
    pub output: Arc<GameOutput>,
}

/// Launches the dedicated server and has it require what `published` tells players, which
/// may be another list than the one on disk now. Without a manifest, or with one from
/// before it carried the list, it is the one on disk.
pub fn launch_tes3mp_server_as_published(
    sink: Arc<dyn EventSink>,
    manager: Arc<ProcessManager>,
    instance_id: &str,
    instance_root: &Path,
    data_dir: &Path,
    published: Option<&LerevarManifest>,
    scripts: Option<&ChosenScripts>,
) -> Result<(), String> {
    match published.map(|manifest| &manifest.required_data_files) {
        Some(required) if !required.is_empty() => launch_tes3mp_server_requiring(
            sink,
            manager,
            instance_id,
            instance_root,
            required,
            scripts,
        ),
        _ => launch_tes3mp_server(sink, manager, instance_id, instance_root, data_dir, scripts),
    }
}

/// Launches the dedicated server and has it require `required` of players.
pub fn launch_tes3mp_server_requiring(
    sink: Arc<dyn EventSink>,
    manager: Arc<ProcessManager>,
    instance_id: &str,
    instance_root: &Path,
    required: &[RequiredDataFileEntry],
    scripts: Option<&ChosenScripts>,
) -> Result<(), String> {
    let tes3mp_dir = instance_tes3mp_dir(instance_root);
    write_required_data_files(&tes3mp_dir, required)?;
    let exe = find_executable(&tes3mp_dir, SERVER_EXE_NAMES, 5).ok_or_else(|| {
        format!(
            "Could not find TES3MP server executable under {}",
            tes3mp_dir.display()
        )
    })?;

    let working_dir = exe.parent().unwrap_or(&tes3mp_dir);
    let folder = scripts.map(|scripts| scripts.folder.as_path());
    let mut command = match manager.fence().around(instance_root, &exe, folder)? {
        Some(mut fenced) => {
            pipe_output(&mut fenced, working_dir);
            fenced
        }
        None => {
            let mut command = Command::new(&exe);
            configure_tes3mp_command(&mut command, working_dir);
            command
        }
    };
    let_end_in_order(&mut command);
    direct_server(&mut command, instance_root)?;

    let mut child = command
        .spawn()
        .map_err(|e| format!("Failed to launch TES3MP server: {e}"))?;

    let listener = |stream| scripts.map(|scripts| scripts.output.listener(stream));
    let (of_stdout, of_stderr) = (
        listener(ProcessStream::Stdout),
        listener(ProcessStream::Stderr),
    );
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    if let Some(out) = stdout {
        pipe_process_output(
            sink.clone(),
            instance_id.to_string(),
            ProcessRole::Server,
            ProcessStream::Stdout,
            BufReader::new(out),
            of_stdout,
        );
    }
    if let Some(err) = stderr {
        pipe_process_output(
            sink.clone(),
            instance_id.to_string(),
            ProcessRole::Server,
            ProcessStream::Stderr,
            BufReader::new(err),
            of_stderr,
        );
    }

    emit_event(
        &*sink,
        "process-status",
        &ProcessStatusEvent {
            instance_id: instance_id.to_string(),
            role: ProcessRole::Server.as_str().to_string(),
            running: true,
            exit_code: None,
        },
    );

    let child_handle = manager.insert(instance_id, ProcessRole::Server, child)?;
    spawn_exit_watcher(
        sink.clone(),
        manager.clone(),
        instance_id.to_string(),
        ProcessRole::Server,
        child_handle,
    );
    Ok(())
}

/// The program that `launch_tes3mp_server` would run under `tes3mp_dir`, or why
/// there is none to run, for the headless `lerevar-host`.
pub fn find_tes3mp_server_exe(tes3mp_dir: &Path) -> Result<PathBuf, String> {
    let exe = find_executable(tes3mp_dir, SERVER_EXE_NAMES, 5).ok_or_else(|| {
        format!(
            "Could not find a TES3MP server program under {}. Put a TES3MP release there.",
            tes3mp_dir.display()
        )
    })?;
    #[cfg(unix)]
    if !may_be_run(&exe) {
        return Err(format!(
            "{} may not be run by this user; `chmod +x` allows it.",
            exe.display()
        ));
    }
    Ok(exe)
}

#[cfg(unix)]
fn may_be_run(program: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(program.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a NUL-terminated string that outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// Blocking for a server, which gets time to end in order; a client is killed.
pub fn stop_tes3mp_process(
    sink: Arc<dyn EventSink>,
    manager: &ProcessManager,
    instance_id: &str,
    role: ProcessRole,
) -> Result<bool, String> {
    match role {
        ProcessRole::Client => manager.stop_client(Some(sink), instance_id),
        ProcessRole::Server => manager.stop_blocking(Some(sink), instance_id, role),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A folder for one test, which goes with it.
    struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch_dir(label: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!(
            "lerevar-find-executable-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    #[test]
    fn prefers_wrapper_script_over_x86_64_binary() {
        let dir = scratch_dir("wrapper-over-binary");
        fs::write(dir.join("tes3mp"), b"#!/bin/sh\n").unwrap();
        fs::write(dir.join("tes3mp.x86_64"), b"elf").unwrap();

        let found = find_executable(&dir, CLIENT_EXE_NAMES, 5).unwrap();
        assert_eq!(found, dir.join("tes3mp"));
    }

    #[test]
    fn falls_back_to_x86_64_binary_when_no_wrapper() {
        let dir = scratch_dir("binary-only");
        fs::write(dir.join("tes3mp.x86_64"), b"elf").unwrap();

        let found = find_executable(&dir, CLIENT_EXE_NAMES, 5).unwrap();
        assert_eq!(found, dir.join("tes3mp.x86_64"));
    }

    #[test]
    fn still_finds_windows_exe() {
        let dir = scratch_dir("windows-exe");
        fs::write(dir.join("tes3mp.exe"), b"pe").unwrap();

        let found = find_executable(&dir, CLIENT_EXE_NAMES, 5).unwrap();
        assert_eq!(found, dir.join("tes3mp.exe"));
    }

    /// A player's name can be in any encoding.
    #[cfg(unix)]
    #[test]
    fn output_that_is_not_utf8_does_not_end_the_reading() {
        let mut child = Command::new("sh")
            .args(["-c", r"printf 'J\366rg joined\r\nand left\n'"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let sink = Arc::new(crate::reporter::CollectingEventSink::default());
        pipe_process_output(
            sink.clone(),
            "inst".to_string(),
            ProcessRole::Server,
            ProcessStream::Stdout,
            BufReader::new(child.stdout.take().unwrap()),
            None,
        );
        child.wait().unwrap();

        let started = std::time::Instant::now();
        while sink.events().len() < 2 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "only read {:?}",
                sink.events()
            );
            thread::sleep(Duration::from_millis(5));
        }
        let events = sink.events();
        let lines: Vec<_> = events.iter().map(|(_, event)| &event["line"]).collect();
        assert_eq!(lines, ["J\u{fffd}rg joined", "and left"]);
    }

    /// As when the daemon is killed and its service manager then ends the rest.
    #[cfg(unix)]
    #[test]
    fn a_server_outlives_its_daemon_until_it_has_ended_in_order() {
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "kill -TERM $$; echo up; read -r _; echo; echo; exit 5",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let_end_in_order(&mut command);
        let mut child = command.spawn().unwrap();
        let mut said = String::new();
        // The pipe is gone after this line.
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        assert_eq!(said, "up\n");
        drop(child.stdin.take());
        assert_eq!(child.wait().unwrap().code(), Some(5));
    }

    #[test]
    fn finds_executable_in_nested_subdirectory() {
        let dir = scratch_dir("nested");
        let nested = dir.join("bin").join("linux");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("tes3mp-server.x86_64"), b"elf").unwrap();

        let found = find_executable(&dir, SERVER_EXE_NAMES, 5).unwrap();
        assert_eq!(found, nested.join("tes3mp-server.x86_64"));
    }

    /// A script that prints without a line break would fill the memory of the daemon.
    #[test]
    fn a_line_without_an_end_is_passed_on_in_pieces() {
        let longest = usize::try_from(LONGEST_LINE).unwrap();
        let output = format!("{}\nlast\n", "x".repeat(longest + 3));
        let sink = Arc::new(crate::reporter::CollectingEventSink::default());
        pipe_process_output(
            sink.clone(),
            "friday".to_string(),
            ProcessRole::Server,
            ProcessStream::Stdout,
            std::io::Cursor::new(output),
            None,
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let line = |event: &serde_json::Value| event["line"].as_str().map(str::len);
        loop {
            let events = sink.events();
            let lines: Vec<_> = events.iter().filter_map(|(_, event)| line(event)).collect();
            if lines.last() == Some(&4) {
                assert_eq!(lines, [longest, 3, 4]);
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{lines:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_password_of_a_refused_player_is_not_passed_on() {
        let output = "Wrong server password s3cret used by client at 10.0.0.1 used by client at \
                      10.0.0.2\nWrong server password s3cret\nada: the password is s3cret\n";
        let sink = Arc::new(crate::reporter::CollectingEventSink::default());
        pipe_process_output(
            sink.clone(),
            "friday".to_string(),
            ProcessRole::Server,
            ProcessStream::Stdout,
            std::io::Cursor::new(output),
            None,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while sink.events().len() < 3 {
            assert!(std::time::Instant::now() < deadline, "{:?}", sink.events());
            thread::sleep(std::time::Duration::from_millis(5));
        }
        let lines: Vec<_> = sink
            .events()
            .into_iter()
            .map(|(_, e)| e["line"].clone())
            .collect();
        assert_eq!(
            lines,
            [
                "Wrong server password (not shown) used by client at 10.0.0.2",
                "Wrong server password (not shown)",
                // Only TES3MP's own words tell us where one is.
                "ada: the password is s3cret",
            ]
        );
    }
}
