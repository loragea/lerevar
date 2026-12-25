//! `bwrap`: whether it works here, and the command line for it.

use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::view::{profile_of_the_build, View};
use super::{FenceSettings, Running, Tool};
use crate::instance_setup::{instance_tes3mp_dir, server_home};
use crate::process_manager::profile::PROFILE_DIR_NAME;
use crate::server_scripts::sets::{IN_TRIAL, LUA_PATH};

/// Processes and threads of one server and all that it starts. A limit from outside would
/// count everything that the user of the daemon runs, so the program sets it for itself,
/// where its user namespace begins the count anew.
///
/// Then TES3MP's own folders are made, in the fence, as scripts may have put links in
/// their place. A `tes3mp-server.cfg` there would come before the server's cfg. Only a
/// script can have written it, and it would keep whoever took over the game once in the
/// game for good, with a `home` of their own. The game looks in the first folder, and the
/// start script of official TES3MP in the second, where it goes on to a folder `server`.
///
/// This shell is the first process in there and stays until the game has ended. With it
/// goes all that a script has left running, also when no daemon is there any more to kill
/// it. The first process of `bwrap` itself would wait for the last of those.
const AROUND_THE_GAME: &str = r#"
ulimit -u 200 2>/dev/null || ulimit -p 200 || exit 125
if [ -n "$XDG_CONFIG_HOME" ]; then
    mkdir -p "$XDG_CONFIG_HOME/openmw" "$XDG_DATA_HOME/openmw" || exit 125
    for own in "$XDG_CONFIG_HOME/openmw/tes3mp-server.cfg" \
        "$HOME/.config/openmw/tes3mp-server.cfg" "$HOME/.config/openmw/server"; do
        if [ -e "$own" ] || [ -L "$own" ]; then
            echo "Lerevar: $own does not count and is renamed. The server's settings are in" \
                "tes3mp-server-default.cfg." >&2
            rm -rf "$own.unused"
            mv "$own" "$own.unused" || exit 125
        fi
    done
fi
"$@"
exit $?
"#;

/// Round a program that is no server: fewer processes, and nothing to make first.
const AROUND_A_TOOL: &str = r#"
ulimit -u 50 2>/dev/null || ulimit -p 50 || exit 125
"$@"
exit $?
"#;

const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin";

/// How long a program that does nothing may take.
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) fn try_out(settings: &FenceSettings) -> Result<(PathBuf, bool), String> {
    let bwrap = std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join("bwrap"))
        .find(|program| program.is_file())
        .ok_or(
            "bubblewrap is not installed on this host. Install the package `bubblewrap` and start \
             lerevar-host again: then server scripts can no longer reach the rest of the host.",
        )?;
    works(&bwrap, settings).map(|limits| (bwrap, limits))
}

/// Whether `bwrap` works here with everything that is asked of it, and can limit what is
/// written to memory, which it learnt with version 0.7.
fn works(bwrap: &Path, settings: &FenceSettings) -> Result<bool, String> {
    let help = run(Command::new(bwrap).arg("--help"))
        .map_err(|error| format!("{} does not run: {error}", bwrap.display()))?;
    let limits = help.said.contains("--size");
    let mut command = command(
        bwrap,
        &View::of_programs(),
        limits,
        settings,
        Path::new("/"),
        Path::new("true"),
    )?;
    let ended = run(&mut command)?;
    if ended.well {
        return Ok(limits);
    }
    Err(why_it_fails(&ended.said, |setting| {
        std::fs::read_to_string(Path::new("/proc/sys").join(setting))
            .ok()
            .map(|value| value.trim().to_string())
    }))
}

/// What the owner of the host can do about a `bwrap` that ended with `said`. `kernel` reads
/// a setting of the kernel.
fn why_it_fails(said: &str, kernel: impl Fn(&str) -> Option<String>) -> String {
    let set_to = |setting: &str, value: &str| kernel(setting).as_deref() == Some(value);
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    let last = last.unwrap_or("it said nothing").trim();
    let what_to_do = if set_to("kernel/apparmor_restrict_unprivileged_userns", "1") {
        "Ubuntu keeps programs from making namespaces unless they have an AppArmor profile. \
         Install the package `apparmor-profiles`, copy \
         /usr/share/apparmor/extra-profiles/bwrap-userns-restrict to /etc/apparmor.d/, run \
         `systemctl reload apparmor`"
    } else if set_to("kernel/unprivileged_userns_clone", "0") {
        "This system keeps users from making namespaces. Set kernel.unprivileged_userns_clone=1 \
         in a file in /etc/sysctl.d/, run `sysctl --system`"
    } else if set_to("user/max_user_namespaces", "0") {
        "This system keeps users from making namespaces. Set user.max_user_namespaces=1000 in a \
         file in /etc/sysctl.d/, run `sysctl --system`"
    } else {
        "Something keeps the daemon from making namespaces: the settings of the container it runs \
         in, the kernel, or its unit with a RestrictNamespaces=, RestrictSUIDSGID= or \
         SystemCallFilter=. Allow it"
    };
    format!(
        "bubblewrap cannot make a fence on this host ({last}). {what_to_do}, and start lerevar-host \
         again."
    )
}

pub(super) fn around(
    bwrap: &Path,
    limits: bool,
    settings: &FenceSettings,
    running: &Running,
) -> Result<Command, String> {
    let Running {
        instance_root,
        exe,
        scripts,
        trial,
    } = *running;
    // TES3MP's own folders in it are made in the fence.
    let profile = instance_root.join(PROFILE_DIR_NAME);
    std::fs::create_dir_all(&profile)
        .map_err(|error| format!("Cannot make {}: {error}", profile.display()))?;
    if let Some(of_the_build) = profile_of_the_build(exe) {
        // The start script would, and cannot in the fence.
        std::fs::create_dir_all(&of_the_build)
            .map_err(|error| format!("Cannot make {}: {error}", of_the_build.display()))?;
        let cfg = of_the_build.join("config/openmw/tes3mp-server.cfg");
        if cfg.exists() {
            log::warn!(
                "{} does not count in the fence. The server's settings are in \
                 tes3mp-server-default.cfg.",
                cfg.display()
            );
        }
    }
    let mut view = View::of_server(instance_root, exe, settings)?;
    if let Some(scripts) = scripts {
        view.show_scripts(scripts)?;
    }
    if let Some(own) = trial {
        view.is_for_a_trial(instance_root, exe, own)?;
    }
    let folder = exe.parent().unwrap_or(Path::new("/"));
    let folder = std::path::absolute(folder).map_err(|error| error.to_string())?;
    let exe = std::path::absolute(exe).map_err(|error| error.to_string())?;
    let mut command = command(bwrap, &view, limits, settings, &folder, &exe)?;
    if scripts.is_some() {
        command.env("LUA_PATH", LUA_PATH);
        if trial.is_some() {
            command.env(IN_TRIAL, "1");
        }
    }
    Ok(command)
}

/// `program` in the fence, in `folder`. The caller says where its input and output go, and
/// what it finds in its environment besides.
fn command(
    bwrap: &Path,
    view: &View,
    limits: bool,
    settings: &FenceSettings,
    folder: &Path,
    program: &Path,
) -> Result<Command, String> {
    let shell = Shell {
        script: AROUND_THE_GAME,
        // Not --die-with-parent: that is about the thread that starts it, and those of the
        // daemon come and go.
        options: &[],
        tcp: settings.tcp,
    };
    shell_around(&shell, bwrap, view, limits, folder, program)
}

/// See [`super::Fence::around_a_tool`].
pub(super) fn around_a_tool(
    bwrap: &Path,
    limits: bool,
    program: &Path,
    tool: &Tool,
) -> Result<Command, String> {
    let shell = Shell {
        script: AROUND_A_TOOL,
        // The thread that starts it also waits for it.
        options: match tool.network {
            true => &["--die-with-parent"],
            false => &["--die-with-parent", "--unshare-net"],
        },
        tcp: tool.network,
    };
    let view = View::of_a_tool(tool)?;
    shell_around(&shell, bwrap, &view, limits, tool.folder, program)
}

/// The first process in a fence, and what kind of fence that is.
struct Shell {
    script: &'static str,
    /// For `bwrap`, beside those that every fence has.
    options: &'static [&'static str],
    tcp: bool,
}

fn shell_around(
    shell: &Shell,
    bwrap: &Path,
    view: &View,
    limits: bool,
    folder: &Path,
    program: &Path,
) -> Result<Command, String> {
    // It fits into the pipe, so nobody has to read while this writes.
    let (filter, mut to_filter) =
        std::io::pipe().map_err(|error| format!("Cannot make a pipe: {error}"))?;
    to_filter
        .write_all(&filter_program(shell.tcp)?)
        .map_err(|error| format!("Cannot write the filter: {error}"))?;
    drop(to_filter);

    let mut command = Command::new(bwrap);
    command
        .args(["--unshare-user", "--unshare-pid", "--unshare-ipc"])
        .args(["--unshare-uts", "--unshare-cgroup-try", "--as-pid-1"])
        .args(shell.options)
        // For a daemon that runs as root.
        .args(["--cap-drop", "ALL"])
        .args(view.arguments(limits))
        .arg("--chdir")
        .arg(folder)
        .args(["--seccomp", &filter.as_raw_fd().to_string()])
        .args(["--", "/bin/sh", "-c", shell.script, "fence"])
        .arg(program)
        .env_clear()
        .env("PATH", PATH);
    if let Some(zone) = std::env::var_os("TZ") {
        command.env("TZ", zone);
    }
    // SAFETY: only calls that are allowed between fork and exec, on numbers.
    unsafe {
        command.pre_exec(move || {
            // A session of its own, so that there is no terminal to type into. It leads its
            // process group as well, which is what is killed in the end.
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // The one descriptor that `bwrap` gets, besides input and output. Whoever
            // started the daemon may have left it others, and it hands on what it gets.
            close_the_rest_on_exec();
            if libc::fcntl(filter.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // The kernel hands the memory of a program that crashes to one that often runs
            // as root and outside. One byte is how it is told not to; 0 would not do. But
            // whoever starts the daemon may have set 0 for good, as sudo does.
            let mut core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_CORE, &mut core) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            core.rlim_max = core.rlim_max.min(1);
            core.rlim_cur = core.rlim_max;
            if libc::setrlimit(libc::RLIMIT_CORE, &core) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(command)
}

/// Everything but input and output. Called between fork and exec.
fn close_the_rest_on_exec() {
    // By number, as glibc has had a function for it only since 2.34.
    // SAFETY: only system calls on numbers. One that is not open gives an error.
    unsafe {
        let flag = libc::CLOSE_RANGE_CLOEXEC;
        if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, flag) == 0 {
            return;
        }
        // Before Linux 5.11. What a daemon was started with has the lowest numbers.
        for file in 3..1024 {
            libc::fcntl(file, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn filter_program(tcp: bool) -> Result<Vec<u8>, String> {
    Ok(super::filter::program(tcp))
}

#[cfg(not(target_arch = "x86_64"))]
fn filter_program(_tcp: bool) -> Result<Vec<u8>, String> {
    Err(format!(
        "There is a fence round game servers on x86-64 processors only, and this host has {}.",
        std::env::consts::ARCH
    ))
}

pub(super) fn dead_links(
    settings: &FenceSettings,
    instance_root: &Path,
) -> Result<Vec<PathBuf>, String> {
    let tes3mp = instance_tes3mp_dir(instance_root);
    let Ok(exe) = crate::process_manager::find_tes3mp_server_exe(&tes3mp) else {
        return Ok(Vec::new());
    };
    let view = View::of_server(instance_root, &exe, settings)?;
    let mut folders = vec![tes3mp];
    folders.extend(exe.parent().map(Path::to_path_buf));
    folders.extend(server_home(&folders[0]));
    let mut dead: Vec<_> = folders
        .iter()
        .flat_map(|folder| view.dead_links(folder))
        .collect();
    dead.sort();
    dead.dedup();
    Ok(dead)
}

struct Ended {
    well: bool,
    said: String,
}

/// Runs a command that is not to take long, and kills it if it does.
fn run(command: &mut Command) -> Result<Ended, String> {
    run_for(command, PATIENCE)
}

fn run_for(command: &mut Command, patience: Duration) -> Result<Ended, String> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = child.map_err(|error| error.to_string())?;
    let begun = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if begun.elapsed() < patience => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) | Err(_) => break None,
        }
    };
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("it did not end within {patience:?}"));
    };
    let mut said = String::new();
    for output in [
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn std::io::Read>),
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn std::io::Read>),
    ] {
        // Its help is shorter than a pipe is wide, so it never waited for this.
        let _ = output.map(|output| output.take(64 * 1024).read_to_string(&mut said));
    }
    Ok(Ended {
        well: status.success(),
        said,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each kind of host says when `bwrap` fails, and what helps there.
    #[test]
    fn a_fence_that_cannot_be_had_names_the_remedy() {
        let refused = "bwrap: setting up uid map: Permission denied\n";
        let no_more = "bwrap: No permissions to create a new namespace\n";
        for (said, setting, value, remedy) in [
            (
                refused,
                "kernel/apparmor_restrict_unprivileged_userns",
                "1",
                "`apparmor-profiles`",
            ),
            (
                no_more,
                "kernel/unprivileged_userns_clone",
                "0",
                "kernel.unprivileged_userns_clone=1",
            ),
            (
                no_more,
                "user/max_user_namespaces",
                "0",
                "user.max_user_namespaces=",
            ),
            (no_more, "none", "", "container"),
            (no_more, "none", "", "RestrictSUIDSGID="),
        ] {
            let why = why_it_fails(said, |asked| (asked == setting).then(|| value.to_string()));
            assert!(why.contains(remedy) && why.contains(said.trim()), "{why}");
        }
    }

    /// The game may outlive its daemon, and then nobody kills what a script started.
    #[test]
    fn nothing_that_a_program_leaves_running_outlives_it() {
        let settings = FenceSettings::default();
        let (bwrap, limits) = match try_out(&settings) {
            Ok(found) => found,
            Err(why) => {
                assert!(std::env::var_os("CI").is_none(), "{why}");
                // Past the harness, which keeps to itself what a test prints that goes well.
                let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
                return;
            }
        };
        let view = View::of_programs();
        let root = Path::new("/");
        let mut command = command(&bwrap, &view, limits, &settings, root, Path::new("sh")).unwrap();
        let ended = command
            .args([
                "-c",
                "setsid sh -c 'sleep 5; echo lives on' & echo up; exit 3",
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&ended.stdout), "up\n");
        assert_eq!(ended.status.code(), Some(3));
    }

    /// `sudo -u lerevar lerevar-host --check` is how an owner looks whether there is a fence.
    #[test]
    fn a_fence_can_be_had_where_no_core_dumps_are_allowed() {
        let mut this = Command::new("sh");
        this.args(["-c", "ulimit -c 0 && exec \"$@\"", "sh"])
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture"])
            .arg("process_manager::fence::bwrap::tests::try_it_out");
        let ended = run_for(&mut this, Duration::from_secs(60)).unwrap();
        assert!(ended.said.contains("1 passed"), "{}", ended.said);
    }

    #[test]
    #[ignore = "run by the test above, with a limit that a process cannot take back"]
    fn try_it_out() {
        if let Err(why) = try_out(&FenceSettings::default()) {
            // Where there is none without the limit either, nothing is tested.
            assert!(std::env::var_os("CI").is_none(), "{why}");
            assert!(!why.contains("os error"), "{why}");
        }
    }

    /// A daemon that waited for ever would not host either.
    #[test]
    fn a_program_that_never_ends_is_given_up() {
        let mut command = Command::new("sleep");
        let ended = run_for(command.arg("300"), Duration::from_millis(50));
        assert!(ended.is_err_and(|why| why.contains("did not end")));
    }
}
