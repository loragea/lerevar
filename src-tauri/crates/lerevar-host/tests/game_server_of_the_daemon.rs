//! The daemon itself and its game server, with a stand-in for TES3MP: what ends
//! `lerevar-host`, what does not, and that no game server outlives it.

#![cfg(unix)]

mod daemon;

use std::net::{TcpListener, UdpSocket};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daemon::{command, free_tcp_port, free_udp_port, instance, signal, until, Daemon, STAND_IN};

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
    // It was asked to, and not killed.
    assert_eq!(daemon.pids("ends").len(), 1);
}

/// Which it gets when the terminal it was started in is closed.
#[test]
fn sighup_ends_the_daemon_and_its_game_server() {
    let mut daemon = Daemon::start("hangup", free_udp_port());
    until("the game server is up", || {
        !daemon.pids("servers").is_empty()
    });
    daemon.signal("-HUP");
    assert_eq!(daemon.ended(), Some(0));
    daemon.wait_until_no_game_server_is_left();
    assert_eq!(daemon.pids("ends").len(), 1);
}

#[tokio::test]
async fn a_daemon_started_with_nohup_outlives_its_terminal() {
    let root = instance("nohup", free_udp_port(), true);
    let port = free_tcp_port();
    let ordinary = command(&root, port);
    let mut command = Command::new("nohup");
    command
        .arg(ordinary.get_program())
        .args(ordinary.get_args());
    command.env_remove("RUST_LOG");
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut daemon = Daemon::started(root, port, command);
    until("the game server is up", || {
        !daemon.pids("servers").is_empty()
    });
    daemon.signal("-HUP");
    // One that minds it has begun to end by then.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(daemon.logged("Received SIGHUP"), 0);
    assert!(daemon.answers_players().await);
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
