//! One daemon with several servers: which of them it hosts, what it says about
//! those it does not, and that they do not get in each other's way.

#![cfg(unix)]

mod daemon;

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use daemon::{command, free_tcp_port, free_udp_port, instance, server_folder, signal};
use daemon::{until, Daemon};
use lerevar_core::instance_data::{build_manifest, load_order_path, scan_and_merge_load_order};
use serde_json::{json, Value};

const LOST: &str = "could not be started";

fn write_list(root: &Path, servers: Value) {
    let list = json!({"version": 1, "servers": servers});
    std::fs::write(root.join("servers.json"), list.to_string()).unwrap();
}

fn entry(name: &str) -> Value {
    json!({"name": name, "id": format!("id-of-{name}"), "displayName": format!("On {name}")})
}

/// A server's folder with a load order, whose password is its name.
fn server(root: &Path, name: &str, game_port: u16) {
    server_folder(root, name, game_port, name, true);
    scan_and_merge_load_order(&root.join(name).join("data"), &mut None).unwrap();
}

fn edit_config(root: &Path, edit: impl FnOnce(&mut Value)) {
    let path = root.join("config.json");
    let mut config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    edit(&mut config);
    std::fs::write(&path, config.to_string()).unwrap();
}

impl Daemon {
    async fn get(&self, path: &str, password: &str) -> (u16, String) {
        let address = format!("http://127.0.0.1:{}{path}", self.sync_port);
        let request = reqwest::Client::new().get(address);
        let request = request.header("x-lerevar-sync-password", password);
        let reply = request.send().await.unwrap();
        (reply.status().as_u16(), reply.text().await.unwrap())
    }

    /// Asks until `accept` holds of the answer.
    async fn get_until(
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
            assert!(begun.elapsed() < Duration::from_secs(60), "never served");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The summary of the server at `path`, once it is ready.
    async fn ready(&self, path: &str, password: &str) -> Value {
        let summary = self.get_until(path, password, |reply| reply.0 == 200).await;
        serde_json::from_str(&summary).unwrap()
    }

    fn game_servers_up(&self, server: &str) -> usize {
        self.pids_of(server, "servers").len()
    }
}

#[tokio::test]
async fn each_server_has_its_address_its_password_and_its_game_server() {
    let root = instance("several", free_udp_port(), true);
    let friday_port = free_udp_port();
    server(&root, "friday", friday_port);
    write_list(&root, json!([entry("friday")]));
    let mut daemon = Daemon::hosting(root);

    let friday = daemon.ready("/friday", "friday").await;
    assert_eq!(friday["instanceId"], "id-of-friday");
    assert_eq!(friday["instanceName"], "On friday");
    assert_eq!(friday["tes3mpServerPort"], friday_port);
    assert_eq!(daemon.ready("/", "swordfish").await["instanceId"], "host-1");
    assert_eq!(daemon.get("/friday", "swordfish").await.0, 401);
    assert_eq!(daemon.get("/", "friday").await.0, 401);

    until("both game servers are up", || {
        daemon.game_servers_up("instance") == 1 && daemon.game_servers_up("friday") == 1
    });
    // One dies and comes back, and the other never notices.
    assert!(signal("-KILL", &daemon.pids_of("friday", "starts")[0]));
    until("it is started again", || {
        daemon.game_servers_up("friday") == 2
    });
    let about_friday = daemon.logged("[friday] The TES3MP server");
    assert!(about_friday > 0);
    assert_eq!(daemon.logged("The TES3MP server"), about_friday);
    assert_eq!(daemon.pids("starts").len(), 1);
    assert!(signal("-0", &daemon.pids("servers")[0]));

    // Every line about one of them says which.
    assert_eq!(daemon.logged("[friday] Built manifest"), 1);
    assert_eq!(daemon.logged("Built manifest"), 2);
    let events = daemon.logged("process-status");
    assert_eq!(daemon.logged("[friday] process-status"), events - 1);

    assert_eq!(daemon.terminate(), Some(0));
    daemon.wait_until_no_game_server_is_left();
    let stopped = "TES3MP dedicated server stopped";
    until("both stops are logged", || daemon.logged(stopped) == 2);
    assert_eq!(daemon.logged(&format!("[friday] {stopped}")), 1);
}

#[tokio::test]
async fn a_server_that_cannot_be_hosted_holds_up_nobody() {
    let first_port = free_udp_port();
    let friday_port = free_udp_port();
    let root = instance("refused", first_port, true);
    server(&root, "low", first_port);
    server_folder(&root, "bare", free_udp_port(), "bare", true);
    server(&root, "open", free_udp_port());
    let cfg = format!("[General]\nport = {}\npassword =\n", free_udp_port());
    std::fs::write(root.join("open/tes3mp/tes3mp-server-default.cfg"), cfg).unwrap();
    server_folder(&root, "no-program", free_udp_port(), "x", false);
    scan_and_merge_load_order(&root.join("no-program/data"), &mut None).unwrap();
    server(&root, "broken", free_udp_port());
    std::fs::write(load_order_path(&root.join("broken/data")), "{").unwrap();
    server(&root, "gone", free_udp_port());
    server(&root, "friday", friday_port);
    server(&root, "unlisted", free_udp_port());
    let mut gone = entry("gone");
    gone["removedAt"] = "2026-01-01T00:00:00Z".into();
    let names = ["low", "bare", "open", "no-program", "broken"];
    let mut list: Vec<_> = names.map(entry).into();
    list.extend([gone, entry("friday"), entry("friday"), entry("admin")]);
    write_list(&root, list.into());

    let checked = command(&root, free_tcp_port())
        .arg("--check")
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    let said = String::from_utf8(checked.stdout).unwrap();
    assert_eq!(checked.status.code(), Some(0), "the rest can run: {said}");
    let line = |name: &str| {
        let begins = format!("    /{name} ");
        said.lines()
            .find(|line| line.starts_with(&begins))
            .unwrap_or_else(|| panic!("{name}: {said}"))
    };
    assert!(line("").ends_with(&format!("the first server, game port {first_port}")));
    let friday = format!("\"On friday\", game port {friday_port}");
    assert!(line("friday").ends_with(&friday), "{said}");
    assert!(line("gone").ends_with("removed"));
    for name in names {
        assert!(line(name).contains("WOULD NOT RUN"), "{said}");
    }
    assert!(!said.contains("unlisted"));

    let mut daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    for (name, why) in [
        ("low", "same game port as the first server"),
        ("bare", "no load order"),
        ("open", "needs a password"),
        ("no-program", "Could not find a TES3MP server program"),
        ("broken", "Invalid load-order.json"),
        ("friday", "same name"),
        ("admin", "answers there itself"),
    ] {
        let begins = format!("[{name}] This server could not be started");
        let log = daemon.log();
        let line = log.iter().find(|line| line.contains(&begins)).expect(name);
        assert!(line.contains(why), "{line}");
        if ["friday", "admin"].contains(&name) {
            continue;
        }
        for path in [format!("/{name}"), format!("/{name}/admin/status")] {
            let (status, said) = daemon.get(&path, name).await;
            assert_eq!(status, 503, "{path}");
            assert!(
                said.contains(LOST) && !said.contains(name_of_tmp()),
                "{said}"
            );
        }
    }
    let gone = daemon.get("/gone", "gone").await;
    let never = daemon.get("/never", "gone").await;
    assert_eq!((gone.0, never.0), (404, 404));
    assert_eq!(gone.1.replace("gone", "never"), never.1);
    assert_eq!(daemon.logged("unlisted"), 0);
    assert_eq!(daemon.terminate(), Some(0));
    for name in ["low", "open", "gone"] {
        assert!(daemon.pids_of(name, "starts").is_empty(), "{name}");
    }
}

/// A part of every path of these tests.
fn name_of_tmp() -> &'static str {
    "lerevar-daemon-"
}

/// Its owner has to see what it says, and a later release may have written it.
#[tokio::test]
async fn an_unreadable_list_costs_only_the_servers_in_it() {
    let root = instance("unreadable", free_udp_port(), true);
    let list = r#"{"version": 2, "servers": "elsewhere"}"#;
    std::fs::write(root.join("servers.json"), list).unwrap();
    let checked = command(&root, free_tcp_port())
        .arg("--check")
        .stdout(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(checked.status.code(), Some(0));
    let said = String::from_utf8(checked.stdout).unwrap();
    assert!(said.contains("servers:        UNREADABLE"), "{said}");

    let mut daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    until("the first game server is up", || {
        daemon.game_servers_up("instance") == 1
    });
    let below = daemon.get("/friday", "").await;
    assert_eq!(below.0, 503);
    assert!(below.1.contains("list of servers"), "{below:?}");
    let log = daemon.log();
    let fault = log.iter().find(|line| line.contains("servers.json"));
    assert!(fault.unwrap().contains("ERROR"), "{fault:?}");
    assert_eq!(daemon.terminate(), Some(0));
    let kept = std::fs::read_to_string(daemon.root.join("servers.json"));
    assert_eq!(kept.unwrap(), list);
}

/// Reading `friday`'s load order takes for ever here, as hashing its mods may take
/// many minutes.
#[tokio::test]
async fn a_server_that_is_being_made_ready_is_not_waited_for() {
    let root = instance("slow", free_udp_port(), true);
    server(&root, "friday", free_udp_port());
    let load_order = load_order_path(&root.join("friday/data"));
    std::fs::remove_file(&load_order).unwrap();
    let made = Command::new("mkfifo").arg(&load_order).status().unwrap();
    assert!(made.success());
    write_list(&root, json!([entry("friday")]));

    let mut daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    until("the first game server is up", || {
        daemon.game_servers_up("instance") == 1
    });
    for path in ["/friday", "/friday/manifest", "/friday/admin/status"] {
        let (status, said) = daemon.get(path, "friday").await;
        assert_eq!(status, 503, "{path}");
        assert!(said.contains("is starting"), "{said}");
    }
    assert_eq!(daemon.terminate(), Some(0));
    daemon.wait_until_no_game_server_is_left();
    assert!(daemon.pids_of("friday", "starts").is_empty());
}

#[tokio::test]
async fn what_the_daemon_is_asked_for_holds_for_every_server() {
    let root = instance("wishes", free_udp_port(), true);
    for name in ["built", "never-built"] {
        server(&root, name, free_udp_port());
    }
    server_folder(&root, "empty", free_udp_port(), "empty", false);
    std::fs::create_dir_all(root.join("empty/data/.lerevar")).unwrap();
    let empty = r#"{"version": 1, "entries": []}"#;
    std::fs::write(load_order_path(&root.join("empty/data")), empty).unwrap();
    for name in ["instance", "built", "empty"] {
        let server = root.join(name);
        let data = server.join("data");
        let order = if name == "empty" {
            lerevar_core::instance_data::load_load_order(&data).unwrap()
        } else {
            scan_and_merge_load_order(&data, &mut None).unwrap()
        };
        build_manifest("built-before", name, &server, &data, &order, &mut None).unwrap();
    }
    write_list(
        &root,
        json!([entry("never-built"), entry("built"), entry("empty")]),
    );
    let args = ["--sync-only", "--no-manifest-rebuild"];
    let mut daemon = Daemon::with_args(root, &args);

    for name in ["built", "empty"] {
        let summary = daemon.ready(&format!("/{name}"), name).await;
        assert_eq!(summary["instanceId"], "built-before", "{name}");
    }
    let (status, said) = daemon.get("/never-built", "never-built").await;
    assert_eq!(status, 503);
    assert!(said.contains(LOST), "{said}");
    assert_eq!(daemon.terminate(), Some(0));
    for name in ["instance", "built", "never-built"] {
        assert!(daemon.pids_of(name, "starts").is_empty(), "{name}");
    }
}

/// The first server's players are told where its TES3MP is from. That is of use to
/// those of another server only if it runs the same.
#[tokio::test]
async fn the_hint_at_a_tes3mp_is_for_servers_with_the_same_build() {
    let root = instance("hint", free_udp_port(), true);
    for (name, commit) in [
        ("instance", "68954091c5"),
        ("same", "68954091c5"),
        ("other", "1234567890"),
        ("unknown", ""),
    ] {
        if name != "instance" {
            server(&root, name, free_udp_port());
        }
        let resources = root.join(name).join("tes3mp/resources");
        std::fs::create_dir_all(&resources).unwrap();
        let version = format!("0.47.0\n{commit}\n");
        std::fs::write(resources.join("version"), version).unwrap();
    }
    edit_config(&root, |config| {
        config["ownedInstances"][0]["runtimeHint"] =
            json!({"kind": "githubRelease", "repo": "owner/name", "releaseId": "", "tag": "1.0"});
    });
    let names = ["same", "other", "unknown"];
    write_list(&root, names.map(entry).to_vec().into());

    let daemon = Daemon::hosting(root);
    let first = daemon.ready("/", "swordfish").await;
    assert_eq!(first["runtimeHint"]["tag"], "1.0", "{first}");
    for (name, told) in names.into_iter().zip([true, false, false]) {
        let summary = daemon.ready(&format!("/{name}"), name).await;
        assert_eq!(summary["runtimeHint"].is_object(), told, "{summary}");
    }
}

#[test]
fn ports_for_more_servers_that_are_no_range_end_the_daemon() {
    let root = instance("ports", free_udp_port(), true);
    let checked = |ports: &str| {
        edit_config(&root, |config| config["gamePorts"] = ports.into());
        let mut check = command(&root, free_tcp_port());
        let output = check.arg("--check").stdout(Stdio::piped()).output();
        let output = output.unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let (code, said) = checked("25566-25570");
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("game ports:     25566 to 25570"), "{said}");
    let (code, said) = checked("25570-25566");
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("gamePorts"), "{said}");

    let mut daemon = Daemon::hosting(root);
    assert_eq!(daemon.ended(), Some(1));
    until("the reason is logged", || daemon.logged("gamePorts") == 1);
}
