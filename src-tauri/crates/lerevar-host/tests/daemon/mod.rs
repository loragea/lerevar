//! The daemon in a process of its own, on a host whose game servers are stand-ins
//! for TES3MP that write down their pids.

// Each test takes what it needs of this.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo $$ >> starts
sleep 600 &
echo $! >> servers
wait
"#;

pub struct Daemon {
    pub root: PathBuf,
    pub sync_port: u16,
    child: Child,
    log: Arc<Mutex<Vec<String>>>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for pid in self.all_pids() {
            signal("-KILL", &pid);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub fn signal(which: &str, pid: &str) -> bool {
    let mut kill = Command::new("kill");
    kill.args([which, pid]).stderr(Stdio::null());
    kill.status().unwrap().success()
}

pub fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !holds() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A server's folder below `host`, with a mod called after it, and a stand-in for
/// TES3MP unless it is to have no server program.
pub fn server_folder(host: &Path, name: &str, game_port: u16, password: &str, with_server: bool) {
    let root = host.join(name);
    let tes3mp = root.join("tes3mp");
    std::fs::create_dir_all(root.join("data/ModA")).unwrap();
    std::fs::create_dir_all(tes3mp.join("server/data")).unwrap();
    std::fs::create_dir_all(tes3mp.join("server/scripts")).unwrap();
    std::fs::write(root.join("data/ModA/a.esp"), name).unwrap();
    std::fs::write(tes3mp.join("server/scripts/config.lua"), "config = {}\n").unwrap();
    let cfg = format!("[General]\nport = {game_port}\npassword = {password}\n");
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
}

/// A host whose first server is the folder `instance`.
pub fn instance(label: &str, game_port: u16, with_server: bool) -> PathBuf {
    let root = std::env::temp_dir().join(format!("lerevar-daemon-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    server_folder(&root, "instance", game_port, "swordfish", with_server);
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

pub fn command(root: &Path, sync_port: u16) -> Command {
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

pub fn free_tcp_port() -> u16 {
    let free = TcpListener::bind("0.0.0.0:0").unwrap();
    free.local_addr().unwrap().port()
}

pub fn free_udp_port() -> u16 {
    let free = UdpSocket::bind("0.0.0.0:0").unwrap();
    free.local_addr().unwrap().port()
}

impl Daemon {
    pub fn start(label: &str, game_port: u16) -> Self {
        Self::hosting(instance(label, game_port, true))
    }

    pub fn hosting(root: PathBuf) -> Self {
        Self::on_port(root, free_tcp_port())
    }

    pub fn on_port(root: PathBuf, sync_port: u16) -> Self {
        Self::run(root, sync_port, &[])
    }

    pub fn with_args(root: PathBuf, args: &[&str]) -> Self {
        Self::run(root, free_tcp_port(), args)
    }

    fn run(root: PathBuf, sync_port: u16, args: &[&str]) -> Self {
        let mut child = command(&root, sync_port).args(args).spawn().unwrap();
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

    pub fn logged(&self, words: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|line| line.contains(words)).count()
    }

    /// What the first server's stand-in has written down.
    pub fn pids(&self, file: &str) -> Vec<String> {
        self.pids_of("instance", file)
    }

    pub fn pids_of(&self, server: &str, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join(server).join("tes3mp").join(file))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn all_pids(&self) -> Vec<String> {
        let servers = std::fs::read_dir(&self.root).unwrap().flatten();
        let names = servers.map(|folder| folder.file_name().into_string().unwrap());
        names
            .flat_map(|name| {
                [
                    self.pids_of(&name, "starts"),
                    self.pids_of(&name, "servers"),
                ]
                .concat()
            })
            .collect()
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub async fn answers_players(&self) -> bool {
        let address = format!("http://127.0.0.1:{}/health", self.sync_port);
        reqwest::get(address)
            .await
            .is_ok_and(|reply| reply.status() == 200)
    }

    /// Sends SIGTERM and returns the exit code. The unit gives the daemon 30
    /// seconds, and so does this.
    pub fn terminate(&mut self) -> Option<i32> {
        assert!(signal("-TERM", &self.child.id().to_string()));
        self.ended()
    }

    pub fn ended(&mut self) -> Option<i32> {
        let mut status = None;
        until("the daemon ends", || {
            status = self.child.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap().code()
    }

    pub fn wait_until_no_game_server_is_left(&self) {
        let all = self.all_pids();
        // One whose parent is gone waits for init for a moment.
        until("the game server is gone", || {
            !all.iter().any(|pid| signal("-0", pid))
        });
    }
}
