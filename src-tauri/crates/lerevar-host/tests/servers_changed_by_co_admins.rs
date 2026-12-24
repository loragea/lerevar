//! What a co-admin does to the servers of a daemon that runs: remove one, take that
//! back, and delete one for good.

#![cfg(unix)]

mod daemon;

use std::os::unix::fs::symlink;
use std::path::Path;

use daemon::{co_admin, days_ago, entry, free_udp_port, instance, left_alone_for, never_answers};
use daemon::{new_server, server, signal, until, write_list, Daemon};
use serde_json::{json, Value};

/// A host with a server beside its first one, and the token of a co-admin.
fn host_with_friday(label: &str) -> (std::path::PathBuf, String) {
    let root = instance(label, free_udp_port(), true);
    server(&root, "friday", free_udp_port());
    write_list(&root, json!([entry("friday")]));
    let ada = co_admin(&root, "ada");
    (root, ada)
}

/// An entry of a server that was removed so many days ago.
fn removed(name: &str, days: i64) -> Value {
    let mut removed = entry(name);
    removed["removedAt"] = days_ago(days).into();
    removed["createdAt"] = days_ago(days + 100).into();
    removed
}

/// A removed server that nobody has touched since.
fn removed_server(root: &Path, name: &str, days: u32) -> Value {
    server(root, name, free_udp_port());
    left_alone_for(&root.join(name), days);
    removed(name, days.into())
}

fn world(root: &Path, name: &str) -> std::path::PathBuf {
    root.join(name).join("tes3mp/server/data/world.json")
}

#[tokio::test]
async fn a_removed_server_stops_and_comes_back_as_it_was() {
    let (root, ada) = host_with_friday("removed");
    std::fs::write(world(&root, "friday"), "friday's world").unwrap();
    let mut daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    until("both game servers are up", || {
        daemon.game_servers_up("instance") == 1 && daemon.game_servers_up("friday") == 1
    });
    let running = daemon.listed(&ada, "friday").await;
    assert_eq!(running["state"], "running", "{running}");
    assert_eq!(running["gameServerRunning"], true);
    let first = daemon.listed(&ada, "").await;
    assert_eq!(
        (&first["first"], &first["state"]),
        (&true.into(), &"running".into())
    );
    assert_eq!(first["displayName"], "Host");
    assert!(first["gamePort"].is_u64(), "{first}");
    let (_, status) = daemon.ask(&ada, "GET", "/friday/admin/status").await;
    assert_eq!(status["serverName"], "friday");
    let (_, status) = daemon.ask(&ada, "GET", "/admin/status").await;
    assert_eq!(status.get("serverName"), None);

    let (code, gone) = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(code, 200, "{gone}");
    assert_eq!(
        (&gone["state"], &gone["removedBy"]),
        (&"removed".into(), &"ada".into())
    );
    assert_eq!(gone["gamePort"], running["gamePort"]);
    // It has stopped when that is answered, and its port can be had.
    for file in ["starts", "servers"] {
        let pid = &daemon.pids_of("friday", file)[0];
        until("friday's game server is gone", || !signal("-0", pid));
    }
    assert_eq!(daemon.get("/friday", "friday").await.0, 404);
    assert_eq!(daemon.ask(&ada, "GET", "/friday/admin/status").await.0, 404);
    let on_disk = daemon.list_on_disk();
    assert_eq!(on_disk["servers"][0]["removedAt"], gone["removedAt"]);
    assert_eq!(on_disk["servers"][0]["id"], "id-of-friday");
    let again = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(again, (200, daemon.listed(&ada, "friday").await));

    // As after an update of the host.
    daemon = daemon.restarted();
    daemon.ready("/", "swordfish").await;
    assert_eq!(daemon.get("/friday", "friday").await.0, 404);
    assert_eq!(daemon.listed(&ada, "friday").await["state"], "removed");
    until("the first game server is up", || {
        daemon.game_servers_up("instance") == 2
    });
    let starts = daemon.pids_of("friday", "starts").len();

    let (code, back) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/restore")
        .await;
    assert_eq!(code, 200, "{back}");
    assert_eq!(back["state"], "running");
    assert_eq!(back["gameServerRunning"], true, "{back}");
    assert_eq!(
        (&back["removedAt"], &back["removedBy"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(daemon.get("/friday", "friday").await.0, 200);
    until("friday's game is up again", || {
        daemon.pids_of("friday", "starts").len() == starts + 1
    });
    let kept = std::fs::read_to_string(world(&daemon.root, "friday")).unwrap();
    assert_eq!(kept, "friday's world");
    let entry = &daemon.list_on_disk()["servers"][0];
    assert_eq!(
        (entry.get("removedAt"), entry.get("removedBy")),
        (None, None)
    );

    // The first one never noticed, and nor did the daemon.
    assert_eq!(daemon.pids("starts").len(), 2);
    assert!(signal("-0", &daemon.pids("servers")[1]));
    assert_eq!(daemon.logged("Can no longer look after"), 0);
    assert_eq!(daemon.terminate(), Some(0));
    daemon.wait_until_no_game_server_is_left();
}

#[tokio::test]
async fn a_world_is_deleted_only_after_thirty_days() {
    let (root, ada) = host_with_friday("purged");
    let list = json!([
        entry("friday"),
        removed_server(&root, "recent", 29),
        removed_server(&root, "old", 31),
        removed_server(&root, "played", 31),
        removed_server(&root, "early", 31),
        removed("missing", 1),
    ]);
    // Somebody played there since, whatever the list says.
    std::fs::write(world(&root, "played"), "its world").unwrap();
    let mut list = list;
    list[4]["removedAt"] = days_ago(-300).into();
    write_list(&root, list);
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;

    let purge = async |name: &str| {
        let path = format!("/admin/servers/{name}/purge");
        daemon.ask(&ada, "POST", &path).await
    };
    let listed = daemon.listed(&ada, "recent").await;
    assert_eq!(listed["deletable"], false, "{listed}");
    let (code, said) = purge("recent").await;
    assert_eq!(code, 409);
    assert_eq!(said["deletableFrom"], listed["deletableFrom"]);
    assert!(said["deletableFrom"].as_str().unwrap() > days_ago(0).as_str());
    for name in ["friday", "played", "early"] {
        assert_eq!(
            daemon.listed(&ada, name).await["deletable"],
            false,
            "{name}"
        );
        let (code, said) = purge(name).await;
        assert_eq!(code, 409, "{name}: {said}");
        assert!(daemon.root.join(name).join("tes3mp").is_dir(), "{name}");
    }
    for name in ["old", "missing"] {
        assert_eq!(daemon.listed(&ada, name).await["deletable"], true, "{name}");
        let done = json!({"name": name, "note": null});
        assert_eq!(purge(name).await, (200, done));
        assert!(!daemon.root.join(name).exists());
        assert_eq!(daemon.listed(&ada, name).await, Value::Null);
        assert_eq!(purge(name).await.0, 404);
    }
    let left = daemon.list_on_disk();
    let left = left["servers"].as_array().unwrap().iter();
    let left: Vec<_> = left.map(|server| server["name"].clone()).collect();
    assert_eq!(left, ["friday", "recent", "played", "early"]);
    let making = std::fs::read_dir(daemon.root.join(".making")).unwrap();
    assert_eq!(making.count(), 0);
}

/// An owner who edits the list does not stop a server with that.
#[tokio::test]
async fn a_server_that_still_runs_is_not_deleted_whatever_the_list_says() {
    let (root, ada) = host_with_friday("still-runs");
    // Too long ago for its days to count.
    left_alone_for(&root.join("friday"), 60);
    write_list(&root, json!([entry("friday"), entry("ghost")]));
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    until("friday's game is up", || {
        daemon.game_servers_up("friday") == 1
    });
    until("ghost has failed", || {
        daemon.logged("[ghost] This server could not be started") == 1
    });
    left_alone_for(&daemon.root.join("friday"), 60);
    let friday = removed("friday", 60);
    write_list(&daemon.root, json!([friday, entry("ghost")]));
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/purge")
        .await;
    assert_eq!(code, 409, "{said}");
    assert_eq!(
        daemon.ready("/friday", "friday").await["instanceName"],
        "On friday"
    );
    // It can be removed, which stops it.
    let (code, gone) = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!((code, &gone["state"]), (200, &"removed".into()));

    // One whose folder never was, or is gone, is on the list for nothing.
    assert_eq!(daemon.listed(&ada, "ghost").await["state"], "failed");
    let (code, said) = daemon.ask(&ada, "POST", "/admin/servers/ghost/purge").await;
    assert_eq!(code, 200, "{said}");
}

/// Whoever typed the wrong name puts it right the same evening.
#[tokio::test]
async fn a_server_of_today_can_be_deleted_once_it_is_removed() {
    let (root, ada) = host_with_friday("fresh");
    let mut friday = entry("friday");
    friday["createdAt"] = days_ago(0).into();
    write_list(&root, json!([friday]));
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/purge")
        .await;
    assert_eq!(code, 409, "{said}");
    assert!(said["error"].as_str().unwrap().contains("Remove it first"));
    assert_eq!(
        daemon.ask(&ada, "DELETE", "/admin/servers/friday").await.0,
        200
    );
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/purge")
        .await;
    assert_eq!(code, 200, "{said}");
    assert!(!daemon.root.join("friday").exists());
}

/// A list that somebody has written to do harm, or by mistake.
#[tokio::test]
async fn nothing_but_a_servers_own_folder_is_ever_deleted() {
    let root = instance("hostile", free_udp_port(), true);
    let ada = co_admin(&root, "ada");
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("real")).unwrap();
    server(&elsewhere, "linked", free_udp_port());
    std::fs::create_dir_all(root.join("photos/2019")).unwrap();
    std::fs::write(root.join("photos/2019/a.jpg"), "").unwrap();
    std::fs::write(root.join("notes"), "").unwrap();
    symlink(elsewhere.join("linked"), root.join("linked")).unwrap();
    symlink("nowhere", root.join("dangling")).unwrap();

    // One that another server has its mods in, and one that has the config in it.
    let mut list = vec![removed_server(&root, "lender", 60)];
    list.push(removed_server(&root, "borrower", 60));
    std::fs::remove_dir_all(root.join("borrower/data")).unwrap();
    symlink(root.join("lender/data"), root.join("borrower/data")).unwrap();
    list.push(removed_server(&root, "holder", 60));
    std::fs::rename(root.join("config.json"), root.join("holder/config.json")).unwrap();
    symlink("holder/config.json", root.join("config.json")).unwrap();
    left_alone_for(&root, 60);

    // As if made today, since the first server is in use.
    list.push(entry("instance"));
    for time in ["createdAt", "removedAt"] {
        list.last_mut().unwrap()[time] = days_ago(0).into();
    }
    for name in [
        "photos",
        "notes",
        "linked",
        "dangling",
        "../elsewhere",
        "..",
        ".",
        "",
        ".making",
        "elsewhere/real",
        "/etc",
        "admin",
    ] {
        list.push(removed(name, 60));
    }
    let same_id = json!({"name": "twin", "id": "host-1", "displayName": "", "removedAt": 7});
    list.push(same_id);
    write_list(&root, list.into());
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;

    for (name, why) in [
        ("lender", "\"borrower\" has files in its folder"),
        ("holder", "config.json is in its folder"),
        ("instance", "is in its folder"),
        ("photos", "does not look like a server's"),
        ("notes", "does not look like a server's"),
        ("twin", "removedAt"),
    ] {
        let path = format!("/admin/servers/{name}/purge");
        let (code, said) = daemon.ask(&ada, "POST", &path).await;
        assert_eq!(code, 409, "{name}: {said}");
        assert!(
            said["error"].as_str().unwrap().contains(why),
            "{name}: {said}"
        );
    }
    for name in [
        "..%2Felsewhere",
        "%2E%2E",
        "%2E",
        "",
        ".making",
        "%2Fetc",
        "admin",
        "elsewhere",
    ] {
        for (method, below) in [("POST", "/purge"), ("POST", "/restore"), ("DELETE", "")] {
            let path = format!("/admin/servers/{name}{below}");
            let (code, said) = daemon.ask(&ada, method, &path).await;
            assert!((400..500).contains(&code), "{method} {path}: {code} {said}");
        }
    }
    for path in [
        "elsewhere/real",
        "photos/2019/a.jpg",
        "notes",
        "instance/data/ModA/a.esp",
        "lender/data/ModA/a.esp",
        "holder/config.json",
    ] {
        assert!(daemon.root.join(path).exists(), "{path}");
    }

    // Of a link the link goes.
    for name in ["linked", "dangling"] {
        let path = format!("/admin/servers/{name}/purge");
        let (code, said) = daemon.ask(&ada, "POST", &path).await;
        assert_eq!(code, 200, "{said}");
        assert!(
            said["note"].as_str().unwrap().contains("still there"),
            "{said}"
        );
        assert!(std::fs::symlink_metadata(daemon.root.join(name)).is_err());
    }
    assert!(daemon
        .root
        .join("elsewhere/linked/data/ModA/a.esp")
        .is_file());
    // And of one server with a link in it, what the link leads to stays.
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/borrower/purge")
        .await;
    assert_eq!(code, 200, "{said}");
    assert!(!daemon.root.join("borrower").exists());
    assert!(daemon.root.join("lender/data/ModA/a.esp").is_file());
}

#[tokio::test]
async fn the_first_server_cannot_be_removed() {
    let (root, ada) = host_with_friday("first-stays");
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    for (method, path) in [
        ("DELETE", "/admin/servers/"),
        ("POST", "/admin/servers//restore"),
        ("POST", "/admin/servers//purge"),
    ] {
        let (code, said) = daemon.ask(&ada, method, path).await;
        assert_eq!(code, 409, "{path}: {said}");
        assert!(said["error"].as_str().unwrap().contains("first server"));
    }
    assert_eq!(daemon.ready("/", "swordfish").await["instanceId"], "host-1");
    // Nor is there a list below another one's name.
    let (code, said) = daemon.ask(&ada, "GET", "/friday/admin/servers").await;
    assert_eq!(code, 404);
    assert!(
        said["error"].as_str().unwrap().contains("/admin/servers"),
        "{said}"
    );
}

/// Of a server that is being made ready nobody knows yet what there is to stop.
#[tokio::test]
async fn a_server_that_is_starting_cannot_be_removed() {
    let (root, ada) = host_with_friday("starting");
    never_answers(&root, "friday");
    let mut daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    let list = daemon.list_on_disk();
    for (method, below) in [("DELETE", ""), ("POST", "/restore"), ("POST", "/purge")] {
        let path = format!("/admin/servers/friday{below}");
        let (code, said) = daemon.ask(&ada, method, &path).await;
        assert_eq!(code, 409, "{path}: {said}");
        assert!(said["error"].as_str().unwrap().contains("being made ready"));
    }
    assert_eq!(daemon.listed(&ada, "friday").await["state"], "starting");
    assert_eq!(daemon.list_on_disk(), list);
    assert_eq!(daemon.terminate(), Some(0));
}

/// The daemon has until its unit's limit to end, and what it was asked for had not
/// happened yet.
#[tokio::test]
async fn a_daemon_that_ends_during_a_restore_has_restored_nothing() {
    let (root, ada) = host_with_friday("half-restored");
    write_list(&root, json!([removed("friday", 1)]));
    never_answers(&root, "friday");
    let mut daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    let list = daemon.list_on_disk();
    let restoring = {
        let request = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{}/admin/servers/friday/restore",
                daemon.sync_port
            ))
            .bearer_auth(&ada);
        tokio::spawn(request.send())
    };
    while daemon.listed(&ada, "friday").await["state"] != "starting" {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Everything else waits for its end, and the players for nothing.
    let (code, said) = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(code, 409, "{said}");
    assert_eq!(daemon.get("/friday", "friday").await.0, 503);
    assert_eq!(daemon.get("/manifest", "swordfish").await.0, 200);
    assert_eq!(daemon.terminate(), Some(0));
    assert!(restoring.await.unwrap().is_err());
    assert_eq!(daemon.list_on_disk(), list);
    assert!(daemon.pids_of("friday", "starts").is_empty());
}

/// Owners edit the list while the daemon runs.
#[tokio::test]
async fn a_server_that_an_owner_adds_starts_when_it_is_restored() {
    let (root, ada) = host_with_friday("added");
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    server(&daemon.root, "sunday", free_udp_port());
    let mut sunday = entry("sunday");
    sunday["note"] = "mine".into();
    write_list(&daemon.root, json!([entry("friday"), sunday]));

    assert_eq!(daemon.listed(&ada, "sunday").await["state"], "notStarted");
    assert_eq!(daemon.get("/sunday", "sunday").await.0, 404);
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/sunday/restore")
        .await;
    assert_eq!(code, 200, "{said}");
    assert_eq!(daemon.get("/sunday", "sunday").await.0, 200);
    assert_eq!(
        daemon.ask(&ada, "DELETE", "/admin/servers/sunday").await.0,
        200
    );
    assert_eq!(daemon.list_on_disk()["servers"][1]["note"], "mine");

    // And one that was taken off the list is not lost sight of.
    write_list(&daemon.root, json!([]));
    assert_eq!(daemon.listed(&ada, "friday").await["state"], "running");
    let (code, said) = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(code, 409, "{said}");
    assert_eq!(daemon.get("/friday", "friday").await.0, 200);
}

/// A server that could not be started is repaired and restored without a restart.
#[tokio::test]
async fn a_server_that_failed_is_restored_once_it_is_repaired() {
    let (root, ada) = host_with_friday("repaired");
    let program = root.join("friday/tes3mp/tes3mp-server");
    std::fs::rename(&program, root.join("program")).unwrap();
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    until("friday has failed", || {
        daemon.logged("[friday] This server could not be started") == 1
    });
    let failed = daemon.listed(&ada, "friday").await;
    assert_eq!(failed["state"], "failed");
    assert!(
        failed["error"].as_str().unwrap().contains("server program"),
        "{failed}"
    );
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/restore")
        .await;
    assert_eq!(code, 500, "{said}");
    assert!(
        said["error"].as_str().unwrap().contains("server program"),
        "{said}"
    );
    assert_eq!(daemon.listed(&ada, "friday").await["state"], "failed");

    std::fs::rename(daemon.root.join("program"), &program).unwrap();
    let (code, said) = daemon
        .ask(&ada, "POST", "/admin/servers/friday/restore")
        .await;
    assert_eq!(code, 200, "{said}");
    assert_eq!(daemon.get("/friday", "friday").await.0, 200);
}

/// Two would write one world.
#[tokio::test]
async fn a_second_daemon_on_the_same_folder_hosts_the_first_server_alone() {
    let (root, ada) = host_with_friday("twice");
    let mut one = Daemon::hosting(root);
    one.ready("/friday", "friday").await;
    until("friday's game is up", || one.game_servers_up("friday") == 1);
    let mut two = one.second();
    two.ready("/", "swordfish").await;
    let friday = two.get("/friday", "friday").await;
    assert_eq!(friday.0, 503, "{friday:?}");
    until("it says why", || {
        two.logged("Another lerevar-host has the servers") == 1
    });
    let (code, said) = two.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(code, 409);
    assert!(
        said["error"]
            .as_str()
            .unwrap()
            .contains("Another lerevar-host"),
        "{said}"
    );
    let monday = new_server("monday");
    let (code, said) = two.send(&ada, "POST", "/admin/servers", &monday).await;
    assert_eq!(code, 409, "{said}");
    let (_, list) = two.ask(&ada, "GET", "/admin/servers").await;
    assert_eq!(list["canMake"], false);
    assert_eq!(list["servers"].as_array().unwrap().len(), 1, "{list}");

    // The list is free as soon as the first daemon is gone, however it ends.
    assert_eq!(one.terminate(), Some(0));
    assert_eq!(two.terminate(), Some(0));
    assert_eq!(one.pids_of("friday", "starts").len(), 1);
    let after = one.second();
    after.ready("/friday", "friday").await;
}

#[tokio::test]
async fn a_list_that_cannot_be_read_is_changed_by_nobody() {
    let (root, ada) = host_with_friday("spoiled");
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    let half = r#"{"version": 1, "servers": [{"name": "friday","#;
    std::fs::write(daemon.root.join("servers.json"), half).unwrap();
    for (method, below) in [("DELETE", ""), ("POST", "/restore"), ("POST", "/purge")] {
        let path = format!("/admin/servers/friday{below}");
        let (code, said) = daemon.ask(&ada, method, &path).await;
        assert_eq!(code, 409, "{path}: {said}");
        assert!(
            said["error"].as_str().unwrap().contains("servers.json"),
            "{said}"
        );
    }
    let kept = std::fs::read_to_string(daemon.root.join("servers.json")).unwrap();
    assert_eq!(kept, half);
    assert_eq!(daemon.get("/friday", "friday").await.0, 200);
    let (code, list) = daemon.ask(&ada, "GET", "/admin/servers").await;
    assert_eq!((code, &list["canMake"]), (200, &false.into()));
    assert!(list["cannotMakeBecause"]
        .as_str()
        .unwrap()
        .contains("servers.json"));
    assert_eq!(list["servers"][1]["state"], "running", "{list}");

    // Also where it was like that from the start.
    let daemon = daemon.restarted();
    daemon.ready("/", "swordfish").await;
    let (code, said) = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(code, 409, "{said}");
    assert!(
        said["error"].as_str().unwrap().contains("list of servers"),
        "{said}"
    );
}

/// Of a daemon that was killed while it made or deleted a server.
#[tokio::test]
async fn what_was_left_half_done_is_deleted_at_the_next_start() {
    let (root, _) = host_with_friday("half-done");
    server(&root.join(".making"), "monday-1", free_udp_port());
    std::fs::create_dir(root.join("precious")).unwrap();
    std::fs::write(root.join("precious/file"), "").unwrap();
    symlink(root.join("precious"), root.join(".making/link")).unwrap();
    symlink(
        root.join("precious"),
        root.join(".making/monday-1/data/link"),
    )
    .unwrap();
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    until("nothing is left of it", || {
        std::fs::read_dir(daemon.root.join(".making"))
            .unwrap()
            .count()
            == 0
    });
    assert!(daemon.root.join("precious/file").is_file());
    assert_eq!(daemon.get("/monday", "x").await.0, 404);
}
