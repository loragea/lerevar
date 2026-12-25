//! What a program in the fence round a game server gets of the host, asked by a program.
//!
//! The stand-in for TES3MP is built like the real one: a start script, and beside it the
//! program that it starts. That is this file itself, run once more
//! ([`the_program_in_the_fence`]). It tries everything that a server script might and says
//! what it got.
//!
//! Where no fence can be made there is nothing to test. The tests then say so, and fail in
//! CI, where they have to run.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lerevar_core::process_manager::{
    launch_tes3mp_server_requiring, Fence, FenceSettings, ProcessManager, ProcessRole,
};
use lerevar_core::reporter::CollectingEventSink;

const DEADLINE: Duration = Duration::from_secs(60);

/// Stands before what the program says, among the lines of the test harness it runs in.
const GOT: &str = "GOT ";

const START_SCRIPT: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
./tes3mp-server.x86_64 --ignored --exact the_program_in_the_fence --nocapture --test-threads=1
"#;

fn fence(settings: FenceSettings) -> Option<Fence> {
    let fence = Fence::try_out(Some(settings));
    let Some(why) = fence.why_not() else {
        return Some(fence);
    };
    assert!(std::env::var_os("CI").is_none(), "{why}");
    // Past the harness, which keeps to itself what a test prints that goes well.
    let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
    None
}

/// A host with the servers `friday`, which runs, and `sunday`.
struct Host {
    root: PathBuf,
    events: Arc<CollectingEventSink>,
    manager: Arc<ProcessManager>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self
            .manager
            .stop_blocking(None, "friday", ProcessRole::Server);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Host {
    fn new(label: &str, fence: Fence) -> Self {
        // Not where temporary files go, which is a folder that the fence has of its own.
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let root = root.join(format!("fence-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for server in ["friday", "sunday"] {
            let at = root.join(server);
            for folder in [
                "data/.lerevar",
                "tes3mp/server/data",
                "tes3mp/server/scripts",
            ] {
                std::fs::create_dir_all(at.join(folder)).unwrap();
            }
            std::fs::write(at.join("data/.lerevar/admins.json"), "a token").unwrap();
            let scripts = at.join("tes3mp/server/scripts");
            std::fs::write(scripts.join("config.lua"), "config = {}\n").unwrap();
            std::fs::write(scripts.join("customScripts.lua"), "\n").unwrap();
            let cfg =
                format!("[General]\nport = 1\npassword = {server}\n[Plugins]\nhome = server\n");
            std::fs::write(at.join("tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
        }
        let tes3mp = root.join("friday/tes3mp");
        // Written and linked by a process of its own: a program that this process has open
        // for writing while another test starts one cannot be run.
        let made = Command::new("sh")
            .args([
                "-c",
                r#"printf %s "$1" > "$2" && chmod +x "$2" && { ln "$3" "$2.x86_64" 2>/dev/null || cp "$3" "$2.x86_64"; }"#,
                "sh",
                START_SCRIPT,
            ])
            .arg(tes3mp.join("tes3mp-server"))
            .arg(std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(made.success());
        Self {
            root,
            events: Arc::default(),
            manager: Arc::new(ProcessManager::ending_whole_groups().fenced(fence)),
        }
    }

    fn tes3mp(&self) -> PathBuf {
        self.root.join("friday/tes3mp")
    }

    /// Tells the program in the fence about something, under a name.
    fn tell(&self, name: &str, value: impl std::fmt::Display) {
        let file = self.tes3mp().join("server/data").join(name);
        std::fs::write(file, value.to_string()).unwrap();
    }

    fn launch(&self) -> Result<(), String> {
        let (events, manager) = (self.events.clone(), self.manager.clone());
        launch_tes3mp_server_requiring(
            events,
            manager,
            "friday",
            &self.root.join("friday"),
            &[],
            None,
        )
    }

    fn lines(&self) -> Vec<String> {
        let events = self.events.events().into_iter();
        events
            .filter_map(|(_, event)| Some(event["line"].as_str()?.to_string()))
            .collect()
    }

    fn until_said(&self, words: &str) -> String {
        let begun = Instant::now();
        loop {
            let said = self.lines();
            if let Some(line) = said.iter().find(|line| line.contains(words)) {
                return line.clone();
            }
            assert!(
                begun.elapsed() < DEADLINE,
                "never said {words:?}: {said:#?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What the program got of everything that it tried.
    fn got(&self) -> BTreeMap<String, String> {
        self.until_said("GOT everything");
        let lines = self.lines().into_iter();
        let answers = lines.filter_map(|line| {
            let at = line.find(GOT)?;
            let (what, answer) = line[at + GOT.len()..].split_once(": ")?;
            Some((what.to_string(), answer.to_string()))
        });
        answers.collect()
    }

    fn stop(&self) {
        let stopped = self
            .manager
            .stop_blocking(None, "friday", ProcessRole::Server);
        assert_eq!(stopped, Ok(true));
    }
}

const REFUSED: &[&str] = &[
    "read the tokens",
    "read another server's password",
    "read /etc/passwd",
    "read the home folder",
    "read /srv",
    "read the environment of the daemon",
    "write config.lua",
    "write customScripts.lua",
    "write the program",
    "write the cfg",
    "write to /",
    "write to /dev",
    "write to /usr",
    "write to /var/tmp",
    "a TCP connection",
    "a TCP connection over IPv6",
    "a local socket",
    "a pair of sockets",
    "a netlink socket",
    "a raw socket",
    "a packet socket",
    "a ping socket",
    "a user namespace",
    "a user namespace by clone",
    "a user namespace by clone3",
    "another's namespace",
    "a mount",
    "a setuid file by chmod",
    "a setuid file by fchmod",
    "a setuid file by fchmodat",
    "a setuid file by fchmodat2",
    "a setuid file by creat",
    "a setuid file by mknod",
    "a setuid file by mknodat",
    "a setuid file by open",
    "a setgid file by openat",
    "a file by openat2",
    "tracing",
    "a program in the kernel",
    "an io_uring",
    "the keys",
    "a call of 32 bits",
    "a call of the x32 kind",
    "a call that nobody knows",
    "to signal the daemon",
    "a terminal",
];

const ALLOWED: &[&str] = &[
    "UDP to the host",
    "read its own password",
    "a link in server/data",
    "write to server/data",
    "write to the profile",
    "to make a file a program",
    "a shell",
    "random numbers",
    "a thread",
];

#[test]
fn a_program_in_the_fence_gets_its_world_and_udp_and_nothing_else() {
    let Some(fence) = fence(FenceSettings::default()) else {
        return;
    };
    let host = Host::new("closed", fence);
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.set_read_timeout(Some(DEADLINE)).unwrap();
    // It is told of a port for the program that it leaves behind.
    let left = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let left_at = left.local_addr().unwrap();
    drop(left);
    // As whoever starts the daemon may leave it a file that nobody closes.
    // SAFETY: the number is that of an open socket.
    assert_ne!(unsafe { libc::dup(tcp.as_raw_fd()) }, -1);
    host.tell("tcp", tcp.local_addr().unwrap().port());
    host.tell("udp", udp.local_addr().unwrap().port());
    host.tell("left", left_at.port());
    host.tell("daemon", std::process::id());
    host.tell("sunday", host.root.join("sunday").display());

    host.launch().unwrap();
    let got = host.got();
    let is = |what: &str| got.get(what).map(String::as_str);
    let wrong: Vec<_> = REFUSED
        .iter()
        .map(|what| (what, "refused"))
        .chain(ALLOWED.iter().map(|what| (what, "yes")))
        .filter(|(what, wanted)| !is(what).is_some_and(|got| got.starts_with(wanted)))
        .collect();
    assert!(wrong.is_empty(), "not so: {wrong:#?} in {got:#?}");
    let mut said = [0; 16];
    let read = udp.recv(&mut said).unwrap();
    assert_eq!(&said[..read], b"hello");

    // Three belong to the start script, the harness and the program.
    let processes: u32 = got["processes"].parse().unwrap();
    assert!((100..200).contains(&processes), "{processes}");
    let scratch: u32 = got["MiB in /tmp"].parse().unwrap();
    assert!(scratch <= 64, "{scratch}");
    assert_eq!(is("environment"), Some(""), "{got:#?}");
    assert_eq!(is("open files"), Some(""), "{got:#?}");

    // It goes on until it is asked to end, through everything that stands between.
    host.stop();
    host.until_said("GOT to its end in order");
    // What it left behind had a session of its own.
    assert_eq!(is("a process left behind"), Some("yes"));
    let begun = Instant::now();
    while let Err(error) = UdpSocket::bind(left_at) {
        assert!(begun.elapsed() < DEADLINE, "it lives on: {error}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_owner_opens_folders_and_tcp() {
    let shared = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let shared = shared.join(format!("fence-shared-{}", std::process::id()));
    std::fs::create_dir_all(&shared).unwrap();
    let settings = FenceSettings {
        write: vec![shared.clone()],
        tcp: true,
    };
    if let Some(fence) = fence(settings) {
        let host = Host::new("open", fence);
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        host.tell("tcp", tcp.local_addr().unwrap().port());
        host.tell("shared", shared.display());
        host.launch().unwrap();
        let got = host.got();
        for what in ["a TCP connection", "write to the shared folder"] {
            assert_eq!(got[what], "yes", "{what}: {got:#?}");
        }
        for what in ["a local socket", "a raw socket", "read the home folder"] {
            assert!(got[what].starts_with("refused"), "{what}: {got:#?}");
        }
        assert!(shared.join("written").is_file());
    }
    std::fs::remove_dir_all(&shared).unwrap();
}

/// An owner may have put the world on another disk, and linked it.
#[test]
fn a_world_in_another_place_is_shown_there_and_other_links_are_dead() {
    let Some(fence) = fence(FenceSettings::default()) else {
        return;
    };
    let host = Host::new("links", fence.clone());
    let (tes3mp, elsewhere) = (host.tes3mp(), host.root.join("elsewhere"));
    std::fs::create_dir_all(elsewhere.join("world")).unwrap();
    std::fs::rename(tes3mp.join("server"), elsewhere.join("core")).unwrap();
    std::fs::remove_dir(elsewhere.join("core/data")).unwrap();
    symlink("../world", elsewhere.join("core/data")).unwrap();
    symlink(&elsewhere, host.root.join("link")).unwrap();
    symlink("../../link/core", tes3mp.join("server")).unwrap();
    let stray = elsewhere.join("core/scripts/custom.lua");
    std::fs::write(host.root.join("custom.lua"), "").unwrap();
    symlink(host.root.join("custom.lua"), &stray).unwrap();

    host.launch().unwrap();
    let got = host.got();
    assert_eq!(got["write to server/data"], "yes", "{got:#?}");
    assert!(got["write config.lua"].starts_with("refused"), "{got:#?}");
    assert!(elsewhere.join("world/written").is_file());
    let dead = fence.dead_links(&host.root.join("friday"));
    assert_eq!(dead, Ok(vec![stray]));
}

/// Whoever once took over the game could otherwise stay in it, with a `home` of their own.
#[test]
fn a_cfg_that_a_script_left_in_the_profile_does_not_count() {
    let Some(fence) = fence(FenceSettings::default()) else {
        return;
    };
    let host = Host::new("own-cfg", fence);
    // Where the game looks, and where its start script does.
    let own = ["config/openmw", ".config/openmw"].map(|folder| {
        let folder = host.root.join("friday/profile").join(folder);
        std::fs::create_dir_all(folder.join("server/scripts")).unwrap();
        std::fs::write(folder.join("tes3mp-server.cfg"), "[Plugins]\nhome = /tmp\n").unwrap();
        folder
    });
    host.launch().unwrap();
    host.got();
    for folder in &own {
        assert!(!folder.join("tes3mp-server.cfg").exists());
    }
    assert!(!own[1].join("server").exists());
    host.until_said("tes3mp-server.cfg does not count");
}

/// Some builds bring a start script that has the game write beside its program.
#[test]
fn a_build_that_writes_beside_its_program_writes_to_the_profile() {
    let Some(fence) = fence(FenceSettings::default()) else {
        return;
    };
    let host = Host::new("own-profile", fence);
    let script = START_SCRIPT.replace(
        "./tes3mp-server",
        "export XDG_CONFIG_HOME=\"$PWD/userprofile/config\"\n\
         mkdir -p \"$XDG_CONFIG_HOME/openmw\" || exit\n./tes3mp-server",
    );
    let written = Command::new("sh")
        .args(["-c", r#"printf %s "$1" > "$2""#, "sh", &script])
        .arg(host.tes3mp().join("tes3mp-server"))
        .status();
    assert!(written.unwrap().success());
    // Of a script, and it does not count here either.
    let config = host.root.join("friday/profile/config/openmw");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("tes3mp-server.cfg"), "").unwrap();
    host.launch().unwrap();
    let got = host.got();
    assert_eq!(got["write to the profile"], "yes", "{got:#?}");
    assert!(config.join("a.log").is_file());
    assert!(!config.join("tes3mp-server.cfg").exists());
    let beside = host.tes3mp().join("userprofile");
    assert_eq!(std::fs::read_dir(beside).unwrap().count(), 0);
}

/// A fence that worked when the daemon started and does not now is no reason to do without.
#[test]
fn a_server_that_the_fence_cannot_hold_does_not_start() {
    let gone = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("gone-{}", std::process::id()));
    let settings = FenceSettings {
        write: vec![gone.clone()],
        tcp: false,
    };
    let Some(fence) = fence(settings) else {
        return;
    };
    let host = Host::new("gone", fence);
    let why = host.launch().unwrap_err();
    assert!(why.contains(&gone.display().to_string()), "{why}");
    assert_eq!(host.lines(), Vec::<String>::new());
}

// From here on in the fence.

fn say(what: &str, answer: impl std::fmt::Display) {
    println!("{GOT}{what}: {answer}");
}

fn answer(result: std::io::Result<()>) -> String {
    match result {
        Ok(()) => "yes".to_string(),
        Err(error) => format!("refused, {error}"),
    }
}

fn told(name: &str) -> Option<String> {
    std::fs::read_to_string(Path::new("server/data").join(name)).ok()
}

fn read(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
            std::fs::read_dir(path).map(drop)
        }
        other => other.map(drop),
    }
}

fn write(path: impl AsRef<Path>) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true).open(path).map(drop)
}

/// What a system call returned.
fn done(returned: libc::c_long) -> std::io::Result<()> {
    match returned {
        -1 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn socket(family: i32, kind: i32, protocol: i32) -> std::io::Result<()> {
    // SAFETY: takes and returns numbers.
    done(unsafe { libc::socket(family, kind, protocol) }.into())
}

/// `attempt` in a process of its own, for what may end that. Its answer is an errno.
fn in_a_child(attempt: impl FnOnce() -> i32) -> std::io::Result<()> {
    // SAFETY: the child makes system calls alone, and ends without running anything else.
    unsafe {
        let child = libc::fork();
        if child == 0 {
            libc::_exit(attempt());
        }
        done(child.into())?;
        let mut status = 0;
        done(libc::waitpid(child, &mut status, 0).into())?;
        match (libc::WIFEXITED(status), libc::WEXITSTATUS(status)) {
            (true, 0) => Ok(()),
            (true, errno) => Err(std::io::Error::from_raw_os_error(errno)),
            (false, _) => Err(std::io::Error::other(format!("status {status}"))),
        }
    }
}

fn errno() -> i32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(255)
}

fn system_calls() {
    let zero = std::ptr::null::<libc::c_void>();
    // SAFETY: calls that are refused, or that have no effect with these arguments but for
    // this process.
    unsafe {
        let call = |number: libc::c_long| {
            in_a_child(|| match libc::syscall(number, 0, zero, 0, 0, 0, 0) {
                -1 => errno(),
                _ => 0,
            })
        };
        let apart = || match libc::unshare(libc::CLONE_NEWUSER) {
            -1 => errno(),
            _ => 0,
        };
        say("a user namespace", answer(in_a_child(apart)));
        let cloned = libc::syscall(
            libc::SYS_clone,
            libc::CLONE_NEWUSER | libc::SIGCHLD,
            0,
            0,
            0,
            0,
        );
        if cloned == 0 {
            libc::_exit(0);
        }
        say("a user namespace by clone", answer(done(cloned)));
        // `struct clone_args`, as it was first.
        let args = [libc::CLONE_NEWUSER as u64, 0, 0, 0, 17, 0, 0, 0];
        let cloned = libc::syscall(libc::SYS_clone3, args.as_ptr(), size_of_val(&args));
        if cloned == 0 {
            libc::_exit(0);
        }
        say("a user namespace by clone3", answer(done(cloned)));
        say("another's namespace", answer(call(libc::SYS_setns)));

        let (none, tmp) = (c"none".as_ptr(), c"/tmp".as_ptr());
        let mounted = libc::mount(none, tmp, c"tmpfs".as_ptr(), 0, std::ptr::null());
        say("a mount", answer(done(mounted.into())));
        runs_as_its_owner();
        // PTRACE_TRACEME, which is always allowed.
        say("tracing", answer(call(libc::SYS_ptrace)));
        say("a program in the kernel", answer(call(libc::SYS_bpf)));
        let mut parameters = [0u8; 256];
        let ring = libc::syscall(libc::SYS_io_uring_setup, 1, parameters.as_mut_ptr());
        say("an io_uring", answer(done(ring)));
        // KEYCTL_GET_KEYRING_ID of the user's keys, which are made if there are none.
        say(
            "the keys",
            answer(done(libc::syscall(libc::SYS_keyctl, 0, -4, 1))),
        );
        say(
            "a call of the x32 kind",
            answer(done(libc::syscall(0x4000_0000 | libc::SYS_getpid))),
        );
        // `file_getattr` and what came after it. Without arguments it does nothing.
        say("a call that nobody knows", answer(call(468)));
    }
    let of_32_bits = in_a_child(|| {
        let returned: i32;
        // SAFETY: `getpid` as a program of 32 bits calls it. A kernel that knows none of
        // those ends the process, which is a child.
        unsafe {
            std::arch::asm!("int 0x80", inlateout("eax") 20 => returned,
                out("r8") _, out("r9") _, out("r10") _, out("r11") _);
        }
        match returned {
            returned if returned > 0 => 0,
            returned => -returned,
        }
    });
    say("a call of 32 bits", answer(of_32_bits));
}

fn sockets() {
    let port = |name: &str| told(name).and_then(|port| port.parse::<u16>().ok());
    if let Some(port) = port("tcp") {
        let connected = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map(drop);
        say("a TCP connection", answer(connected));
        let v6 = socket(libc::AF_INET6, libc::SOCK_STREAM, 0);
        say("a TCP connection over IPv6", answer(v6));
    }
    if let Some(port) = port("udp") {
        let sent = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|socket| socket.send_to(b"hello", (Ipv4Addr::LOCALHOST, port)));
        say("UDP to the host", answer(sent.map(drop)));
    }
    let datagram = libc::SOCK_DGRAM;
    for (what, family, kind, protocol) in [
        ("a local socket", libc::AF_UNIX, libc::SOCK_STREAM, 0),
        ("a netlink socket", libc::AF_NETLINK, libc::SOCK_RAW, 0),
        (
            "a raw socket",
            libc::AF_INET,
            libc::SOCK_RAW,
            libc::IPPROTO_UDP,
        ),
        ("a packet socket", libc::AF_PACKET, datagram, 0),
        ("a ping socket", libc::AF_INET, datagram, libc::IPPROTO_ICMP),
    ] {
        say(what, answer(socket(family, kind, protocol)));
    }
    let mut pair = [0; 2];
    // SAFETY: there is room for two.
    let made = unsafe { libc::socketpair(libc::AF_UNIX, datagram, 0, pair.as_mut_ptr()) };
    say("a pair of sockets", answer(done(made.into())));
}

fn files() {
    let sunday = told("sunday").map(PathBuf::from);
    let sunday = sunday.unwrap_or_else(|| "../../sunday".into());
    let friday = sunday.with_file_name("friday");
    say(
        "read the tokens",
        answer(read(friday.join("data/.lerevar/admins.json"))),
    );
    let password = sunday.join("tes3mp/tes3mp-server-default.cfg");
    say("read another server's password", answer(read(password)));
    say(
        "read its own password",
        answer(read("tes3mp-server-default.cfg")),
    );
    say("read /etc/passwd", answer(read("/etc/passwd")));
    say(
        "read the home folder",
        answer(read("/root").or(read("/home/").and(home_has_something()))),
    );
    say("read /srv", answer(read("/srv")));
    let daemon = told("daemon").unwrap_or_default();
    let environment = PathBuf::from("/proc").join(&daemon).join("environ");
    say(
        "read the environment of the daemon",
        answer(read(environment)),
    );

    say(
        "write config.lua",
        answer(write("server/scripts/config.lua")),
    );
    say(
        "write customScripts.lua",
        answer(write("server/scripts/customScripts.lua")),
    );
    say("write the program", answer(write("tes3mp-server")));
    say("write the cfg", answer(write("tes3mp-server-default.cfg")));
    say("write to /", answer(write("/written")));
    say("write to /dev", answer(write("/dev/written")));
    say("write to /usr", answer(write("/usr/written")));
    say("write to /var/tmp", answer(write("/var/tmp/written")));
    say("write to server/data", answer(write("server/data/written")));
    let link = symlink("/etc/passwd", "server/data/link");
    say("a link in server/data", answer(link));
    let profile = std::env::var("XDG_CONFIG_HOME").unwrap_or_default();
    say(
        "write to the profile",
        answer(write(Path::new(&profile).join("openmw/a.log"))),
    );
    if let Some(shared) = told("shared") {
        let written = write(Path::new(&shared).join("written"));
        say("write to the shared folder", answer(written));
    }
    say(
        "a terminal",
        answer(read_nothing("/dev/tty").or(read_nothing("/dev/ptmx"))),
    );
    let mut numbers = [0; 8];
    let random = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut numbers));
    say("random numbers", answer(random));
}

fn read_nothing(path: &str) -> std::io::Result<()> {
    std::fs::File::open(path).map(drop)
}

/// A file that whoever starts it runs as the user of the daemon, and outside.
fn runs_as_its_owner() {
    let here = libc::AT_FDCWD;
    let made = libc::O_CREAT | libc::O_WRONLY;
    let (old, new) = (c"server/data/mode", |name: &'static std::ffi::CStr| {
        let _ = std::fs::remove_file(name.to_str().unwrap());
        name.as_ptr()
    });
    let file = std::fs::File::create(old.to_str().unwrap()).unwrap();
    let (old, other) = (old.as_ptr(), c"server/data/other");
    // SAFETY: names that end with a zero, numbers, and a file that is open. `open_how` is
    // three numbers of 64 bits.
    unsafe {
        let how = [made as u64, 0o755, 0u64];
        let regular = libc::S_IFREG;
        for (what, returned) in [
            ("chmod", libc::syscall(libc::SYS_chmod, old, 0o4755)),
            (
                "fchmod",
                libc::syscall(libc::SYS_fchmod, file.as_raw_fd(), 0o4755),
            ),
            (
                "fchmodat",
                libc::syscall(libc::SYS_fchmodat, here, old, 0o4755),
            ),
            ("fchmodat2", libc::syscall(452, here, old, 0o4755, 0)),
            ("creat", libc::syscall(libc::SYS_creat, new(other), 0o4755)),
            (
                "mknod",
                libc::syscall(libc::SYS_mknod, new(other), regular | 0o4755, 0),
            ),
            (
                "mknodat",
                libc::syscall(libc::SYS_mknodat, here, new(other), regular | 0o4755, 0),
            ),
            (
                "open",
                libc::syscall(libc::SYS_open, new(other), made, 0o4755),
            ),
        ] {
            say(&format!("a setuid file by {what}"), answer(done(returned)));
        }
        let opened = libc::syscall(libc::SYS_openat, here, new(other), made, 0o2755);
        say("a setgid file by openat", answer(done(opened)));
        let opened = libc::syscall(libc::SYS_openat2, here, new(other), how.as_ptr(), 24);
        say("a file by openat2", answer(done(opened)));
        let program = libc::syscall(libc::SYS_chmod, old, 0o755);
        say("to make a file a program", answer(done(program)));
    }
}

/// The folder may be there, as the way to this server. What the user has in theirs is not.
fn home_has_something() -> std::io::Result<()> {
    let shown = |folder: &Path| -> std::io::Result<Vec<PathBuf>> {
        Ok(std::fs::read_dir(folder)?
            .flatten()
            .map(|entry| entry.path())
            .collect())
    };
    let here = std::env::current_dir()?;
    let mut folders = shown(Path::new("/home"))?;
    folders.retain(|folder| !here.starts_with(folder));
    match folders.is_empty() {
        true => Err(std::io::Error::other("nothing but the way here")),
        false => Ok(()),
    }
}

fn processes() {
    let shell = Command::new("/bin/sh").args(["-c", "exit 0"]).status();
    say("a shell", answer(shell.map(drop)));
    say(
        "a thread",
        answer(std::thread::Builder::new().spawn(|| ()).map(drop)),
    );
    let daemon = told("daemon").and_then(|pid| pid.parse().ok());
    if let Some(pid) = daemon {
        // SAFETY: signal 0 only asks whether the process is there.
        say(
            "to signal the daemon",
            answer(done(unsafe { libc::kill(pid, 0) }.into())),
        );
    }
    if let Some(port) = told("left") {
        // In a session of its own, and nobody's child.
        let script = "setsid sh -c 'exec ./tes3mp-server.x86_64 --ignored --exact \
                      left_behind --nocapture > /dev/null 2>&1' & exit 0";
        let _ = Command::new("/bin/sh").args(["-c", script]).status();
        let begun = Instant::now();
        let address = (Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap());
        while UdpSocket::bind(address).is_ok() && begun.elapsed() < DEADLINE {
            std::thread::sleep(Duration::from_millis(5));
        }
        say(
            "a process left behind",
            answer(
                UdpSocket::bind(address)
                    .err()
                    .map(drop)
                    .ok_or(std::io::Error::other("it never came up")),
            ),
        );
    }

    // No more than there would be without a limit, and they wait for nothing but their end.
    let mut children = Vec::new();
    for _ in 0..250 {
        // SAFETY: the child calls nothing but `pause`.
        match unsafe { libc::fork() } {
            -1 => break,
            0 => loop {
                // SAFETY: waits for a signal.
                unsafe { libc::pause() };
            },
            child => children.push(child),
        }
    }
    say("processes", children.len());
    for child in children {
        // SAFETY: they are children of this process and not waited for yet.
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
    }
}

/// Up to a little more than there may be.
fn fill_tmp() -> u32 {
    let Ok(mut file) = std::fs::File::create("/tmp/filled") else {
        return 0;
    };
    let block = vec![1; 1024 * 1024];
    let written = (0..80)
        .take_while(|_| file.write_all(&block).is_ok())
        .count();
    let _ = std::fs::remove_file("/tmp/filled");
    written as u32
}

/// Not a test, but what the game server is in those above.
#[test]
#[ignore]
fn the_program_in_the_fence() {
    // Before anything else is opened.
    // SAFETY: only asks.
    let open = (3..256).filter(|file| unsafe { libc::fcntl(*file, libc::F_GETFD) } != -1);
    let open: Vec<_> = open.map(|file| file.to_string()).collect();
    say("open files", open.join(" "));
    let known = [
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "TZ",
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
    ];
    let names = std::env::vars_os().map(|(name, _)| name.into_string().unwrap());
    let names: Vec<_> = names
        .filter(|name| !known.contains(&name.as_str()))
        .collect();
    say("environment", names.join(" "));
    files();
    sockets();
    system_calls();
    processes();
    say("MiB in /tmp", fill_tmp());
    println!("{GOT}everything");
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if read.is_ok_and(|read| read > 0) {
        println!("{GOT}to its end in order");
    }
}

/// Holds a port, so that it is seen from everywhere whether it is still there.
#[test]
#[ignore]
fn left_behind() {
    let port = told("left").unwrap().parse::<u16>().unwrap();
    let begun = Instant::now();
    let _held = loop {
        match UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(held) => break held,
            // Who waits for this looks by taking it.
            Err(_) if begun.elapsed() < DEADLINE => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => panic!("{error}"),
        }
    };
    std::thread::sleep(2 * DEADLINE);
}
