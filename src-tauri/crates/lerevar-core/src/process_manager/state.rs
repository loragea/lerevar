use std::collections::HashMap;
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use crate::openmw_ini_importer::OpenMwLaunchSession;
use crate::reporter::{emit_event, EventSink};
use crate::sync_client::types::ProcessStatusEvent;

use super::fence::Fence;
use super::orderly_end::ask_to_end;
use super::types::ProcessRole;

/// How long a TES3MP server may take to end by itself before it is killed. On a slow disk its
/// scripts need more than ten seconds to save. The end of a daemon has to fit in the
/// `TimeoutStopSec` of its unit, and its servers end side by side.
const TIME_TO_END: Duration = Duration::from_secs(20);

/// Between two looks at whether a server that was asked to end has done so.
const LOOK: Duration = Duration::from_millis(20);

pub struct ManagedProcess {
    pub child: Arc<Mutex<Option<Child>>>,
    /// When this child was handed to the manager, which is within
    /// milliseconds of when it was spawned. Reported by
    /// `GET /admin/status` as the game server's uptime anchor.
    pub started_at: DateTime<Utc>,
    /// It has been asked to end and may still run. Whoever stops it has the child.
    ending: bool,
}

pub struct ProcessManager {
    processes: Mutex<HashMap<String, ManagedProcess>>,
    openmw_session: OpenMwSessionSlot,
    /// How each process ended that did so on its own, until the next one of
    /// its role is launched.
    exits: Mutex<HashMap<String, ExitStatus>>,
    /// See [`ProcessManager::ending_whole_groups`].
    ends_whole_groups: bool,
    time_to_end: Duration,
    /// What servers are started in.
    fence: Fence,
}

type OpenMwSessionSlot = Arc<Mutex<Option<OpenMwLaunchSession>>>;

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            processes: Mutex::new(HashMap::new()),
            openmw_session: Arc::new(Mutex::new(None)),
            exits: Mutex::new(HashMap::new()),
            ends_whole_groups: false,
            time_to_end: TIME_TO_END,
            fence: Fence::default(),
        }
    }

    /// Servers are started in `fence` from now on.
    pub fn fenced(self, fence: Fence) -> Self {
        Self { fence, ..self }
    }

    pub fn fence(&self) -> &Fence {
        &self.fence
    }

    /// A manager for `lerevar-host`, which starts a dead server again: when a
    /// process exits, what is left of its process group is killed. The TES3MP
    /// server is the child of a wrapper script (see `configure_tes3mp_command`
    /// in spawn.rs), and one that outlived it would keep the game port.
    pub fn ending_whole_groups() -> Self {
        Self {
            ends_whole_groups: true,
            ..Self::new()
        }
    }

    /// How the last process for `role` ended, if it did so on its own and no
    /// other was launched since.
    pub fn last_exit(&self, instance_id: &str, role: ProcessRole) -> Option<ExitStatus> {
        let exits = self.exits.lock().ok()?;
        exits.get(&Self::key(instance_id, role)).copied()
    }

    fn note_exit(&self, key: &str, status: ExitStatus) {
        if let Ok(mut exits) = self.exits.lock() {
            exits.insert(key.to_string(), status);
        }
    }

    /// Runs `begin`, which puts the files of a session in place, unless the last session still
    /// has to put its own back.
    pub fn begin_openmw_session(
        &self,
        begin: impl FnOnce() -> Result<OpenMwLaunchSession, String>,
    ) -> Result<(), String> {
        let mut guard = self
            .openmw_session
            .lock()
            .map_err(|_| "Process manager lock poisoned".to_string())?;
        if guard.is_some() {
            return Err(
                "The last TES3MP session has not ended yet. Close the game, or try again in a moment."
                    .to_string(),
            );
        }
        *guard = Some(begin()?);
        Ok(())
    }

    /// Puts the client on record with the session, for a Lerevar that comes after this
    /// one while the client still runs.
    pub fn client_started(&self, pid: u32) {
        let Ok(mut guard) = self.openmw_session.lock() else {
            return;
        };
        if let Some(Err(err)) = guard.as_mut().map(|session| session.game_started(pid)) {
            log::error!("Could not put the TES3MP client on record: {err}");
        }
    }

    /// Puts the files the client found in its folder back, unless it still runs. They then
    /// stay on record for the next launch or start of Lerevar.
    pub fn restore_openmw_session_if_any(&self) {
        restore_openmw_session(&self.openmw_session);
    }

    /// Whether the client's folder holds what is there for one session only: from just before
    /// the client starts until it is gone and the player's files are back.
    pub fn has_openmw_session(&self) -> bool {
        self.openmw_session
            .lock()
            .is_ok_and(|guard| guard.is_some())
    }

    pub fn key(instance_id: &str, role: ProcessRole) -> String {
        format!("{}:{}", instance_id, role.as_str())
    }

    pub fn running_instance_for_role(&self, role: ProcessRole) -> Result<Option<String>, String> {
        let suffix = format!(":{}", role.as_str());
        let keys: Vec<String> = {
            let guard = self
                .processes
                .lock()
                .map_err(|_| "Process manager lock poisoned".to_string())?;
            guard
                .keys()
                .filter(|key| key.ends_with(&suffix))
                .cloned()
                .collect()
        };

        for key in keys {
            let Some(instance_id) = key.strip_suffix(&suffix) else {
                continue;
            };
            if self.is_running(instance_id, role)? {
                return Ok(Some(instance_id.to_string()));
            }
        }

        Ok(None)
    }

    pub fn ensure_can_launch(&self, instance_id: &str, role: ProcessRole) -> Result<(), String> {
        if let Some(other) = self.running_instance_for_role(role)? {
            if other != instance_id {
                return Err(format!(
                    "A TES3MP {} is already running for instance \"{other}\". Stop it before launching another.",
                    role.as_str()
                ));
            }
        }
        if self.is_ending(&Self::key(instance_id, role)) {
            return Err(format!(
                "The TES3MP {} of this instance is still ending. Try again in a moment.",
                role.as_str()
            ));
        }
        Ok(())
    }

    pub fn global_status(&self) -> Result<super::types::GlobalProcessStatus, String> {
        Ok(super::types::GlobalProcessStatus {
            client_instance_id: self.running_instance_for_role(ProcessRole::Client)?,
            server_instance_id: self.running_instance_for_role(ProcessRole::Server)?,
        })
    }

    pub fn insert(
        &self,
        instance_id: &str,
        role: ProcessRole,
        child: Child,
    ) -> Result<Arc<Mutex<Option<Child>>>, String> {
        self.ensure_can_launch(instance_id, role)?;

        let key = Self::key(instance_id, role);
        let wrapped = Arc::new(Mutex::new(Some(child)));
        let mut guard = self
            .processes
            .lock()
            .map_err(|_| "Process manager lock poisoned".to_string())?;

        if let Some(existing) = guard.remove(&key) {
            stop_child_in_background(existing.child, None, None);
        }
        if let Ok(mut exits) = self.exits.lock() {
            exits.remove(&key);
        }

        guard.insert(
            key,
            ManagedProcess {
                child: wrapped.clone(),
                started_at: Utc::now(),
                ending: false,
            },
        );
        Ok(wrapped)
    }

    /// Kills the client, without blocking the caller.
    pub fn stop_client(
        &self,
        sink: Option<Arc<dyn EventSink>>,
        instance_id: &str,
    ) -> Result<bool, String> {
        let key = Self::key(instance_id, ProcessRole::Client);
        let child_arc = {
            let mut guard = self
                .processes
                .lock()
                .map_err(|_| "Process manager lock poisoned".to_string())?;
            guard.remove(&key).map(|managed| managed.child)
        };

        let Some(child_arc) = child_arc else {
            return Ok(false);
        };

        let instance_id = instance_id.to_string();
        let role_str = ProcessRole::Client.as_str().to_string();
        stop_child_in_background(
            child_arc,
            Some(self.openmw_session.clone()),
            sink.map(|sink| (sink, instance_id, role_str)),
        );
        Ok(true)
    }

    /// Ends the process on the calling thread, and returns whether there was one. A server
    /// is asked to end, and killed with its process group if it has not after
    /// [`TIME_TO_END`]; a client is killed at once. When this returns, the process itself is
    /// gone. The rest of its group has been sent SIGKILL but is not waited for, so a port
    /// it held may be taken for a moment longer.
    ///
    /// While a server ends it counts as running, so nobody starts another on its port or
    /// deletes its folder.
    ///
    /// This is also what `lerevar-host` does after a fault of its own, so a poisoned lock
    /// does not keep it from killing.
    pub fn stop_blocking(
        &self,
        sink: Option<Arc<dyn EventSink>>,
        instance_id: &str,
        role: ProcessRole,
    ) -> Result<bool, String> {
        let key = Self::key(instance_id, role);
        let found = {
            let mut guard = self.lock_processes();
            guard.get_mut(&key).map(|managed| {
                let ending = std::mem::replace(&mut managed.ending, true);
                (managed.child.clone(), ending)
            })
        };
        let Some((child_arc, already_ending)) = found else {
            return Ok(false);
        };
        if already_ending {
            while self.is_managed(&key, &child_arc) {
                thread::sleep(LOOK);
            }
            return Ok(true);
        }

        let exit_code = match role {
            ProcessRole::Client => kill_and_reap(&child_arc, self.ends_whole_groups),
            ProcessRole::Server => end_and_reap(&child_arc, self.time_to_end),
        };
        self.forget(&key, &child_arc);
        if role == ProcessRole::Client {
            self.restore_openmw_session_if_any();
        }
        let Some(exit_code) = exit_code else {
            // Already gone (raced with natural exit); the exit watcher
            // emitted its own process-status, nothing more to report.
            return Ok(true);
        };
        if let Some(sink) = sink {
            emit_event(
                &*sink,
                "process-status",
                &ProcessStatusEvent {
                    instance_id: instance_id.to_string(),
                    role: role.as_str().to_string(),
                    running: false,
                    exit_code,
                },
            );
        }
        Ok(true)
    }

    /// Ends whatever server runs, as [`Self::stop_blocking`] does, for an app that is about
    /// to go.
    pub fn stop_server_blocking(&self) -> Result<(), String> {
        while let Some(instance_id) = self.running_instance_for_role(ProcessRole::Server)? {
            self.stop_blocking(None, &instance_id, ProcessRole::Server)?;
        }
        Ok(())
    }

    /// Also after a panic of somebody who had it: the map is never left half changed.
    fn lock_processes(&self) -> MutexGuard<'_, HashMap<String, ManagedProcess>> {
        self.processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn is_ending(&self, key: &str) -> bool {
        let processes = self.lock_processes();
        processes.get(key).is_some_and(|managed| managed.ending)
    }

    /// Whether the entry of `key` is that of `child`, and not of one that was launched since.
    fn is_managed(&self, key: &str, child: &Arc<Mutex<Option<Child>>>) -> bool {
        let processes = self.lock_processes();
        let managed = processes.get(key);
        managed.is_some_and(|managed| Arc::ptr_eq(&managed.child, child))
    }

    /// Drops the entry of a process that is gone, unless another one was
    /// launched under the same key since.
    fn forget(&self, key: &str, gone: &Arc<Mutex<Option<Child>>>) {
        let mut guard = self.lock_processes();
        if guard
            .get(key)
            .is_some_and(|managed| Arc::ptr_eq(&managed.child, gone))
        {
            guard.remove(key);
        }
    }

    /// The pid of the tracked child for `role`, or `None` when nothing is
    /// tracked. On Linux this is the pid of TES3MP's wrapper script — the same
    /// pid the manager signals as a process group, not a second one — and it
    /// is only meaningful while the child is alive, so callers pair it with
    /// [`ProcessManager::is_running`] or read it right after a launch.
    pub fn pid(&self, instance_id: &str, role: ProcessRole) -> Result<Option<u32>, String> {
        let Some(child_arc) = self.child_handle(instance_id, role)? else {
            return Ok(None);
        };
        let slot = child_arc
            .lock()
            .map_err(|_| "Process child lock poisoned".to_string())?;
        Ok(slot.as_ref().map(|child| child.id()))
    }

    /// When the tracked child for `role` was launched, or `None` when nothing
    /// is tracked.
    pub fn started_at(
        &self,
        instance_id: &str,
        role: ProcessRole,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let guard = self
            .processes
            .lock()
            .map_err(|_| "Process manager lock poisoned".to_string())?;
        Ok(guard
            .get(&Self::key(instance_id, role))
            .map(|managed| managed.started_at))
    }

    /// The child handle for `role`, cloned out from under the map lock so no
    /// caller holds both locks at once.
    fn child_handle(
        &self,
        instance_id: &str,
        role: ProcessRole,
    ) -> Result<Option<Arc<Mutex<Option<Child>>>>, String> {
        let guard = self
            .processes
            .lock()
            .map_err(|_| "Process manager lock poisoned".to_string())?;
        Ok(guard
            .get(&Self::key(instance_id, role))
            .map(|managed| managed.child.clone()))
    }

    /// Report whether the managed child is still alive, WITHOUT taking it.
    ///
    /// This is a pure observation: callers poll it (the GUI's
    /// `is_instance_process_running` command, `lerevar-host`'s supervision
    /// loop, the delete guard), and an observer must never consume the exit.
    /// Only `spawn_exit_watcher` (natural exit) and the stop paths reap a
    /// child, because those are the paths that emit the final
    /// `process-status` and end the session of the client's folder; if a
    /// poll cleared the slot first, the watcher would see an empty slot,
    /// take it for a `stop()` and return silently — leaving the host's settings
    /// among the player's.
    ///
    /// So an exited-but-unreaped child reports `Ok(false)` while its entry
    /// stays in the map. `try_wait` caches the status, so the watcher still
    /// sees the exit on its next tick and cleans up then. Nothing keys off
    /// entry presence — `running_instance_for_role` (and through it
    /// `ensure_can_launch` and `global_status`) asks this method, so a
    /// lingering exited entry never blocks a relaunch.
    pub fn is_running(&self, instance_id: &str, role: ProcessRole) -> Result<bool, String> {
        let key = Self::key(instance_id, role);
        let guard = self
            .processes
            .lock()
            .map_err(|_| "Process manager lock poisoned".to_string())?;

        let Some(managed) = guard.get(&key) else {
            return Ok(false);
        };
        if managed.ending {
            return Ok(true);
        }

        let child_arc = managed.child.clone();
        drop(guard);

        let mut slot = child_arc
            .lock()
            .map_err(|_| "Process child lock poisoned".to_string())?;

        let Some(ref mut child) = *slot else {
            return Ok(false);
        };

        match exit_of(child, self.ends_whole_groups) {
            // Exited — but leave the child in the slot and the entry in the
            // map for the exit watcher to reap; see the doc comment above.
            Ok(Some(status)) => {
                self.note_exit(&key, status);
                Ok(false)
            }
            Ok(None) => Ok(true),
            Err(_) => Ok(false),
        }
    }
}

fn restore_openmw_session(slot: &OpenMwSessionSlot) {
    // Locked until the files are back, so that the app's window is not closed before.
    let Ok(mut guard) = slot.lock() else {
        return;
    };
    let Some(session) = guard.take() else {
        return;
    };
    if let Err(err) = crate::openmw_ini_importer::restore_openmw_launch(session) {
        log::error!("Failed to put the player's OpenMW files back after TES3MP: {err}");
    }
}

/// Best-effort SIGKILL to the whole process group `pid` leads (spawn.rs sets
/// `process_group(0)` on every TES3MP child, so `pid` is also its pgid).
/// Reaches the real ELF binary a wrapper script (tes3mp/tes3mp-server) ran
/// as a plain child rather than `exec`'d into — see the comment on
/// `configure_tes3mp_command` in spawn.rs.
///
/// The group is signalled with kill(2), never by running kill(1): kill(1)'s
/// handling of a negative pid differs between implementations, and a common
/// one (procps-ng 3.3.17) signals the caller's own process group instead —
/// killing this app. Errors (an already-dead group) are ignored — the direct
/// `child.kill()` right after this call is the authoritative fallback.
#[cfg(unix)]
pub(super) fn kill_process_group(pid: u32) {
    // pid 0 would make kill(2) signal our own process group — the very
    // failure this function exists to avoid — and a pid past `pid_t` is not
    // a child we spawned.
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pgid <= 0 {
        return;
    }
    // SAFETY: kill(2) has no memory-safety preconditions. `pgid` is the pid
    // of a live child spawned with `process_group(0)`, so it is that
    // child's process-group id, and the negated value addresses that group.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

/// Whether `child` has exited, and how. With `end_group`, what is left of the
/// process group it led is killed first.
///
/// That has to happen before the child is reaped. Until then its pid, which is
/// also the group's id, cannot belong to anybody else; afterwards the signal
/// could hit a stranger. So the child is looked at without reaping it, and
/// reaped only once the group is gone.
fn exit_of(child: &mut Child, end_group: bool) -> std::io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    if end_group {
        match exited_but_not_reaped(child.id()) {
            Some(true) => kill_process_group(child.id()),
            Some(false) => return Ok(None),
            // Reaped already, and `try_wait` knows how it ended.
            None => {}
        }
    }
    #[cfg(not(unix))]
    let _ = end_group;
    child.try_wait()
}

/// `None` when `pid` is no child of ours that could still be reaped.
#[cfg(unix)]
fn exited_but_not_reaped(pid: u32) -> Option<bool> {
    // SAFETY: `siginfo_t` is plain data for which all zeroes is a valid value.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: waitid(2) writes to `info`, which outlives the call, and
    // `WNOWAIT` leaves the child as it is.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result != 0 {
        return None;
    }
    // SAFETY: waitid(2) succeeded, so `si_pid` is set: to 0 while the child runs.
    Some(unsafe { info.si_pid() } != 0)
}

/// Asks the server in `child_arc` to end, waits up to `time_to_end` until it has, and
/// kills it if it has not. Whatever it started and left behind in its process group goes
/// with it either way. The answer is that of [`kill_and_reap`].
///
/// The child is out of its slot from the start, so the exit watcher leaves it alone.
fn end_and_reap(
    child_arc: &Arc<Mutex<Option<Child>>>,
    time_to_end: Duration,
) -> Option<Option<i32>> {
    let mut child = {
        let mut slot = child_arc.lock().unwrap_or_else(PoisonError::into_inner);
        slot.take()?
    };
    if matches!(exit_of(&mut child, true), Ok(Some(_))) {
        return Some(reap(child));
    }
    match ask_to_end(&mut child) {
        Ok(()) => {
            let asked = Instant::now();
            while asked.elapsed() < time_to_end {
                thread::sleep(LOOK);
                if matches!(exit_of(&mut child, true), Ok(Some(_))) {
                    return Some(reap(child));
                }
            }
            log::warn!(
                "The TES3MP server did not end within {time_to_end:?} and is killed. What its \
                 scripts had not written down is lost."
            );
        }
        Err(error) => {
            log::warn!("The TES3MP server cannot be asked to end and is killed: {error}")
        }
    }
    #[cfg(unix)]
    kill_process_group(child.id());
    let _ = child.kill();
    Some(reap(child))
}

fn reap(mut child: Child) -> Option<i32> {
    child.wait().ok().and_then(|status| status.code())
}

/// Kill and reap the child held in `child_arc`, if any. `None` means the
/// slot was already empty (a race with natural exit — the exit watcher
/// already emitted its own status); `Some(code)` means this call did the
/// killing, with `code` its exit code if captured. Shared by the
/// non-blocking (`stop_child_in_background`) and blocking (`stop_blocking`)
/// ways to stop a client so both kill the same way.
fn kill_and_reap(child_arc: &Arc<Mutex<Option<Child>>>, end_group: bool) -> Option<Option<i32>> {
    let mut slot = child_arc.lock().unwrap_or_else(PoisonError::into_inner);
    let mut child = slot.take()?;
    // A slot can hold an already-exited, already-reaped child: `is_running`
    // reaps with `try_wait` (deliberately, without taking the slot) and a
    // stop can land before the watcher's next tick. Once reaped, the pid is
    // free for the OS to reuse, so signalling its process group could hit an
    // unrelated process. `Child::kill` guards itself against that; the
    // group kill cannot, so skip both when the child is known
    // gone. `wait()` below then just returns the cached status.
    if !matches!(exit_of(&mut child, end_group), Ok(Some(_))) {
        #[cfg(unix)]
        kill_process_group(child.id());
        let _ = child.kill();
    }
    Some(reap(child))
}

/// Kill and reap a child on a background thread so Tauri commands never block on `wait()`.
/// Only this path (or the watch thread after natural exit) may call `wait()`.
/// The player's files go back after it, as the game may write them until it is gone.
fn stop_child_in_background(
    child_arc: Arc<Mutex<Option<Child>>>,
    session: Option<OpenMwSessionSlot>,
    status_emit: Option<(Arc<dyn EventSink>, String, String)>,
) {
    thread::spawn(move || {
        // With nothing left to kill, the exit watcher was first and does the rest.
        let Some(exit_code) = kill_and_reap(&child_arc, false) else {
            return;
        };
        if let Some(session) = session {
            restore_openmw_session(&session);
        }

        if let Some((sink, instance_id, role)) = status_emit {
            emit_event(
                &*sink,
                "process-status",
                &ProcessStatusEvent {
                    instance_id,
                    role,
                    running: false,
                    exit_code,
                },
            );
        }
    });
}

/// Poll for process exit without holding the child lock across `wait()`.
pub fn spawn_exit_watcher(
    sink: Arc<dyn EventSink>,
    manager: Arc<ProcessManager>,
    instance_id: String,
    role: ProcessRole,
    child_arc: Arc<Mutex<Option<Child>>>,
) {
    thread::spawn(move || {
        let exit_code = loop {
            thread::sleep(Duration::from_millis(250));

            let status = {
                let mut slot = match child_arc.lock() {
                    Ok(g) => g,
                    Err(_) => break None,
                };
                let Some(ref mut child) = *slot else {
                    // Stopped via stop(); that path emits process-status.
                    return;
                };
                match exit_of(child, manager.ends_whole_groups) {
                    Ok(Some(status)) => {
                        // While the slot is locked, so that whoever finds it
                        // empty also finds how the process ended.
                        manager.note_exit(&ProcessManager::key(&instance_id, role), status);
                        *slot = None;
                        Some(status.code())
                    }
                    Ok(None) => continue,
                    Err(_) => {
                        *slot = None;
                        None
                    }
                }
            };

            if let Some(code) = status {
                break code;
            }
        };

        manager.forget(&ProcessManager::key(&instance_id, role), &child_arc);
        if role == ProcessRole::Client {
            manager.restore_openmw_session_if_any();
        }
        emit_event(
            &*sink,
            "process-status",
            &ProcessStatusEvent {
                instance_id,
                role: role.as_str().to_string(),
                running: false,
                exit_code,
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reporter::CollectingEventSink;
    use std::process::{Command, Stdio};

    const DEADLINE: Duration = Duration::from_secs(10);

    /// Otherwise systemd kills a daemon that waits for a server, and that server with it.
    #[test]
    fn the_daemons_unit_leaves_a_server_the_time_to_end() {
        let unit = include_str!("../../../../../packaging/systemd/lerevar-host.service");
        let limit = unit
            .lines()
            .find_map(|line| line.strip_prefix("TimeoutStopSec="));
        let limit = Duration::from_secs(limit.unwrap().parse().unwrap());
        assert!(TIME_TO_END + Duration::from_secs(5) <= limit);
    }

    /// A child that exits on its own, immediately. Written per-platform
    /// rather than `cfg(unix)`-gated so the tests also run on the Windows
    /// build; `true` and `cmd /C exit 0` are the shortest-lived programs
    /// each platform is guaranteed to have.
    fn short_lived_child() -> Child {
        #[cfg(unix)]
        let mut command = Command::new("true");
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd");
            command.args(["/C", "exit", "0"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived child")
    }

    /// Poll `is_running` until it reports the child gone — this is exactly
    /// what the GUI's `is_instance_process_running` command and
    /// `lerevar-host`'s supervision loop do, and it is the observation that
    /// used to steal the exit from the watcher.
    fn poll_until_not_running(manager: &ProcessManager, instance_id: &str, role: ProcessRole) {
        let start = Instant::now();
        while start.elapsed() < DEADLINE {
            if !manager.is_running(instance_id, role).expect("is_running") {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("child never reported as exited");
    }

    fn entry_present(manager: &ProcessManager, instance_id: &str, role: ProcessRole) -> bool {
        manager
            .processes
            .lock()
            .unwrap()
            .contains_key(&ProcessManager::key(instance_id, role))
    }

    fn child_slot_occupied(manager: &ProcessManager, instance_id: &str, role: ProcessRole) -> bool {
        let guard = manager.processes.lock().unwrap();
        let managed = guard
            .get(&ProcessManager::key(instance_id, role))
            .expect("entry present");
        let occupied = managed.child.lock().unwrap().is_some();
        occupied
    }

    fn wait_for_events(sink: &CollectingEventSink) -> Vec<(&'static str, serde_json::Value)> {
        let start = Instant::now();
        loop {
            let events = sink.events();
            if !events.is_empty() {
                return events;
            }
            if start.elapsed() >= DEADLINE {
                return events;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn is_running_reports_exit_without_reaping_the_entry() {
        let manager = ProcessManager::new();
        manager
            .insert("inst", ProcessRole::Client, short_lived_child())
            .expect("insert");

        poll_until_not_running(&manager, "inst", ProcessRole::Client);

        assert!(
            entry_present(&manager, "inst", ProcessRole::Client),
            "is_running must not remove the map entry — the watcher still needs it"
        );
        assert!(
            child_slot_occupied(&manager, "inst", ProcessRole::Client),
            "is_running must not empty the child slot — an empty slot reads as stop()"
        );
        // Repeated polling stays stable: `try_wait` hands back the cached status.
        assert!(!manager.is_running("inst", ProcessRole::Client).unwrap());
        assert!(entry_present(&manager, "inst", ProcessRole::Client));
    }

    #[test]
    fn exit_watcher_still_emits_after_a_poll_saw_the_exit() {
        let sink = Arc::new(CollectingEventSink::default());
        let manager = Arc::new(ProcessManager::new());
        let child_handle = manager
            .insert("inst", ProcessRole::Client, short_lived_child())
            .expect("insert");
        spawn_exit_watcher(
            sink.clone(),
            manager.clone(),
            "inst".to_string(),
            ProcessRole::Client,
            child_handle,
        );

        // Race the watcher's first tick, the way a GUI poll does.
        poll_until_not_running(&manager, "inst", ProcessRole::Client);

        let events = wait_for_events(&sink);
        assert_eq!(
            events.len(),
            1,
            "expected exactly one process-status from the watcher, got {events:?}"
        );
        let (name, payload) = &events[0];
        assert_eq!(*name, "process-status");
        assert_eq!(payload["instanceId"], "inst");
        assert_eq!(payload["role"], "client");
        assert_eq!(payload["running"], false);
        assert_eq!(payload["exitCode"], 0);

        // The watcher, not the poll, is what clears the entry.
        let start = Instant::now();
        while entry_present(&manager, "inst", ProcessRole::Client) {
            assert!(
                start.elapsed() < DEADLINE,
                "watcher never removed the entry"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The watcher finds the first server gone, and before it has dropped the
    /// entry the next one is in its place.
    #[test]
    fn the_watcher_of_a_dead_server_leaves_the_next_one_in_place() {
        let sink = Arc::new(CollectingEventSink::default());
        let manager = Arc::new(ProcessManager::new());
        let first = manager
            .insert("inst", ProcessRole::Server, short_lived_child())
            .unwrap();
        let mut processes = manager.processes.lock().unwrap();
        spawn_exit_watcher(
            sink.clone(),
            manager.clone(),
            "inst".to_string(),
            ProcessRole::Server,
            first.clone(),
        );
        let start = Instant::now();
        while first.lock().unwrap().is_some() {
            assert!(start.elapsed() < DEADLINE, "the exit was never seen");
            thread::sleep(Duration::from_millis(5));
        }
        // The watcher now waits for the map.
        processes.insert(
            ProcessManager::key("inst", ProcessRole::Server),
            ManagedProcess {
                child: Arc::new(Mutex::new(Some(short_lived_child()))),
                started_at: Utc::now(),
                ending: false,
            },
        );
        drop(processes);

        assert_eq!(wait_for_events(&sink).len(), 1);
        assert!(entry_present(&manager, "inst", ProcessRole::Server));
        manager
            .stop_blocking(None, "inst", ProcessRole::Server)
            .unwrap();
    }

    /// The daemon stops its server also after a panic of its own.
    #[test]
    fn poisoned_locks_do_not_keep_a_server_from_being_stopped() {
        let manager = ProcessManager::new();
        let child = Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) {
                &["-n", "60", "127.0.0.1"][..]
            } else {
                &["60"]
            })
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let slot = manager.insert("inst", ProcessRole::Server, child).unwrap();
        thread::scope(|scope| {
            let panicked = scope.spawn(|| {
                let _processes = manager.processes.lock().unwrap();
                let _slot = slot.lock().unwrap();
                panic!("on purpose");
            });
            assert!(panicked.join().is_err());
        });

        let sink = Arc::new(CollectingEventSink::default());
        assert!(manager
            .stop_blocking(Some(sink.clone()), "inst", ProcessRole::Server)
            .unwrap());
        // Reported by whoever did the killing.
        assert_eq!(sink.events().len(), 1);
    }

    /// The app's window may close as soon as the session is over, and must not before.
    #[test]
    fn a_stopped_clients_session_is_over_when_the_players_files_are_back() {
        let (session, dir, players_own) =
            crate::openmw_ini_importer::begun_session("stopped-client");
        let manager = ProcessManager::new();
        manager.begin_openmw_session(|| Ok(session)).unwrap();
        let refused = manager.begin_openmw_session(|| panic!("no file is touched"));
        assert!(refused.is_err());
        let client = Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) {
                &["-n", "60", "127.0.0.1"][..]
            } else {
                &["60"]
            })
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        manager.client_started(client.id());
        manager.insert("inst", ProcessRole::Client, client).unwrap();

        assert!(manager.stop_client(None, "inst").unwrap());
        let start = Instant::now();
        while manager.has_openmw_session() {
            assert!(start.elapsed() < DEADLINE, "the session never ended");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(players_own(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exited_child_never_blocks_the_next_launch() {
        let manager = ProcessManager::new();
        manager
            .insert("inst", ProcessRole::Server, short_lived_child())
            .expect("insert");
        poll_until_not_running(&manager, "inst", ProcessRole::Server);

        // No watcher here, so the exited entry lingers for the whole test —
        // the worst case of the window this fix opens.
        assert!(entry_present(&manager, "inst", ProcessRole::Server));
        assert!(manager
            .running_instance_for_role(ProcessRole::Server)
            .unwrap()
            .is_none());
        manager
            .ensure_can_launch("other", ProcessRole::Server)
            .expect("a dead process must not reserve the role");
        assert!(manager
            .global_status()
            .unwrap()
            .server_instance_id
            .is_none());

        // Relaunching the same instance replaces the stale entry.
        manager
            .insert("inst", ProcessRole::Server, short_lived_child())
            .expect("relaunch");
        assert!(entry_present(&manager, "inst", ProcessRole::Server));
    }

    #[test]
    fn stop_after_an_observed_exit_still_reports_and_clears() {
        let sink = Arc::new(CollectingEventSink::default());
        let manager = ProcessManager::new();
        manager
            .insert("inst", ProcessRole::Server, short_lived_child())
            .expect("insert");
        poll_until_not_running(&manager, "inst", ProcessRole::Server);

        // stop_blocking on an exited-but-unreaped child: it must not signal
        // the (now reusable) pid, and it still reports the exit.
        assert!(manager
            .stop_blocking(Some(sink.clone()), "inst", ProcessRole::Server)
            .expect("stop_blocking"));
        let events = sink.events();
        assert_eq!(
            events.len(),
            1,
            "expected one process-status, got {events:?}"
        );
        assert_eq!(events[0].1["running"], false);
        assert_eq!(events[0].1["exitCode"], 0);
        assert!(!entry_present(&manager, "inst", ProcessRole::Server));
    }

    /// Kills a leftover sleeper if a test fails before its group is
    /// signalled, so a failing run leaves nothing behind.
    #[cfg(unix)]
    struct KillOnDrop(Option<libc::pid_t>);

    #[cfg(unix)]
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(pid) = self.0.filter(|pid| *pid > 0) {
                // SAFETY: kill(2) has no memory-safety preconditions; `pid`
                // is positive, so only that one process is addressed.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }

    /// True once `pid` no longer exists or is a zombie awaiting its reaper.
    #[cfg(unix)]
    fn process_gone(pid: libc::pid_t) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/status")) {
            Err(_) => true,
            Ok(status) => status
                .lines()
                .any(|line| line.starts_with("State:") && line.contains('Z')),
        }
    }

    /// A folder for one test, which goes with it.
    #[cfg(unix)]
    struct Scratch(std::path::PathBuf);

    #[cfg(unix)]
    impl Scratch {
        fn new(label: &str) -> Self {
            let name = format!("lerevar-state-{label}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn written(&self, file: &str) -> Option<String> {
            let text = std::fs::read_to_string(self.0.join(file)).ok()?;
            text.ends_with('\n').then(|| text.trim().to_string())
        }

        fn wait_for(&self, file: &str) -> String {
            let start = Instant::now();
            loop {
                if let Some(text) = self.written(file) {
                    return text;
                }
                assert!(start.elapsed() < DEADLINE, "{file} was never written");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A shell that does as `script` says in `dir`, after it has started a program that
    /// goes on by itself. Returns both, and the program goes with its guard.
    #[cfg(unix)]
    fn server(dir: &Scratch, script: &str) -> (Child, KillOnDrop, libc::pid_t) {
        use std::os::unix::process::CommandExt;

        let child = Command::new("sh")
            .args(["-c", &format!("sleep 300 & echo $! > sleeper; {script}")])
            .current_dir(&dir.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let sleeper = dir.wait_for("sleeper").parse().unwrap();
        assert!(!process_gone(sleeper), "the sleeper should be running");
        (child, KillOnDrop(Some(sleeper)), sleeper)
    }

    #[cfg(unix)]
    fn wait_until_gone(pid: libc::pid_t) {
        let start = Instant::now();
        while !process_gone(pid) {
            assert!(start.elapsed() < DEADLINE, "{pid} survived the stop");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Asked first, on the app's own hosting as well, and nothing that it started is left.
    #[cfg(unix)]
    #[test]
    fn a_server_ends_in_order_and_takes_the_rest_of_its_group_along() {
        let dir = Scratch::new("in-order");
        let (child, _guard, sleeper) = server(&dir, "read -r _ && echo saved > world; exit 4");
        let sink = Arc::new(CollectingEventSink::default());
        let manager = ProcessManager::new();
        manager.insert("inst", ProcessRole::Server, child).unwrap();

        assert!(manager
            .stop_blocking(Some(sink.clone()), "inst", ProcessRole::Server)
            .unwrap());
        assert_eq!(dir.written("world").as_deref(), Some("saved"));
        assert_eq!(sink.events().len(), 1);
        assert_eq!(sink.events()[0].1["exitCode"], 4);
        wait_until_gone(sleeper);
    }

    /// Whichever instance it is of. The app does not know.
    #[cfg(unix)]
    #[test]
    fn the_server_ends_in_order_when_the_app_closes() {
        let dir = Scratch::new("app-closes");
        let (child, _guard, sleeper) = server(&dir, "read -r _ && echo saved > world");
        let manager = ProcessManager::new();
        manager.insert("inst", ProcessRole::Server, child).unwrap();

        assert_eq!(manager.stop_server_blocking(), Ok(()));
        assert_eq!(dir.written("world").as_deref(), Some("saved"));
        wait_until_gone(sleeper);
        assert_eq!(manager.stop_server_blocking(), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_does_not_answer_is_killed_with_its_group() {
        let dir = Scratch::new("no-answer");
        let (child, _guard, sleeper) = server(&dir, "wait");
        let wrapper = libc::pid_t::try_from(child.id()).unwrap();
        let manager = ProcessManager {
            time_to_end: Duration::from_millis(50),
            ..ProcessManager::new()
        };
        manager.insert("inst", ProcessRole::Server, child).unwrap();

        // On a thread, as it would wait for ever if nothing were killed.
        let (tell, told) = std::sync::mpsc::channel();
        thread::spawn(move || tell.send(manager.stop_blocking(None, "inst", ProcessRole::Server)));
        let stopped = told.recv_timeout(DEADLINE);
        if stopped.is_err() {
            drop(KillOnDrop(Some(wrapper)));
        }
        assert_eq!(stopped, Ok(Ok(true)));
        wait_until_gone(sleeper);
    }

    /// It still has its port and writes its world.
    #[cfg(unix)]
    #[test]
    fn a_server_counts_as_running_until_it_has_ended() {
        let dir = Scratch::new("ending");
        let script = "read -r _; echo asked > asked; while [ ! -e done ]; do sleep 0.01; done";
        let (child, _guard, _) = server(&dir, script);
        let manager = ProcessManager::new();
        manager.insert("inst", ProcessRole::Server, child).unwrap();
        thread::scope(|scope| {
            let stop = || manager.stop_blocking(None, "inst", ProcessRole::Server);
            let first = scope.spawn(stop);
            dir.wait_for("asked");
            let second = scope.spawn(stop);
            let running = manager.is_running("inst", ProcessRole::Server);
            let launch = manager.ensure_can_launch("inst", ProcessRole::Server);
            let waits = !second.is_finished();
            std::fs::write(dir.0.join("done"), "").unwrap();
            assert_eq!((running, waits), (Ok(true), true));
            assert!(launch.unwrap_err().contains("still ending"));
            assert_eq!(first.join().unwrap(), Ok(true));
            assert_eq!(second.join().unwrap(), Ok(true));
        });
        assert_eq!(manager.is_running("inst", ProcessRole::Server), Ok(false));
        assert_eq!(
            manager.ensure_can_launch("inst", ProcessRole::Server),
            Ok(())
        );
    }

    /// The wrapper script dies and the server it started lives on, which would
    /// keep the game port from the next one.
    #[cfg(unix)]
    #[test]
    fn the_rest_of_the_group_goes_with_a_child_that_exits() {
        use std::os::unix::process::CommandExt;

        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 300 & echo $!; exit 3"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = command.spawn().expect("spawn wrapper");
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let sleeper: libc::pid_t = line.trim().parse().unwrap();
        let _sleeper_guard = KillOnDrop(Some(sleeper));

        let manager = ProcessManager::ending_whole_groups();
        manager.insert("inst", ProcessRole::Server, child).unwrap();
        poll_until_not_running(&manager, "inst", ProcessRole::Server);

        let start = Instant::now();
        while !process_gone(sleeper) {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "{sleeper} outlived the wrapper that started it"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let exit = manager.last_exit("inst", ProcessRole::Server).unwrap();
        assert_eq!(exit.code(), Some(3));
    }

    /// pid 0 must not reach kill(2): `kill(0, SIGKILL)` would take down this
    /// test binary's own process group. Surviving the call is the assertion.
    #[cfg(unix)]
    #[test]
    fn the_group_kill_ignores_pid_zero() {
        kill_process_group(0);
        kill_process_group(u32::MAX);
    }
}
