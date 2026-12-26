//! The daemon in a process of its own, on a host whose game servers are stand-ins
//! for TES3MP that write down their pids, where the real one keeps its world, and end
//! when they read a line break, as the real one does.

// Each test takes what it needs of this.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lerevar_core::admin::{add_admin, ROLE_ADMIN};
use lerevar_core::instance_data::{load_order_path, scan_and_merge_load_order};
use serde_json::{json, Value};

pub const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
mkdir -p server/data/world
cd server/data/world
echo $$ >> starts
exec 3<&0
sleep 600 &
server=$!
echo $server >> servers
{ read -r _ <&3 && echo in order >> ends && kill -KILL $server; } &
wait $server
"#;

/// Ends as the daemon, which can then write no file above 128 MiB: a write beyond that
/// fails. The rule that a test checks may be gone, and the disk is not the test's.
const WITH_SMALL_FILES: &str = r#"trap "" XFSZ; ulimit -f 131072; exec "$0" "$@""#;

/// How long a request may take, for the same reason.
const PATIENCE: Duration = Duration::from_secs(120);

pub struct Daemon {
    pub root: PathBuf,
    pub sync_port: u16,
    child: Child,
    log: Arc<Mutex<Vec<String>>>,
    /// Another daemon has the folder now.
    handed_on: bool,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // A game server that has just been started has not written down its pid yet,
        // and only the daemon knows it.
        let begun = Instant::now();
        if let Ok(None) = self.child.try_wait() {
            signal("-TERM", &self.child.id().to_string());
        }
        while matches!(self.child.try_wait(), Ok(None)) && begun.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if self.handed_on {
            return;
        }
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
        // The pids that the stand-ins write down are to be those that are seen here.
        "gameServerFence": false,
    });
    std::fs::write(root.join("config.json"), config.to_string()).unwrap();
    root
}

pub fn command(root: &Path, sync_port: u16) -> Command {
    let mut command = Command::new("sh");
    command
        .args(["-c", WITH_SMALL_FILES, env!("CARGO_BIN_EXE_lerevar-host")])
        .arg("--config")
        .arg(root.join("config.json"))
        .args(["--scan", "--port", &sync_port.to_string()])
        .env_remove("RUST_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

/// So many ports in a row that are `free`, and that nobody is given again. A port that
/// the system picks can be picked twice before the first daemon has it, and then the
/// other test asks a daemon that is not its own.
fn free_ports(many: u16, free: impl Fn(u16) -> bool) -> std::ops::RangeInclusive<u16> {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // Tests in other processes begin somewhere else.
    let start = (std::process::id() % 100) as u16 * 100;
    loop {
        // Below those that the system gives to whoever connects.
        let from = 12000 + (start + NEXT.fetch_add(many, Ordering::SeqCst)) % 18000;
        let ports = from..=from + many - 1;
        if ports.clone().all(&free) {
            return ports;
        }
    }
}

pub fn free_tcp_port() -> u16 {
    *free_ports(1, |port| TcpListener::bind(("0.0.0.0", port)).is_ok()).start()
}

pub fn free_udp_ports(many: u16) -> std::ops::RangeInclusive<u16> {
    free_ports(many, |port| UdpSocket::bind(("0.0.0.0", port)).is_ok())
}

pub fn free_udp_port() -> u16 {
    *free_udp_ports(1).start()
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

    pub fn without_a_scan(root: PathBuf) -> Self {
        let port = free_tcp_port();
        let with_a_scan = command(&root, port);
        let args = with_a_scan.get_args().filter(|arg| *arg != "--scan");
        let mut command = Command::new(with_a_scan.get_program());
        command.args(args).env_remove("RUST_LOG");
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        Self::started(root, port, command)
    }

    fn run(root: PathBuf, sync_port: u16, args: &[&str]) -> Self {
        let mut command = command(&root, sync_port);
        command.args(args);
        Self::started(root, sync_port, command)
    }

    pub fn started(root: PathBuf, sync_port: u16, mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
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
            handed_on: false,
        }
    }

    /// Ends this daemon and starts the next one on the same host.
    pub fn restarted(mut self) -> Self {
        assert_eq!(self.terminate(), Some(0));
        self.restarted_after_its_end()
    }

    /// The next one on the same host, now that this one has ended.
    pub fn restarted_after_its_end(mut self) -> Self {
        self.wait_until_no_game_server_is_left();
        self.handed_on = true;
        Self::on_port(self.root.clone(), self.sync_port)
    }

    /// Another daemon beside this one, on the same host.
    pub fn second(&self) -> Self {
        let mut second = Self::hosting(self.root.clone());
        second.handed_on = true;
        second
    }

    pub fn logged(&self, words: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|line| line.contains(words)).count()
    }

    /// That these words are in the log so many times. A reply of the daemon can be here
    /// before the line that it wrote first.
    pub fn assert_logged(&self, words: &str, times: usize) {
        let start = Instant::now();
        while self.logged(words) < times && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(self.logged(words), times, "{words}: {:#?}", self.log());
    }

    /// What the first server's stand-in has written down.
    pub fn pids(&self, file: &str) -> Vec<String> {
        self.pids_of("instance", file)
    }

    pub fn pids_of(&self, server: &str, file: &str) -> Vec<String> {
        let world = self.root.join(server).join("tes3mp/server/data/world");
        std::fs::read_to_string(world.join(file))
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
        self.signal("-TERM");
        self.ended()
    }

    pub fn signal(&self, which: &str) {
        assert!(signal(which, &self.child.id().to_string()));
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

pub fn write_list(root: &Path, servers: Value) {
    let list = json!({"version": 1, "servers": servers});
    std::fs::write(root.join("servers.json"), list.to_string()).unwrap();
}

pub fn entry(name: &str) -> Value {
    json!({"name": name, "id": format!("id-of-{name}"), "displayName": format!("On {name}")})
}

/// A server's folder with a load order, whose password is its name.
pub fn server(root: &Path, name: &str, game_port: u16) {
    server_folder(root, name, game_port, name, true);
    scan_and_merge_load_order(&root.join(name).join("data"), &mut None).unwrap();
}

pub fn edit_config(root: &Path, edit: impl FnOnce(&mut Value)) {
    let path = root.join("config.json");
    let mut config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    edit(&mut config);
    std::fs::write(&path, config.to_string()).unwrap();
}

impl Daemon {
    pub async fn get(&self, path: &str, password: &str) -> (u16, String) {
        let address = format!("http://127.0.0.1:{}{path}", self.sync_port);
        let request = reqwest::Client::new().get(address).timeout(PATIENCE);
        let request = request.header("x-lerevar-sync-password", password);
        let reply = request.send().await.unwrap();
        (reply.status().as_u16(), reply.text().await.unwrap())
    }

    /// Asks until `accept` holds of the answer.
    pub async fn get_until(
        &self,
        path: &str,
        password: &str,
        accept: impl Fn(&(u16, String)) -> bool,
    ) -> String {
        let begun = Instant::now();
        loop {
            // It may not be listening yet.
            if self.answers_players().await {
                let reply = self.get(path, password).await;
                if accept(&reply) {
                    return reply.1;
                }
                assert!(begun.elapsed() < Duration::from_secs(60), "{reply:?}");
            }
            let in_time = begun.elapsed() < Duration::from_secs(60);
            assert!(in_time, "never served: {:#?}", self.log());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The summary of the server at `path`, once it is ready.
    pub async fn ready(&self, path: &str, password: &str) -> Value {
        let summary = self.get_until(path, password, |reply| reply.0 == 200).await;
        serde_json::from_str(&summary).unwrap()
    }

    /// Asks a co-admin route, and returns what it says as JSON.
    pub async fn ask(&self, token: &str, method: &str, path: &str) -> (u16, Value) {
        self.send(token, method, path, &Value::Null).await
    }

    pub async fn send(&self, token: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let address = format!("http://127.0.0.1:{}{path}", self.sync_port);
        let request = reqwest::Client::new().request(method.parse().unwrap(), address);
        let request = request.bearer_auth(token).body(body.to_string());
        let request = request.timeout(PATIENCE);
        let reply = request.send().await.unwrap();
        let status = reply.status().as_u16();
        let said = reply.text().await.unwrap();
        let said = serde_json::from_str(&said).unwrap_or(Value::String(said));
        (status, said)
    }

    /// The entry of `name` in the answer of `GET /admin/servers`.
    pub async fn listed(&self, token: &str, name: &str) -> Value {
        let (status, list) = self.ask(token, "GET", "/admin/servers").await;
        assert_eq!(status, 200, "{list}");
        let servers = list["servers"].as_array().unwrap();
        let entry = servers.iter().find(|server| server["name"] == name);
        entry.cloned().unwrap_or(Value::Null)
    }

    /// Waits until the list has `name` in `state`.
    pub async fn listed_as(&self, token: &str, name: &str, state: &str) {
        let begun = Instant::now();
        while self.listed(token, name).await["state"] != state {
            assert!(begun.elapsed() < PATIENCE, "{name} is never {state}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// What `servers.json` has now.
    pub fn list_on_disk(&self) -> Value {
        let list = std::fs::read(self.root.join("servers.json")).unwrap();
        serde_json::from_slice(&list).unwrap()
    }

    pub fn game_servers_up(&self, server: &str) -> usize {
        self.pids_of(server, "servers").len()
    }
}

/// What `POST /admin/servers` is sent for a server `name`, whose password is its name.
pub fn new_server(name: &str) -> Value {
    json!({
        "name": name,
        "displayName": format!("On {name}"),
        "password": name,
        "maxPlayers": 7,
        "copyOf": null,
        "withMods": true,
    })
}

/// The token of a new co-admin of the host.
pub fn co_admin(root: &Path, name: &str) -> String {
    add_admin(&root.join("instance/data"), name, ROLE_ADMIN)
        .unwrap()
        .token
}

/// Makes everything in `folder` look as if it was last written so many days ago.
pub fn left_alone_for(folder: &Path, days: u32) {
    let touched = Command::new("find")
        .arg(folder)
        .args([
            "-exec",
            "touch",
            "-h",
            "-d",
            &format!("{days} days ago"),
            "{}",
            "+",
        ])
        .status()
        .unwrap();
    assert!(touched.success());
}

pub fn days_ago(days: i64) -> String {
    let mut date = Command::new("date");
    date.args(["-u", "+%FT%TZ", "-d", &format!("{days} days ago")]);
    let written = date.output().unwrap().stdout;
    String::from_utf8(written).unwrap().trim().to_string()
}

/// Whoever reads the load order of `name` from now on waits for somebody to write
/// one, as for a disk that does not answer.
pub fn never_answers(root: &Path, name: &str) {
    let load_order = load_order_path(&root.join(name).join("data"));
    std::fs::remove_file(&load_order).unwrap();
    let made = Command::new("mkfifo").arg(&load_order).status().unwrap();
    assert!(made.success());
}
