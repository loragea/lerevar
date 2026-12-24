//! The daemon itself and its game server, with a stand-in for TES3MP: what ends
//! `lerevar-host`, what does not, and that no game server outlives it.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo $$ >> starts
sleep 600 &
echo $! >> servers
wait
"#;

struct Daemon {
    root: PathBuf,
    sync_port: u16,
    child: Child,
    log: Arc<Mutex<Vec<String>>>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for pid in self.pids("starts").iter().chain(&self.pids("servers")) {
            signal("-KILL", pid);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn signal(which: &str, pid: &str) -> bool {
    let mut kill = Command::new("kill");
    kill.args([which, pid]).stderr(Stdio::null());
    kill.status().unwrap().success()
}

fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !holds() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An instance with a stand-in for TES3MP, or without a server program.
fn instance(label: &str, game_port: u16, with_server: bool) -> PathBuf {
    let root = std::env::temp_dir().join(format!("lerevar-daemon-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let tes3mp = root.join("instance/tes3mp");
    std::fs::create_dir_all(root.join("instance/data/ModA")).unwrap();
    std::fs::create_dir_all(tes3mp.join("server/data")).unwrap();
    std::fs::create_dir_all(tes3mp.join("server/scripts")).unwrap();
    std::fs::write(root.join("instance/data/ModA/a.esp"), "plugin").unwrap();
    std::fs::write(tes3mp.join("server/scripts/config.lua"), "config = {}\n").unwrap();
    let cfg = format!("[General]\nport = {game_port}\npassword = swordfish\n");
    std::fs::write(tes3mp.join("tes3mp-server-default.cfg"), cfg).unwrap();
    if with_server {
        // Written by a process of its own: a daemon that another test starts
        // while this one has it open for writing would keep it from being run.
        let written = Command::new("sh")
            .args(["-c", r#"printf %s "$1" > "$2" && chmod +x "$2""#, "sh"])
            .arg(STAND_IN)
            .arg(tes3mp.join("tes3mp-server"))
            .status()
            .unwrap();
        assert!(written.success());
    }
    let config = serde_json::json!({
        "onboardingComplete": true,
        "ownedInstances": [{
            "id": "host-1",
            "name": "Host",
            "description": "",
            "path": root.join("instance"),
            "dataDir": root.join("instance/data"),
        }],
        "syncedInstances": null,
        "rootPath": root,
        "syncPort": 25567,
    });
    std::fs::write(root.join("config.json"), config.to_string()).unwrap();
    root
}

fn command(root: &std::path::Path, sync_port: u16) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lerevar-host"));
    command
        .arg("--config")
        .arg(root.join("config.json"))
        .args(["--scan", "--port", &sync_port.to_string()])
        .env_remove("RUST_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn free_tcp_port() -> u16 {
    let free = TcpListener::bind("0.0.0.0:0").unwrap();
    free.local_addr().unwrap().port()
}

fn free_udp_port() -> u16 {
    let free = UdpSocket::bind("0.0.0.0:0").unwrap();
    free.local_addr().unwrap().port()
}

impl Daemon {
    fn start(label: &str, game_port: u16) -> Self {
        Self::hosting(instance(label, game_port, true))
    }

    fn hosting(root: PathBuf) -> Self {
        Self::on_port(root, free_tcp_port())
    }

    fn on_port(root: PathBuf, sync_port: u16) -> Self {
        let mut child = command(&root, sync_port).spawn().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let kept = log.clone();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                kept.lock().unwrap().push(line);
            }
        });
        Self {
            root,
            sync_port,
            child,
            log,
        }
    }

    fn logged(&self, words: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|line| line.contains(words)).count()
    }

    fn pids(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join("instance/tes3mp").join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    async fn answers_players(&self) -> bool {
        let address = format!("http://127.0.0.1:{}/health", self.sync_port);
        reqwest::get(address)
            .await
            .is_ok_and(|reply| reply.status() == 200)
    }

    /// Sends SIGTERM and returns the exit code. The unit gives the daemon 30
    /// seconds, and so does this.
    fn terminate(&mut self) -> Option<i32> {
        assert!(signal("-TERM", &self.child.id().to_string()));
        self.ended()
    }

    fn ended(&mut self) -> Option<i32> {
        let mut status = None;
        until("the daemon ends", || {
            status = self.child.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().code()
    }

    fn wait_until_no_game_server_is_left(&self) {
        let all = [self.pids("starts"), self.pids("servers")].concat();
        // One whose parent is gone waits for init for a moment.
        until("the game server is gone", || {
            !all.iter().any(|pid| signal("-0", pid))
        });
    }
}

#[tokio::test]
async fn a_dead_game_server_does_not_end_the_daemon() {
    let mut daemon = Daemon::start("dead", free_udp_port());
    until("the game server is up", || {
        !daemon.pids("servers").is_empty()
    });

    assert!(signal("-KILL", &daemon.pids("starts")[0]));
    until("the death is logged", || {
        daemon.logged("TES3MP server did not start") == 1
    });
    // A few looks later there is still one line of it.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(daemon.logged("TES3MP server did not start"), 1);
    assert!(daemon.answers_players().await);

    // Now in the pause before the next start.
    assert_eq!(daemon.pids("starts").len(), 1);
    assert_eq!(daemon.terminate(), Some(0));
    daemon.wait_until_no_game_server_is_left();
    assert_eq!(daemon.pids("starts").len(), 1);
}

#[test]
fn sigterm_ends_the_daemon_and_its_game_server() {
    let mut daemon = Daemon::start("running", free_udp_port());
    until("the game server is up", || {
        !daemon.pids("servers").is_empty()
    });
    assert_eq!(daemon.terminate(), Some(0));
    daemon.wait_until_no_game_server_is_left();
}

/// The first start waits for its port, and players are served meanwhile.
#[tokio::test]
async fn sigterm_during_the_first_start_ends_the_daemon() {
    let taken = UdpSocket::bind("0.0.0.0:0").unwrap();
    let mut daemon = Daemon::start("first", taken.local_addr().unwrap().port());
    let begun = Instant::now();
    while !daemon.answers_players().await {
        assert!(begun.elapsed() < Duration::from_secs(30), "never served");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(daemon.terminate(), Some(0));
    assert!(daemon.pids("starts").is_empty());
}

/// Trying again helps nobody here, and the service would look healthy.
#[test]
fn a_host_without_a_game_server_program_ends_with_an_error() {
    let root = instance("no-program", free_udp_port(), false);
    let mut daemon = Daemon::hosting(root);
    assert_eq!(daemon.ended(), Some(1));
    until("the reason is logged", || daemon.logged("--sync-only") == 1);
}

/// It was copied to the host in a way that dropped the permission.
#[test]
fn a_game_server_program_that_may_not_be_run_ends_the_daemon_too() {
    let root = instance("not-executable", free_udp_port(), false);
    std::fs::write(root.join("instance/tes3mp/tes3mp-server"), STAND_IN).unwrap();
    let checked = command(&root, free_tcp_port())
        .arg("--check")
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&checked.stdout).into_owned();
    assert!(said.contains("chmod +x"), "{said}");

    let mut daemon = Daemon::hosting(root);
    assert_eq!(daemon.ended(), Some(1));
    until("the reason is logged", || daemon.logged("chmod +x") == 1);
}

/// The service manager starts it again until the port is free. A daemon that
/// went on without it would look healthy and serve nobody.
#[test]
fn a_sync_port_that_is_taken_ends_the_daemon_with_the_reason() {
    let taken = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let root = instance("sync-port", free_udp_port(), true);
    let mut daemon = Daemon::on_port(root, port);
    assert_eq!(daemon.ended(), Some(1));
    until("the reason is logged", || {
        daemon.logged(&format!("Cannot open the sync port {port}")) == 1
    });
    assert_eq!(daemon.logged("Built manifest"), 0, "it is noticed first");
    assert!(daemon.pids("starts").is_empty());
}
