//! A host keeps its game server running: `game_server` against real processes.
//!
//! The stand-in for TES3MP is built like the real one, a wrapper script with the
//! server as its child. It writes down the pids of both, and does what the file
//! `mode` beside it says. Like the real one it ends when it reads a line break.

#![cfg(unix)]

use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lerevar_core::admin::{add_admin, AdminGameServerDown, ROLE_ADMIN};
use lerevar_core::game_server::{
    keep_running, restart, stop_all_for_good, stop_for_good, GameServer, Pauses, RestartOutcome,
    StartError,
};
use lerevar_core::instance_data::{
    build_manifest, load_load_order, load_manifest, manifest_path, scan_and_merge_load_order,
    LerevarManifest,
};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::process_manager::ProcessManager;
use lerevar_core::reporter::{CollectingEventSink, EventSink};
use lerevar_core::sync_auth::SYNC_PASSWORD_HEADER;
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use tokio::task::JoinHandle;

const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo $$ >> wrappers
read mode < mode
[ "$mode" = run ] || exit 7
sleep 600 &
echo $! >> servers
read -r _ && echo in order >> ends
"#;

/// Longer than anything here takes.
const NEVER: Duration = Duration::from_secs(600);

fn pauses() -> Pauses {
    Pauses {
        look: Duration::from_millis(5),
        first: Duration::from_millis(50),
        again: Duration::from_millis(100),
        port: Duration::from_millis(50),
    }
}

struct Host {
    root: PathBuf,
    tes3mp: PathBuf,
    port: u16,
    ctx: Arc<ServerContext>,
    events: Arc<CollectingEventSink>,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = stop_for_good(&self.ctx);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    let there = || unsafe { libc::kill(pid, 0) } == 0;
    // One whose parent is gone waits as a zombie for init, which may take it
    // away between these two questions.
    there()
        && match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => !stat.contains(") Z "),
            Err(_) => there(),
        }
}

async fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !holds() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

impl Host {
    fn new(label: &str, pauses: Pauses) -> Self {
        let root = std::env::temp_dir().join(format!(
            "lerevar-kept-running-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        let instance_root = root.join("instance");
        let data_dir = instance_root.join("data");
        let tes3mp = instance_root.join("tes3mp");
        std::fs::create_dir_all(data_dir.join("ModA")).unwrap();
        std::fs::create_dir_all(tes3mp.join("server/data")).unwrap();
        std::fs::create_dir_all(tes3mp.join("server/scripts")).unwrap();
        std::fs::write(data_dir.join("ModA/a.esp"), "plugin").unwrap();
        std::fs::write(tes3mp.join("server/scripts/config.lua"), "config = {}\n").unwrap();
        scan_and_merge_load_order(&data_dir, &mut None).unwrap();
        // Written by a process of its own: a program that this process has open
        // for writing while another test starts one cannot be run.
        let written = Command::new("sh")
            .args(["-c", r#"printf %s "$1" > "$2" && chmod +x "$2""#, "sh"])
            .arg(STAND_IN)
            .arg(tes3mp.join("tes3mp-server"))
            .status()
            .unwrap();
        assert!(written.success());

        let sync_host = new_shared_sync_host();
        {
            let mut host = sync_host.lock().unwrap();
            host.hosting_instance_id = Some("kept".to_string());
            host.hosting_data_dir = Some(data_dir);
            host.hosting_instance_root = Some(instance_root);
            host.hosting_sync_password = Some("from the start".to_string());
        }
        let events = Arc::new(CollectingEventSink::default());
        let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache())
            .with_sink(events.clone())
            .with_process_manager(Arc::new(ProcessManager::ending_whole_groups()))
            .with_game_server(GameServer::with_pauses(pauses))
            .shared();
        let free = UdpSocket::bind("0.0.0.0:0").unwrap();
        let host = Self {
            port: free.local_addr().unwrap().port(),
            root,
            tes3mp,
            ctx,
            events,
        };
        host.set_password("swordfish");
        host.set_mode("run");
        let load_order = load_load_order(&host.data_dir()).unwrap();
        let (root, data_dir) = (host.root.join("instance"), host.data_dir());
        build_manifest("kept", "Kept", &root, &data_dir, &load_order, &mut None).unwrap();
        host
    }

    fn data_dir(&self) -> PathBuf {
        self.root.join("instance/data")
    }

    fn manifest(&self) -> LerevarManifest {
        load_manifest(&self.data_dir()).unwrap()
    }

    fn set_password(&self, password: &str) {
        let cfg = format!(
            "[General]\nlocalAddress = 0.0.0.0\nport = {}\npassword = {password}\n",
            self.port
        );
        std::fs::write(self.tes3mp.join("tes3mp-server-default.cfg"), cfg).unwrap();
    }

    fn set_mode(&self, mode: &str) {
        std::fs::write(self.tes3mp.join("mode"), format!("{mode}\n")).unwrap();
    }

    /// Tries for a while: a program that another test is just starting holds a
    /// copy of every socket of this process until it runs.
    fn take_the_port(&self) -> UdpSocket {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match UdpSocket::bind(("0.0.0.0", self.port)) {
                Ok(socket) => return socket,
                Err(error) => assert!(Instant::now() < deadline, "{error}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn keep_running(&self) -> JoinHandle<Result<(), String>> {
        self.ctx.game_server.mark_supervising();
        tokio::spawn(keep_running(self.ctx.clone()))
    }

    /// As a route does it, off the runtime's own thread.
    async fn restart(&self) -> Result<RestartOutcome, StartError> {
        let ctx = self.ctx.clone();
        tokio::task::spawn_blocking(move || restart(&ctx))
            .await
            .unwrap()
    }

    async fn stop_for_good(&self) {
        let ctx = self.ctx.clone();
        tokio::task::spawn_blocking(move || stop_for_good(&ctx))
            .await
            .unwrap()
            .unwrap();
    }

    fn pids(&self, file: &str) -> Vec<i32> {
        std::fs::read_to_string(self.tes3mp.join(file))
            .unwrap_or_default()
            .lines()
            .filter_map(|pid| pid.parse().ok())
            .collect()
    }

    /// How many times a server was launched. One that is killed at once may not
    /// have written down its pid.
    fn starts(&self) -> usize {
        let events = self.events.events();
        let launched = events.iter().filter(|(name, event)| {
            *name == "process-status" && event["running"].as_bool() == Some(true)
        });
        launched.count()
    }

    fn servers_alive(&self) -> usize {
        let servers = self.pids("servers");
        servers.into_iter().filter(|pid| alive(*pid)).count()
    }

    /// Waits for start number `starts`, and until that server counts as up.
    async fn until_up(&self, starts: usize) {
        until("the server is up", || {
            self.starts() == starts && self.servers_alive() == 1
        })
        .await;
        tokio::time::sleep(pauses().again * 2).await;
        until("the server counts as up", || self.down().is_none()).await;
    }

    /// Kills the wrapper alone, and leaves the server it started.
    fn kill_the_wrapper(&self) {
        let pid = *self.pids("wrappers").last().unwrap();
        // SAFETY: a signal to one process, which this test started.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    }

    fn down(&self) -> Option<AdminGameServerDown> {
        self.ctx.game_server.down()
    }

    fn why_down(&self) -> String {
        self.down()
            .and_then(|down| down.last_start_error)
            .unwrap_or_default()
    }

    fn sync_password(&self) -> Option<String> {
        let host = self.ctx.sync_host.lock().unwrap();
        host.hosting_sync_password.clone()
    }
}

#[tokio::test]
async fn a_server_that_dies_comes_back() {
    let host = Host::new("dies", pauses());
    host.keep_running();
    host.until_up(1).await;

    host.kill_the_wrapper();
    until("the death is noticed", || host.down().is_some()).await;
    assert_eq!(host.down().unwrap().last_start_error, None);
    // One, so what was left of the first is gone.
    host.until_up(2).await;
}

/// What its scripts have only in memory is written down as it ends.
#[tokio::test]
async fn a_server_is_restarted_and_stopped_in_order() {
    let host = Host::new("in-order", pauses());
    let ends = || {
        let ends = std::fs::read_to_string(host.tes3mp.join("ends"));
        ends.unwrap_or_default().lines().count()
    };
    host.keep_running();
    host.until_up(1).await;
    host.restart().await.unwrap();
    assert_eq!(ends(), 1);
    host.until_up(2).await;
    host.stop_for_good().await;
    assert_eq!(ends(), 2);
}

/// A co-admin who changes the password, once the change has its turn. It then waits for a
/// game that never opens its port.
async fn changing_the_password(host: &Host) -> JoinHandle<reqwest::Result<reqwest::Response>> {
    host.keep_running();
    until("the server is launched", || host.servers_alive() == 1).await;
    let token = add_admin(&host.data_dir(), "ada", ROLE_ADMIN)
        .unwrap()
        .token;
    let listener = try_bind(0).await.unwrap();
    let address = listener.local_addr().unwrap().port();
    tokio::spawn(serve(listener, router(host.ctx.clone())));
    let change = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{address}/admin/settings"))
        .bearer_auth(token)
        .body(r#"{"password": "herring"}"#);
    let changing = tokio::spawn(change.send());
    until("the change is under way", || {
        changing.is_finished() || host.ctx.admin_write_lock.try_lock().is_err()
    })
    .await;
    changing
}

/// It reads the cfg after it was launched, and the sync port already asks for the
/// password that was in it then.
#[tokio::test]
async fn a_new_game_reads_its_cfg_before_a_co_admin_changes_it() {
    let port = NEVER;
    let host = Host::new("reads", Pauses { port, ..pauses() });
    let cfg = || std::fs::read_to_string(host.tes3mp.join("tes3mp-server-default.cfg")).unwrap();
    let before = cfg();
    let changing = changing_the_password(&host).await;
    // Long enough for a change that does not wait. A slower machine finds nothing wrong
    // where something is, and never the other way around.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((cfg(), changing.is_finished()), (before.clone(), false));

    // The game opens its port when it has read the cfg.
    let _port = host.take_the_port();
    let changed = changing.await.unwrap().unwrap();
    assert_eq!(changed.status(), 200);
    assert_eq!(cfg(), before.replace("swordfish", "herring"));
    assert_eq!(host.sync_password().as_deref(), Some("swordfish"));
}

#[tokio::test]
async fn a_host_that_ends_does_not_wait_for_a_change() {
    let port = NEVER;
    let host = Host::new("ends", Pauses { port, ..pauses() });
    let changing = changing_the_password(&host).await;
    let ended = tokio::time::timeout(Duration::from_secs(20), host.stop_for_good()).await;
    // Lets go of a change that still waits, before this fails.
    let _port = host.take_the_port();
    assert_eq!(changing.await.unwrap().unwrap().status(), 200);
    assert!(ended.is_ok());
    until("no server is left", || host.servers_alive() == 0).await;
}

#[tokio::test]
async fn a_server_that_lost_its_password_stays_down_and_says_why() {
    let host = Host::new("password", pauses());
    host.keep_running();
    host.until_up(1).await;
    assert_eq!(host.sync_password().as_deref(), Some("swordfish"));

    host.set_password("");
    // Refused before anything is stopped.
    let refused = host.restart().await.unwrap_err();
    assert!(matches!(refused, StartError::Refused(_)), "{refused:?}");
    assert_eq!((host.servers_alive(), host.down()), (1, None));

    host.kill_the_wrapper();
    until("a start is refused", || {
        host.why_down().contains("needs a password")
    })
    .await;
    tokio::time::sleep(pauses().again * 3).await;
    assert_eq!((host.starts(), host.servers_alive()), (1, 0));
    assert_eq!(host.sync_password().as_deref(), Some("swordfish"));

    // Co-admins get in meanwhile, and are told.
    let token = add_admin(&host.data_dir(), "ada", ROLE_ADMIN)
        .unwrap()
        .token;
    let listener = try_bind(0).await.unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let server = tokio::spawn(serve(listener, router(host.ctx.clone())));
    let status = || async {
        let request = reqwest::Client::new().get(format!("{address}/admin/status"));
        let reply = request.bearer_auth(&token).send().await.unwrap();
        reply.json::<serde_json::Value>().await.unwrap()
    };
    let told = status().await;
    assert_eq!(told["tes3mpServerRunning"], false);
    let down = &told["tes3mpServerDown"];
    assert!(down["since"].is_string(), "{told}");
    let why = down["lastStartError"].as_str().unwrap();
    assert!(why.contains("needs a password"), "{told}");

    host.set_password("marlin");
    host.until_up(2).await;
    assert_eq!(host.sync_password().as_deref(), Some("marlin"));
    assert!(status().await["tes3mpServerDown"].is_null());
    server.abort();
}

/// The port is taken while the old server is gone and the new one not yet there,
/// which gives the loop time to look.
#[tokio::test]
async fn a_restart_that_was_asked_for_is_no_death() {
    let host = Host::new(
        "wanted",
        Pauses {
            port: NEVER,
            ..pauses()
        },
    );
    host.keep_running();
    host.until_up(1).await;

    let port = host.take_the_port();
    let ctx = host.ctx.clone();
    let asked = tokio::task::spawn_blocking(move || restart(&ctx));
    until("the old server is gone", || host.servers_alive() == 0).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(host.down(), None);
    drop(port);
    assert!(asked.await.unwrap().unwrap().was_running);
    host.until_up(2).await;
}

#[tokio::test]
async fn a_restart_during_the_pause_gives_one_server() {
    let host = Host::new(
        "pause",
        Pauses {
            first: Duration::from_secs(2),
            ..pauses()
        },
    );
    host.keep_running();
    host.until_up(1).await;
    host.kill_the_wrapper();
    until("the pause has begun", || host.down().is_some()).await;

    assert!(!host.restart().await.unwrap().was_running);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    host.until_up(2).await;
}

/// The restart is asked for while the loop is in the middle of its own start.
#[tokio::test]
async fn a_restart_during_a_start_gives_one_server() {
    let host = Host::new(
        "both",
        Pauses {
            port: NEVER,
            ..pauses()
        },
    );
    let port = host.take_the_port();
    host.keep_running();
    // Long enough for the start to have begun.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let ctx = host.ctx.clone();
    let asked = tokio::task::spawn_blocking(move || restart(&ctx));
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(port);

    assert!(asked.await.unwrap().unwrap().pid.is_some());
    host.until_up(1).await;
}

#[tokio::test]
async fn stopping_during_the_pause_leaves_nothing_running() {
    let first = Duration::from_secs(2);
    let host = Host::new("stop-pause", Pauses { first, ..pauses() });
    let watch = host.keep_running();
    host.until_up(1).await;
    host.kill_the_wrapper();
    until("the pause has begun", || host.down().is_some()).await;

    host.stop_for_good().await;
    tokio::time::sleep(first + Duration::from_millis(200)).await;
    assert_eq!((host.starts(), host.servers_alive()), (1, 0));
    watch.await.unwrap().unwrap();

    // A co-admin cannot bring it back either.
    assert_eq!(host.restart().await.unwrap_err(), StartError::ShuttingDown);
    assert_eq!(host.starts(), 1);
}

#[tokio::test]
async fn stopping_during_a_start_leaves_nothing_running() {
    let host = Host::new(
        "stop-start",
        Pauses {
            port: NEVER,
            ..pauses()
        },
    );
    let watch = host.keep_running();
    host.until_up(1).await;
    let port = host.take_the_port();
    let ctx = host.ctx.clone();
    let asked = tokio::task::spawn_blocking(move || restart(&ctx));
    until("the start has begun", || host.servers_alive() == 0).await;

    // The start gives up and does not wait for its port to the end.
    tokio::time::timeout(Duration::from_secs(5), host.stop_for_good())
        .await
        .expect("the stop waits for the start");
    drop(port);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(host.starts(), 1);
    assert_eq!(asked.await.unwrap().unwrap_err(), StartError::ShuttingDown);
    watch.await.unwrap().unwrap();
}

#[tokio::test]
async fn stopping_right_after_a_restart_leaves_nothing_running() {
    let host = Host::new("stop-restart", pauses());
    host.keep_running();
    host.until_up(1).await;

    let ctx = host.ctx.clone();
    let asked = tokio::task::spawn_blocking(move || restart(&ctx));
    host.stop_for_good().await;
    let _ = asked.await.unwrap();
    tokio::time::sleep(pauses().first * 4).await;
    assert_eq!(host.servers_alive(), 0);
}

#[tokio::test]
async fn a_start_that_fails_is_tried_again() {
    // One that is seen dead only after `again` counts as a server that ran.
    let host = Host::new(
        "fails",
        Pauses {
            again: Duration::from_secs(2),
            ..pauses()
        },
    );
    host.set_mode("exit");
    host.keep_running();

    until("the first start fails", || {
        host.why_down().contains("exit status: 7")
    })
    .await;
    let since = host.down().unwrap().since;
    until("it is tried again", || host.starts() >= 3).await;
    assert_eq!(host.down().unwrap().since, since);

    host.set_mode("run");
    until("the server is up", || host.servers_alive() == 1).await;
    until("it counts as up", || host.down().is_none()).await;
}

#[tokio::test]
async fn a_taken_game_port_is_named_and_waited_for() {
    let host = Host::new(
        "port",
        Pauses {
            first: NEVER,
            port: Duration::from_secs(2),
            ..pauses()
        },
    );
    let port = host.take_the_port();
    host.keep_running();
    until("the port is named", || {
        host.why_down().contains(&format!("UDP {}", host.port))
    })
    .await;
    assert_eq!(host.starts(), 0);

    // A co-admin can start one that has never come up, and need not wait.
    drop(port);
    host.restart().await.unwrap();
    host.until_up(1).await;
}

/// The owner updates a mod and means to restart the daemon later. Until then
/// players are told the old file, so that is what the game has to ask for.
#[tokio::test]
async fn the_game_requires_what_players_are_told() {
    let host = Host::new("plugins", pauses());
    let required = || {
        let path = host.tes3mp.join("server/data/requiredDataFiles.json");
        std::fs::read_to_string(path).unwrap()
    };
    let told = host.manifest().required_data_files;
    let checksum = &told[0].checksums[0];
    assert_eq!((told.len(), told[0].file.as_str()), (1, "a.esp"));

    std::fs::write(host.data_dir().join("ModA/a.esp"), "updated").unwrap();
    std::fs::write(host.data_dir().join("ModA/new.esp"), "new").unwrap();
    scan_and_merge_load_order(&host.data_dir(), &mut None).unwrap();
    host.keep_running();
    host.until_up(1).await;
    let first = required();
    assert!(
        first.contains(checksum) && !first.contains("new.esp"),
        "{first}"
    );

    std::fs::write(host.tes3mp.join("server/data/requiredDataFiles.json"), "").unwrap();
    host.kill_the_wrapper();
    host.until_up(2).await;
    assert_eq!(required(), first);
    host.restart().await.unwrap();
    assert_eq!(required(), first);

    // A manifest from before it carried the list.
    let mut old = host.manifest();
    old.required_data_files.clear();
    let old = serde_json::to_string(&old).unwrap();
    std::fs::write(manifest_path(&host.data_dir()), old).unwrap();
    host.restart().await.unwrap();
    assert!(!required().contains(checksum), "{}", required());
}

/// A manifest that is built before the restart has the next password in it. Whoever syncs
/// with the one from before is not to learn it.
#[tokio::test]
async fn players_are_told_the_password_that_the_game_asks_for() {
    let host = Host::new("in-force", pauses());
    host.keep_running();
    host.until_up(1).await;
    let listener = try_bind(0).await.unwrap();
    let address = listener.local_addr().unwrap().port();
    tokio::spawn(serve(listener, router(host.ctx.clone())));
    let told = async |password: &str| {
        let request = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{address}/manifest"))
            .header(SYNC_PASSWORD_HEADER, password);
        let manifest = request.send().await.unwrap().json::<LerevarManifest>();
        manifest.await.unwrap().tes3mp_server_password
    };

    host.set_password("herring");
    let (root, data_dir) = (host.root.join("instance"), host.data_dir());
    let load_order = load_load_order(&data_dir).unwrap();
    build_manifest("kept", "Kept", &root, &data_dir, &load_order, &mut None).unwrap();
    assert_eq!(host.manifest().tes3mp_server_password, "herring");
    assert_eq!(told("swordfish").await, "swordfish");
    host.restart().await.unwrap();
    assert_eq!(told("herring").await, "herring");
}

/// The owner edits the cfg while a restart waits for the game port.
#[tokio::test]
async fn the_password_is_the_one_from_the_moment_of_the_launch() {
    let host = Host::new(
        "late-password",
        Pauses {
            port: NEVER,
            ..pauses()
        },
    );
    host.keep_running();
    host.until_up(1).await;
    let restarted_with = |password: &'static str| {
        let host = &host;
        async move {
            let port = host.take_the_port();
            let ctx = host.ctx.clone();
            let asked = tokio::task::spawn_blocking(move || restart(&ctx));
            until("the old server is gone", || host.servers_alive() == 0).await;
            host.set_password(password);
            drop(port);
            asked.await.unwrap()
        }
    };

    restarted_with("marlin").await.unwrap();
    assert_eq!(host.sync_password().as_deref(), Some("marlin"));
    host.until_up(2).await;

    let refused = restarted_with("").await.unwrap_err();
    assert!(matches!(refused, StartError::Refused(_)), "{refused:?}");
    assert!(host.why_down().contains("needs a password"));
    assert_eq!((host.starts(), host.servers_alive()), (2, 0));
}

/// Such a lock is what makes the host stop its server.
#[tokio::test]
async fn a_poisoned_lock_does_not_leave_the_server_running() {
    let host = Host::new("poisoned", pauses());
    let watch = host.keep_running();
    host.until_up(1).await;
    let sync_host = host.ctx.sync_host.clone();
    let panicked = std::thread::spawn(move || {
        let _held = sync_host.lock().unwrap();
        panic!("on purpose");
    });
    assert!(panicked.join().is_err());

    assert!(watch.await.unwrap().is_err());
    assert_eq!(host.servers_alive(), 1);
    host.stop_for_good().await;
    until("the server is gone", || host.servers_alive() == 0).await;
}

/// The apply is done with the files while a server is being started, which has
/// read the old list and a new password.
#[tokio::test]
async fn an_apply_waits_for_a_start() {
    let host = Host::new(
        "apply",
        Pauses {
            port: NEVER,
            ..pauses()
        },
    );
    host.keep_running();
    host.until_up(1).await;
    let token = add_admin(&host.data_dir(), "ada", ROLE_ADMIN)
        .unwrap()
        .token;
    let listener = try_bind(0).await.unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let server = tokio::spawn(serve(listener, router(host.ctx.clone())));

    let port = host.take_the_port();
    let ctx = host.ctx.clone();
    let asked = tokio::task::spawn_blocking(move || restart(&ctx));
    until("the old server is gone", || host.servers_alive() == 0).await;
    host.set_password("marlin");

    let before = host.manifest().generated_at;
    let apply = reqwest::Client::new().post(format!("{address}/admin/apply"));
    let apply = tokio::spawn(apply.bearer_auth(token).send());
    until("the apply has built its manifest", || {
        load_manifest(&host.data_dir()).is_ok_and(|manifest| manifest.generated_at != before)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!apply.is_finished());

    drop(port);
    asked.await.unwrap().unwrap();
    assert_eq!(apply.await.unwrap().unwrap().status(), 200);
    assert_eq!(host.sync_password().as_deref(), Some("marlin"));
    assert!(host.ctx.tes3mp_plugin_list_stale.load(Ordering::Relaxed));
    server.abort();
}

/// Keeps the stop of each server from ending before that of all has begun.
struct Together {
    all: usize,
    begun: AtomicUsize,
    met: AtomicUsize,
}

impl EventSink for Together {
    fn emit(&self, event: &'static str, payload: serde_json::Value) {
        if event != "process-status" || payload["running"] != false {
            return;
        }
        self.begun.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self.begun.load(Ordering::SeqCst) == self.all {
                self.met.fetch_add(1, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The time a host has to end does not grow with the number of its servers.
#[tokio::test]
async fn the_servers_of_a_host_are_stopped_at_the_same_time() {
    let hosts = [Host::new("one", pauses()), Host::new("two", pauses())];
    for host in &hosts {
        host.keep_running();
        host.until_up(1).await;
    }
    let sink = Arc::new(Together {
        all: hosts.len(),
        begun: AtomicUsize::new(0),
        met: AtomicUsize::new(0),
    });
    let with_sink = |host: &Host| {
        ServerContext::clone(&host.ctx)
            .with_sink(sink.clone())
            .shared()
    };
    let servers: Vec<_> = hosts.iter().map(with_sink).collect();
    let stopped = tokio::task::spawn_blocking(move || stop_all_for_good(&servers));
    assert_eq!(stopped.await.unwrap(), [Ok(true), Ok(true)]);
    assert_eq!(
        sink.met.load(Ordering::SeqCst),
        2,
        "one waited for the other"
    );
    for host in &hosts {
        // One that was killed takes a moment to be gone.
        until("no server is left", || host.servers_alive() == 0).await;
        assert_eq!(host.starts(), 1);
    }
}
