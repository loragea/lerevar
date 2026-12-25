//! Starting a game server beside the real one, to see whether it comes up.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read};
use std::path::Path;
use std::process::{Child, ExitStatus};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::fence::{Fence, TrialFolders};
use super::profile::direct_server;
use super::spawn::{find_tes3mp_server_exe, let_end_in_order, pipe_output};
#[cfg(unix)]
use super::state::kill_process_group;
use crate::instance_setup::instance_tes3mp_dir;

/// How many trials this host runs at the same time. Each can use a processor for as long as
/// it runs.
const MOST_AT_ONCE: usize = 2;
/// How long a trial waits for its turn.
const PATIENCE: Duration = Duration::from_secs(30);
static RUNNING: Mutex<usize> = Mutex::new(0);
static ONE_LESS: Condvar = Condvar::new();

/// As much of a line as is taken for one.
const LONGEST_LINE: u64 = 4096;
/// The last of its lines, which are kept.
const LINES: usize = 400;
/// The largest file that it may write.
#[cfg(target_os = "linux")]
const LARGEST_FILE: u64 = 64 << 20;

/// What a trial may take.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Until the server has started.
    pub to_start: Duration,
    /// How long it then has to stay up.
    pub to_stay: Duration,
    /// How much it may print.
    pub output: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            to_start: Duration::from_secs(20),
            to_stay: Duration::from_secs(3),
            output: 16 << 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// It started and stayed up.
    Passed,
    Exited(ExitStatus),
    TooLong,
    PrintedTooMuch,
}

#[derive(Debug)]
pub(crate) struct Ended {
    pub end: End,
    /// The last lines that it printed.
    pub lines: Vec<String>,
    /// The last of those with the mark in them.
    pub marked: Vec<String>,
}

/// One of the trials that may run at the same time.
struct Turn;

impl Turn {
    fn take() -> Option<Self> {
        let is_full = |running: &mut usize| *running >= MOST_AT_ONCE;
        let waited = ONE_LESS.wait_timeout_while(Self::running(), PATIENCE, is_full);
        let (mut running, _) = waited.unwrap_or_else(PoisonError::into_inner);
        (*running < MOST_AT_ONCE).then(|| {
            *running += 1;
            Self
        })
    }

    fn running() -> MutexGuard<'static, usize> {
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *Self::running() -= 1;
        ONE_LESS.notify_one();
    }
}

/// The server that is tried. However the trial ends, it ends with it, and with it all that
/// a script has started: that is what the fence sees to when its first process is gone.
struct Tried(Child);

impl Drop for Tried {
    fn drop(&mut self) {
        // While it has not been reaped, nobody else has its number.
        if matches!(self.0.try_wait(), Ok(None)) {
            #[cfg(unix)]
            kill_process_group(self.0.id());
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Runs the server in `instance_root` with the scripts in `scripts`, in the fence, without
/// any network and with `own` in the place of what it would write. It passes once it has
/// printed `mark` and `started` on a line and stayed up. `None` when others take all the turns there are.
///
/// Blocking, for as long as `limits` say and until it has a turn.
pub(crate) fn try_server(
    fence: &Fence,
    instance_root: &Path,
    scripts: &Path,
    own: &TrialFolders,
    (mark, started): (&str, &str),
    limits: Limits,
) -> Result<Option<Ended>, String> {
    let exe = find_tes3mp_server_exe(&instance_tes3mp_dir(instance_root))?;
    let Some(_turn) = Turn::take() else {
        return Ok(None);
    };
    let mut command = fence.for_trial(instance_root, &exe, scripts, own)?;
    pipe_output(&mut command, exe.parent().unwrap_or(instance_root));
    let_end_in_order(&mut command);
    direct_server(&mut command, instance_root)?;
    limit_files(&mut command);
    let child = command
        .spawn()
        .map_err(|error| format!("The trial start did not begin: {error}"))?;
    let mut tried = Tried(child);

    let (tell, told) = sync_channel(64);
    let streams = [
        tried
            .0
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn Read + Send>),
        tried
            .0
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    for stream in streams.into_iter().flatten() {
        let tell = tell.clone();
        std::thread::spawn(move || pass_on(stream, &tell));
    }
    drop(tell);
    watch(&mut tried.0, &told, (mark, started), limits).map(Some)
}

/// What a script writes to the disk of the host here is gone soon. This bounds how much of
/// it there is meanwhile.
fn limit_files(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt as _;
        let limit = libc::rlimit {
            rlim_cur: LARGEST_FILE,
            rlim_max: LARGEST_FILE,
        };
        // SAFETY: setrlimit(2) may be called between fork and exec, on numbers.
        unsafe {
            command.pre_exec(move || match libc::setrlimit(libc::RLIMIT_FSIZE, &limit) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// To the end of the stream, or until nobody listens any more.
fn pass_on(stream: impl Read, tell: &SyncSender<(u64, String)>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut piece = reader.by_ref().take(LONGEST_LINE);
        match piece.read_until(b'\n', &mut line) {
            Ok(read) if read > 0 => {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches(['\r', '\n']).to_string();
                if tell.send((read as u64, text)).is_err() {
                    return;
                }
            }
            _ => return,
        }
    }
}

fn watch(
    child: &mut Child,
    told: &Receiver<(u64, String)>,
    (mark, started): (&str, &str),
    limits: Limits,
) -> Result<Ended, String> {
    const LOOK: Duration = Duration::from_millis(50);
    /// How long what it had printed when it ended may take to arrive.
    const REST: Duration = Duration::from_secs(5);

    let started = format!("{mark}{started}");
    let mut lines = VecDeque::new();
    let mut marked = VecDeque::new();
    let keep = |lines: &mut VecDeque<String>, line| {
        lines.push_back(line);
        if lines.len() > LINES {
            lines.pop_front();
        }
    };
    let mut printed = 0;
    let mut has_started = false;
    let mut deadline = Instant::now() + limits.to_start;
    let mut exited = None;
    let end = loop {
        match told.recv_timeout(LOOK) {
            Ok((bytes, line)) => {
                // A script may have printed something before it without a line break.
                if !has_started && line.ends_with(&started) {
                    has_started = true;
                    deadline = Instant::now() + limits.to_stay;
                }
                printed += bytes;
                if line.contains(mark) {
                    keep(&mut marked, line.clone());
                }
                keep(&mut lines, line);
                if printed > limits.output {
                    break End::PrintedTooMuch;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // It has closed its output, and may still run.
            Err(RecvTimeoutError::Disconnected) => match exited {
                Some(status) => break End::Exited(status),
                None => std::thread::sleep(LOOK),
            },
        }
        if exited.is_none() {
            exited = child.try_wait().map_err(|error| error.to_string())?;
            if exited.is_some() {
                deadline = Instant::now() + REST;
            }
        }
        if Instant::now() >= deadline {
            break match exited {
                Some(status) => End::Exited(status),
                None if has_started => End::Passed,
                None => End::TooLong,
            };
        }
    };
    Ok(Ended {
        end,
        lines: lines.into(),
        marked: marked.into(),
    })
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::process_manager::FenceSettings;
    use std::path::PathBuf;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A fence, and a folder with a server whose program is `program`, in shell.
    fn server(program: &str) -> Option<(Fence, Scratch)> {
        let fence = Fence::try_out(Some(FenceSettings::default()));
        if let Some(why) = fence.why_not() {
            assert!(std::env::var_os("CI").is_none(), "{why}");
            eprintln!("SKIPPED, not tested here: {why}");
            return None;
        }
        let name = format!("lerevar-trial-{}", uuid::Uuid::new_v4());
        let scratch = Scratch(std::env::temp_dir().join(name));
        let at = |path: &str| scratch.0.join(path);
        for folder in ["friday/tes3mp/server/data", "lua", "data", "profile"] {
            std::fs::create_dir_all(at(folder)).unwrap();
        }
        let cfg = "[Plugins]\nhome = ./server\n";
        std::fs::write(at("friday/tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
        std::fs::write(at("cfg"), cfg).unwrap();
        // By a process of its own, as in `tests/game_server_fence.rs`.
        let made = std::process::Command::new("sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s' "$1" > "$2" && chmod +x "$2""#,
            ])
            .args(["sh", program])
            .arg(at("friday/tes3mp/tes3mp-server"))
            .status();
        assert!(made.unwrap().success());
        Some((fence, scratch))
    }

    fn try_in(fence: &Fence, folder: &Path, limits: Limits) -> Ended {
        let own = TrialFolders {
            data: folder.join("data"),
            profile: folder.join("profile"),
            cfg: folder.join("cfg"),
        };
        let ended = try_server(
            fence,
            &folder.join("friday"),
            &folder.join("lua"),
            &own,
            ("st", "arted"),
            limits,
        );
        ended.unwrap().unwrap()
    }

    fn tried(program: &str, limits: Limits) -> Option<Ended> {
        let (fence, scratch) = server(program)?;
        Some(try_in(&fence, &scratch.0, limits))
    }

    /// Nothing else would end it: a host that is killed ends nothing itself.
    #[test]
    fn a_trial_ends_with_the_host_that_began_it() {
        const HOST: &str = "LEREVAR_TEST_HOST_OF_A_TRIAL";
        const PATIENCE: Duration = Duration::from_secs(60);
        // This test once more, in the place of the host.
        if let Some(folder) = std::env::var_os(HOST) {
            let limits = Limits {
                to_start: 2 * PATIENCE,
                ..Limits::default()
            };
            let fence = Fence::try_out(Some(FenceSettings::default()));
            try_in(&fence, Path::new(&folder), limits);
            return;
        }
        // It holds the pipe open for as long as it runs.
        let Some((_, scratch)) = server("exec 3> server/data/pipe; echo up >&3; sleep 120") else {
            return;
        };
        let pipe = scratch.0.join("data/pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let (tell, told) = sync_channel(2);
        std::thread::spawn(move || {
            let mut pipe = BufReader::new(std::fs::File::open(pipe).unwrap());
            for _ in 0..2 {
                let mut line = String::new();
                pipe.read_line(&mut line).unwrap();
                let _ = tell.send(line);
            }
        });
        let name = "process_manager::trial::tests::a_trial_ends_with_the_host_that_began_it";
        let mut host = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(HOST, &scratch.0)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let up = told.recv_timeout(PATIENCE);
        host.kill().unwrap();
        host.wait().unwrap();
        assert_eq!(up.as_deref(), Ok("up\n"));
        // The end of the pipe.
        assert_eq!(told.recv_timeout(PATIENCE).as_deref(), Ok(""));
    }

    /// Whatever it does then is ended by the limit that it is about, and none of the others.
    #[test]
    fn a_trial_ends_when_it_takes_too_much() {
        let (long, short) = (Duration::from_secs(300), Duration::from_millis(200));
        let limits = |to_start, to_stay, output| Limits {
            to_start,
            to_stay,
            output,
        };
        for (program, limits, end) in [
            ("sleep 600", limits(short, long, 1000), End::TooLong),
            (
                "echo first st; yes",
                limits(long, long, 1 << 20),
                End::PrintedTooMuch,
            ),
            (
                "echo started; yes >&2",
                limits(long, long, 1 << 20),
                End::PrintedTooMuch,
            ),
            (
                "echo started; sleep 600",
                limits(long, short, 1000),
                End::Passed,
            ),
            // It leaves something running that holds its output open.
            (
                "exec >&- 2>&-; sleep 600",
                limits(short, long, 1000),
                End::TooLong,
            ),
        ] {
            let Some(ended) = tried(program, limits) else {
                return;
            };
            assert_eq!(ended.end, end, "{program}");
            // It is kept, however much follows.
            if program.starts_with("echo") {
                assert_eq!(ended.marked.len(), 1, "{program}");
            }
        }
    }

    #[test]
    fn a_server_that_starts_and_ends_has_not_come_up() {
        let limits = Limits {
            to_start: Duration::from_secs(300),
            to_stay: Duration::from_secs(300),
            ..Limits::default()
        };
        let Some(ended) = tried("echo started; setsid sleep 600 & exit 3", limits) else {
            return;
        };
        assert!(matches!(ended.end, End::Exited(status) if status.code() == Some(3)));
        assert_eq!(ended.lines, ["started"]);
    }
}
