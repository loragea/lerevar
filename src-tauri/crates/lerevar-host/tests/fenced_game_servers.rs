//! The fence round the game servers of a daemon: that each has one, and what the daemon
//! says where there is none. What the fence holds back is tested in `lerevar-core`.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod daemon;

use std::io::Write as _;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use daemon::{command, edit_config, entry, free_tcp_port, free_udp_port, instance};
use daemon::{server, until, write_list, Daemon};
use lerevar_core::process_manager::{Fence, FenceSettings};
use serde_json::{json, Value};

/// Writes down whether it can see the processes of the host. No pids: in the fence they
/// are others than here.
const STAND_IN: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
if [ -e /proc/self ]; then echo open; else echo fenced; fi > server/data/seen
read -r _ && echo in order > server/data/ended
"#;

/// A host with two servers and nothing in its config about a fence.
fn host(label: &str) -> std::path::PathBuf {
    let root = instance(label, free_udp_port(), true);
    server(&root, "friday", free_udp_port());
    write_list(&root, json!([entry("friday")]));
    for server in ["instance", "friday"] {
        let written = Command::new("sh")
            .args(["-c", r#"printf %s "$1" > "$2""#, "sh", STAND_IN])
            .arg(root.join(server).join("tes3mp/tes3mp-server"))
            .status();
        assert!(written.unwrap().success());
        // TES3MP does not start without this line, which says where its world is.
        let cfg = root.join(server).join("tes3mp/tes3mp-server-default.cfg");
        let mut settings = std::fs::read_to_string(&cfg).unwrap();
        settings += "[Plugins]\nhome = ./server\n";
        std::fs::write(cfg, settings).unwrap();
    }
    edit_config(&root, |config| {
        config.as_object_mut().unwrap().remove("gameServerFence");
    });
    root
}

fn said(root: &Path, server: &str, file: &str) -> String {
    let data = root.join(server).join("tes3mp/server/data");
    let text = std::fs::read_to_string(data.join(file)).unwrap_or_default();
    text.trim().to_string()
}

fn both_see(daemon: &Daemon, seen: &str) {
    until("both game servers are up", || {
        let servers = ["instance", "friday"].iter();
        let mut seen_by = servers.map(|server| said(&daemon.root, server, "seen"));
        !seen_by.any(|seen| seen.is_empty())
    });
    for server in ["instance", "friday"] {
        assert_eq!(said(&daemon.root, server, "seen"), seen, "{server}");
    }
}

#[test]
fn every_game_server_runs_in_the_fence_and_ends_in_order() {
    if let Some(why) = Fence::try_out(Some(FenceSettings::default())).why_not() {
        assert!(std::env::var_os("CI").is_none(), "{why}");
        // Past the harness, which keeps to itself what a test prints that goes well.
        let _ = writeln!(std::io::stderr(), "SKIPPED, not tested here: {why}");
        return;
    }
    let mut daemon = Daemon::hosting(host("fenced"));
    both_see(&daemon, "fenced");
    assert_eq!(daemon.logged("Game servers run in a fence"), 1);
    assert_eq!(daemon.terminate(), Some(0));
    for server in ["instance", "friday"] {
        assert_eq!(said(&daemon.root, server, "ended"), "in order", "{server}");
    }
}

/// As before there was a fence, but for a warning that says what to do.
#[test]
fn without_bubblewrap_game_servers_run_and_the_log_says_so() {
    let root = host("no-bwrap");
    let programs = root.join("programs");
    std::fs::create_dir(&programs).unwrap();
    for program in ["sh", "dirname"] {
        let found = ["/usr/bin", "/bin"].map(|folder| Path::new(folder).join(program));
        let found = found.iter().find(|path| path.exists()).unwrap();
        symlink(found, programs.join(program)).unwrap();
    }
    let port = free_tcp_port();
    let mut command = command(&root, port);
    command.env("PATH", programs);
    let mut daemon = Daemon::started(root, port, command);
    both_see(&daemon, "open");
    assert_eq!(daemon.logged("WITHOUT a fence"), 1);
    assert_eq!(daemon.logged("Install the package `bubblewrap`"), 1);
    assert_eq!(daemon.terminate(), Some(0));
}

/// An owner who misspells it would believe the wrong thing about their host.
#[test]
fn a_fence_that_the_config_misspells_ends_the_daemon() {
    let root = host("misspelt");
    let write = |value: Value| edit_config(&root, |config| config["gameServerFence"] = value);
    let check = || {
        let mut check = command(&root, 1);
        check.arg("--check");
        let ended = check.stderr(std::process::Stdio::null()).status().unwrap();
        ended.code()
    };
    write(json!(false));
    assert_eq!(check(), Some(0));
    // The whole host, tokens and all.
    write(json!({"write": [root]}));
    assert_eq!(check(), Some(1));
    write(json!({"tpc": true}));
    assert_eq!(check(), Some(1));
    let mut daemon = Daemon::hosting(root.clone());
    assert_eq!(daemon.ended(), Some(1));
    assert_eq!(
        daemon.logged("\"gameServerFence\""),
        1,
        "{:?}",
        daemon.log()
    );
    assert_eq!(said(&root, "instance", "seen"), "");
}
