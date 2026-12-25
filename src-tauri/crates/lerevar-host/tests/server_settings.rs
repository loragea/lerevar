//! What a co-admin changes of a server that is there, on a daemon that runs: from when on
//! it is in force, and what is refused.

#![cfg(unix)]

mod daemon;

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use daemon::{co_admin, edit_config, entry, free_udp_port, instance, server, signal, until};
use daemon::{new_server, write_list, Daemon};
use serde_json::{json, Value};

/// Where a server's cfg is, below its own folder.
const CFG: &str = "tes3mp/tes3mp-server-default.cfg";

/// What an owner has written into friday's cfg, and what of it a co-admin does not change.
fn cfg(hostname: &str, port: u16, players: &str, password: &str) -> String {
    listed_cfg(hostname, port, players, password, true)
}

fn listed_cfg(hostname: &str, port: u16, players: &str, password: &str, listed: bool) -> String {
    format!(
        "# friday's\n[General]\nhostname = {hostname}\nport = {port}\n\
         maximumPlayers = {players} # enough for us\npassword = {password}\n\
         [Plugins]\nhome = ./server\n[MasterServer]\nenabled = {listed}\n"
    )
}

struct Host {
    root: PathBuf,
    ada: String,
    /// Friday's.
    port: u16,
}

/// A host with the server `friday` beside its first one, and the token of a co-admin.
fn host(label: &str) -> Host {
    let root = instance(label, free_udp_port(), true);
    let port = free_udp_port();
    server(&root, "friday", port);
    let of_friday = cfg("On friday", port, "4", "friday");
    std::fs::write(root.join("friday").join(CFG), of_friday).unwrap();
    write_list(&root, json!([entry("friday")]));
    let ada = co_admin(&root, "ada");
    Host { root, ada, port }
}

fn read_cfg(root: &Path, server: &str) -> String {
    std::fs::read_to_string(root.join(server).join(CFG)).unwrap()
}

/// What players are served at `path`: the password and the name that are in the manifest.
async fn told(daemon: &Daemon, path: &str, password: &str) -> (Value, Value) {
    let (code, manifest) = daemon.get(&format!("{path}/manifest"), password).await;
    assert_eq!(code, 200, "{manifest}");
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    let summary = daemon.ready(&format!("{path}/"), password).await;
    assert_eq!(summary["instanceName"], manifest["instanceName"]);
    (
        manifest["tes3mpServerPassword"].clone(),
        manifest["instanceName"].clone(),
    )
}

async fn started(daemon: &Daemon, server: &str, times: usize) {
    until("the game is started", || {
        daemon.pids_of(server, "servers").len() == times
    });
}

#[tokio::test]
async fn a_change_is_in_force_from_the_next_start_of_the_game() {
    let Host { root, ada, port } = host("changed");
    let mut daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    started(&daemon, "friday", 1).await;
    let settings = "/friday/admin/settings";
    let before = json!({
        "displayName": "On friday",
        "displayNameFixedBecause": null,
        "maxPlayers": 4,
        "hasPassword": true,
        "listedPublicly": true,
        "waitForRestart": false,
    });
    assert_eq!(daemon.ask(&ada, "GET", settings).await, (200, before));

    let change = json!({"displayName": "Friday #1", "password": "s3cret #1", "maxPlayers": 9});
    let (code, changed) = daemon.send(&ada, "POST", settings, &change).await;
    let expected = json!({
        "displayName": "Friday #1",
        "displayNameFixedBecause": null,
        "maxPlayers": 9,
        "hasPassword": true,
        "listedPublicly": true,
        "waitForRestart": true,
    });
    assert_eq!((code, &changed), (200, &expected));
    assert_eq!(daemon.ask(&ada, "GET", settings).await, (200, changed));
    let written = cfg("Friday #1", port, "9", "s3cret #1");
    assert_eq!(read_cfg(&daemon.root, "friday"), written);
    let entry = &daemon.list_on_disk()["servers"][0];
    assert_eq!(
        *entry,
        json!({"name": "friday", "id": "id-of-friday", "displayName": "Friday #1"})
    );
    assert_eq!(
        daemon.listed(&ada, "friday").await["displayName"],
        "Friday #1"
    );

    // Whoever plays stays in, and players are asked for and told what they were, also when
    // somebody applies in between.
    let old = ("friday".into(), "On friday".into());
    for _ in 0..2 {
        assert_eq!(told(&daemon, "/friday", "friday").await, old);
        let refused = daemon.get("/friday/manifest", "s3cret #1").await;
        assert_eq!(refused.0, 401);
        let (code, applied) = daemon.ask(&ada, "POST", "/friday/admin/apply").await;
        assert_eq!(code, 200, "{applied}");
    }
    assert_eq!(daemon.pids_of("friday", "starts").len(), 1);
    assert!(signal("-0", &daemon.pids_of("friday", "servers")[0]));

    let (code, said) = daemon.ask(&ada, "POST", "/friday/admin/restart").await;
    assert_eq!(code, 200, "{said}");
    started(&daemon, "friday", 2).await;
    let new = ("s3cret #1".into(), "Friday #1".into());
    assert_eq!(told(&daemon, "/friday", "s3cret #1").await, new);
    assert_eq!(daemon.get("/friday/manifest", "friday").await.0, 401);
    let (_, now) = daemon.ask(&ada, "GET", settings).await;
    assert_eq!(now["waitForRestart"], false, "{now}");

    // Somebody has to be able to tell who did it, and nobody the password.
    let by_ada = "[friday] ada changed this server: called \"Friday #1\", 9 players, another \
                  password.";
    assert_eq!(daemon.logged(by_ada), 1, "{:?}", daemon.log());
    assert_eq!(daemon.logged("s3cret"), 0);
    // The first one never noticed.
    assert_eq!(daemon.pids("starts").len(), 1);

    daemon = daemon.restarted();
    daemon.ready("/friday", "s3cret #1").await;
    assert_eq!(told(&daemon, "/friday", "s3cret #1").await, new);
}

/// A game that dies comes up with what the cfg says by then, and sync asks for the same.
#[tokio::test]
async fn a_game_that_dies_comes_up_with_the_new_password() {
    let Host { root, ada, .. } = host("died");
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    started(&daemon, "instance", 1).await;
    let before = read_cfg(&daemon.root, "instance");
    let change = json!({"password": "herring"});
    let (code, changed) = daemon.send(&ada, "POST", "/admin/settings", &change).await;
    assert_eq!((code, &changed["waitForRestart"]), (200, &true.into()));
    // Its cfg has no limit, and TES3MP's own is not for us to say.
    assert_eq!(changed["maxPlayers"], Value::Null);
    let after = read_cfg(&daemon.root, "instance");
    assert_eq!(after, before.replace("swordfish", "herring"));
    assert_eq!(daemon.get("/manifest", "swordfish").await.0, 200);

    assert!(signal("-KILL", &daemon.pids("servers")[0]));
    started(&daemon, "instance", 2).await;
    assert_eq!(told(&daemon, "", "herring").await.0, "herring");
    assert_eq!(daemon.get("/manifest", "swordfish").await.0, 401);
    let (_, now) = daemon.ask(&ada, "GET", "/admin/settings").await;
    assert_eq!(now["waitForRestart"], false, "{now}");
    let by_ada = "ada changed the first server: another password.";
    assert_eq!(daemon.logged(by_ada), 1, "{:?}", daemon.log());
}

/// Each is refused with nothing changed.
#[tokio::test]
async fn what_cannot_be_changed_is_refused() {
    let Host { root, ada, port } = host("refused");
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    daemon.ready("/friday", "friday").await;
    let list = daemon.list_on_disk();
    let long = "a".repeat(129);
    let secret = json!("s3cret");
    for (wrong, why) in [
        (json!({}), "one or more"),
        (json!({"password": null}), "one or more"),
        (json!([]), "one or more"),
        // The address and the port are the owner's.
        (json!({"maxPlayers": 5, "name": "sunday"}), "nothing else"),
        (json!({"maxPlayers": 5, "port": 25565}), "nothing else"),
        (json!({"listedPublicly": "yes"}), "true or false"),
        // What is wrong with these would have the password in it.
        (json!({"maxPlayers": secret}), "maxPlayers"),
        (json!({"s3cret": 1}), "nothing else"),
        (json!({"password": ["s3cret"]}), "password"),
        (json!({"password": ""}), "needs a password"),
        (json!({"password": "blankpassword"}), "needs a password"),
        (json!({"password": "s3cret "}), "password begins or ends"),
        (
            json!({"password": "s3cret\nport = 1"}),
            "password has a character",
        ),
        (json!({"password": long}), "password is longer"),
        (json!({"displayName": ""}), "display name"),
        (json!({"displayName": "a\r[Plugins]"}), "display name has"),
        (json!({"displayName": long}), "display name is longer"),
        (json!({"maxPlayers": 0}), "1 to 1000"),
        (json!({"maxPlayers": 1001}), "1 to 1000"),
        (json!({"password": "s3cret", "maxPlayers": 0}), "1 to 1000"),
    ] {
        for path in ["/admin/settings", "/friday/admin/settings"] {
            let (code, said) = daemon.send(&ada, "POST", path, &wrong).await;
            assert_eq!(code, 400, "{wrong}: {said}");
            let said = said["error"].as_str().unwrap();
            assert!(said.contains(why), "{wrong}: {said}");
            assert!(!said.contains("s3cret"), "{said}");
        }
    }

    // The first one's name is the owner's, and the rest is not done without it.
    let (_, first) = daemon.ask(&ada, "GET", "/admin/settings").await;
    assert_eq!(first["displayName"], "Host");
    let why = first["displayNameFixedBecause"].as_str().unwrap();
    assert!(why.contains("config.json"), "{why}");
    let renamed = json!({"displayName": "Mine", "password": "s3cret"});
    let (code, said) = daemon.send(&ada, "POST", "/admin/settings", &renamed).await;
    assert_eq!(code, 409, "{said}");
    assert!(said["error"].as_str().unwrap().contains(why), "{said}");

    assert!(read_cfg(&daemon.root, "instance").contains("password = swordfish\n"));
    let of_friday = cfg("On friday", port, "4", "friday");
    assert_eq!(read_cfg(&daemon.root, "friday"), of_friday);
    assert_eq!(daemon.list_on_disk(), list);

    // A cfg that cannot be written, and one that cannot be read.
    let file = daemon.root.join("friday").join(CFG);
    let mode = std::fs::Permissions::from_mode;
    std::fs::set_permissions(&file, mode(0o444)).unwrap();
    let renamed = json!({"displayName": "Friday #1"});
    let path = "/friday/admin/settings";
    let failed = async |method: &str, why: &str| {
        let (code, said) = daemon.send(&ada, method, path, &renamed).await;
        assert_eq!(code, 500, "{said}");
        let said = said["error"].as_str().unwrap();
        assert!(said.contains(why), "{said}");
        // Where it is on the host is in the log.
        assert!(!said.contains(daemon.root.to_str().unwrap()), "{said}");
    };
    failed("POST", "cannot write").await;
    assert_eq!(daemon.list_on_disk(), list);
    assert_eq!(told(&daemon, "/friday", "friday").await.1, "On friday");
    std::fs::remove_file(&file).unwrap();
    failed("GET", "cannot read").await;

    let gone = daemon.ask(&ada, "DELETE", "/admin/servers/friday").await;
    assert_eq!(gone.0, 200);
    for method in ["GET", "POST"] {
        assert_eq!(daemon.send(&ada, method, path, &renamed).await.0, 404);
    }
    assert_eq!(daemon.logged("s3cret"), 0);
}

/// What else the change does not name stays, as in one from an app that is older than this.
#[tokio::test]
async fn whether_a_server_is_listed_publicly_can_be_changed() {
    let Host { root, ada, port } = host("listed");
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    started(&daemon, "friday", 1).await;
    let path = "/friday/admin/settings";
    let change = async |change: Value| daemon.send(&ada, "POST", path, &change).await;
    let of_friday = |players: &str, password: &str, listed: bool| {
        listed_cfg("On friday", port, players, password, listed)
    };

    let (code, now) = change(json!({"listedPublicly": false})).await;
    assert_eq!((code, &now["listedPublicly"]), (200, &false.into()));
    assert_eq!(now["waitForRestart"], true, "{now}");
    let written = read_cfg(&daemon.root, "friday");
    assert_eq!(written, of_friday("4", "friday", false));
    assert_eq!(
        daemon.logged("ada changed this server: not listed publicly."),
        1
    );
    let (_, now) = change(json!({"maxPlayers": 5})).await;
    assert_eq!(now["listedPublicly"], false, "{now}");

    // Strangers could join one without a password.
    let open = of_friday("5", "", false);
    std::fs::write(daemon.root.join("friday").join(CFG), &open).unwrap();
    let (code, said) = change(json!({"listedPublicly": true})).await;
    assert_eq!(code, 409, "{said}");
    let said = said["error"].as_str().unwrap();
    assert!(said.contains("needs a password"), "{said}");
    assert_eq!(read_cfg(&daemon.root, "friday"), open);
    let (code, now) = change(json!({"listedPublicly": true, "password": "herring"})).await;
    assert_eq!((code, &now["listedPublicly"]), (200, &true.into()));
    let written = read_cfg(&daemon.root, "friday");
    assert_eq!(written, of_friday("5", "herring", true));
}

/// There is no start of a game to wait for. An open server is the owner's to allow.
#[tokio::test]
async fn without_a_game_a_change_is_in_force_at_once() {
    let Host { root, ada, .. } = host("mods-only");
    edit_config(&root, |config| {
        config["allowServersWithoutPassword"] = true.into();
    });
    let daemon = Daemon::with_args(root, &["--sync-only"]);
    daemon.ready("/friday", "friday").await;
    let path = "/friday/admin/settings";
    let change = json!({"password": "herring", "displayName": "Friday #1"});
    let (code, changed) = daemon.send(&ada, "POST", path, &change).await;
    assert_eq!((code, &changed["waitForRestart"]), (200, &false.into()));
    assert_eq!(daemon.get("/friday/manifest", "friday").await.0, 401);
    let new = ("herring".into(), "Friday #1".into());
    assert_eq!(told(&daemon, "/friday", "herring").await, new);
    assert_eq!(daemon.logged("another password. In force now"), 1);

    // The one that was not asked for stays.
    let change = json!({"maxPlayers": 5});
    assert_eq!(daemon.send(&ada, "POST", path, &change).await.0, 200);
    assert_eq!(told(&daemon, "/friday", "herring").await, new);

    let (code, open) = daemon
        .send(&ada, "POST", path, &json!({"password": ""}))
        .await;
    assert_eq!((code, &open["hasPassword"]), (200, &false.into()));
    assert_eq!(daemon.get("/friday/manifest", "").await.0, 200);
    assert_eq!(daemon.logged("no password. In force now"), 1);
}

/// An owner has replaced a password that leaked, and a co-admin changes something else.
#[tokio::test]
async fn without_a_game_the_owners_new_password_is_in_force_with_the_next_change() {
    let Host { root, ada, port } = host("leaked");
    let daemon = Daemon::with_args(root, &["--sync-only"]);
    daemon.ready("/friday", "friday").await;
    let file = daemon.root.join("friday").join(CFG);
    let path = "/friday/admin/settings";
    std::fs::write(&file, cfg("On friday", port, "4", "herring")).unwrap();
    let change = json!({"maxPlayers": 9});
    let (code, said) = daemon.send(&ada, "POST", path, &change).await;
    assert_eq!(code, 200, "{said}");
    assert_eq!(daemon.get("/friday/manifest", "friday").await.0, 401);
    assert_eq!(told(&daemon, "/friday", "herring").await.0, "herring");

    // Without one the server would be open from now on, and nothing is changed.
    let none = cfg("On friday", port, "9", "");
    std::fs::write(&file, &none).unwrap();
    let change = json!({"maxPlayers": 5});
    let (code, said) = daemon.send(&ada, "POST", path, &change).await;
    assert_eq!(code, 409, "{said}");
    let said = said["error"].as_str().unwrap();
    assert!(said.contains("needs a password"), "{said}");
    assert_eq!(read_cfg(&daemon.root, "friday"), none);
    assert_eq!(daemon.get("/friday/manifest", "").await.0, 401);
    let change = json!({"maxPlayers": 5, "password": "salmon"});
    assert_eq!(daemon.send(&ada, "POST", path, &change).await.0, 200);
    assert_eq!(told(&daemon, "/friday", "salmon").await.0, "salmon");
}

/// What an owner writes into the cfg shows as well, and a cfg behind a link stays there.
#[tokio::test]
async fn an_owners_own_change_waits_for_a_restart_too() {
    let Host { root, ada, port } = host("owner");
    let kept = root.join("friday.cfg");
    let file = root.join("friday").join(CFG);
    std::fs::rename(&file, &kept).unwrap();
    symlink(&kept, &file).unwrap();
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    started(&daemon, "friday", 1).await;
    let path = "/friday/admin/settings";
    let waits = async || {
        let (code, now) = daemon.ask(&ada, "GET", path).await;
        assert_eq!(code, 200, "{now}");
        now["waitForRestart"].as_bool().unwrap()
    };
    assert!(!waits().await);
    for (hostname, players, password) in [
        ("Of the owner", "4", "friday"),
        ("On friday", "5", "friday"),
        ("On friday", "4", "of the owner"),
    ] {
        std::fs::write(&kept, cfg(hostname, port, players, password)).unwrap();
        assert!(waits().await, "{hostname} {players} {password}");
    }
    std::fs::write(&kept, cfg("On friday", port, "4", "friday")).unwrap();
    assert!(!waits().await);

    let change = json!({"maxPlayers": 9});
    assert_eq!(daemon.send(&ada, "POST", path, &change).await.0, 200);
    assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink());
    let written = std::fs::read_to_string(&kept).unwrap();
    assert_eq!(written, cfg("On friday", port, "9", "friday"));
}

/// The list is where a server's name is, whoever writes it there.
#[tokio::test]
async fn a_name_that_the_owner_changes_in_the_list_counts_from_the_next_start_too() {
    let Host { root, ada, .. } = host("owners-name");
    let daemon = Daemon::hosting(root);
    daemon.ready("/friday", "friday").await;
    started(&daemon, "friday", 1).await;
    let mut renamed = entry("friday");
    renamed["displayName"] = "Of the owner".into();
    write_list(&daemon.root, json!([renamed]));

    let path = "/friday/admin/settings";
    let (_, now) = daemon.ask(&ada, "GET", path).await;
    assert_eq!(now["displayName"], "Of the owner");
    assert_eq!(now["waitForRestart"], true);
    assert_eq!(told(&daemon, "/friday", "friday").await.1, "On friday");

    let (code, said) = daemon.ask(&ada, "POST", "/friday/admin/restart").await;
    assert_eq!(code, 200, "{said}");
    started(&daemon, "friday", 2).await;
    assert_eq!(told(&daemon, "/friday", "friday").await.1, "Of the owner");
    let (_, now) = daemon.ask(&ada, "GET", path).await;
    assert_eq!(now["waitForRestart"], false, "{now}");

    // A list that cannot be read has no other name for it.
    std::fs::write(daemon.root.join("servers.json"), "{").unwrap();
    let (code, said) = daemon.ask(&ada, "POST", "/friday/admin/restart").await;
    assert_eq!(code, 200, "{said}");
    started(&daemon, "friday", 3).await;
    assert_eq!(told(&daemon, "/friday", "friday").await.1, "Of the owner");
    let (_, now) = daemon.ask(&ada, "GET", path).await;
    assert_eq!(now["displayName"], "Of the owner");
    assert_ne!(now["displayNameFixedBecause"], Value::Null);
}

/// It may have a password in it, which is no other server's.
#[tokio::test]
async fn what_a_killed_host_left_beside_a_cfg_is_deleted_and_not_copied() {
    let Host { root, ada, port } = host("left-beside");
    let to = free_udp_port();
    edit_config(&root, |config| {
        config["gamePorts"] = format!("{to}-{to}").into()
    });
    let id = "8a1f0c52-6d0e-4a55-9f0b-3f1c5a2b7d10";
    let left = |server: &str| root.join(server).join(format!("{CFG}.{id}.tmp"));
    let (first, linked) = (left("instance"), root.join(format!("friday.cfg.{id}.tmp")));
    // The write is beside what a link leads to.
    std::fs::rename(root.join("friday").join(CFG), root.join("friday.cfg")).unwrap();
    symlink(root.join("friday.cfg"), root.join("friday").join(CFG)).unwrap();
    let own = root.join("instance").join(format!("{CFG}.before.tmp"));
    for file in [&first, &linked, &own] {
        std::fs::write(file, "password = s3cret\n").unwrap();
    }
    let daemon = Daemon::hosting(root.clone());
    daemon.ready("/friday", "friday").await;
    assert!(!first.exists() && !linked.exists());
    assert!(own.exists());
    assert_eq!(
        read_cfg(&root, "friday"),
        cfg("On friday", port, "4", "friday")
    );

    std::fs::write(&first, "password = s3cret\n").unwrap();
    let monday = new_server("monday");
    let (code, said) = daemon.send(&ada, "POST", "/admin/servers", &monday).await;
    assert_eq!(code, 201, "{said}");
    assert!(root.join("monday").join(CFG).exists());
    assert!(!left("monday").exists());
    // Nor was it there to be deleted.
    assert_eq!(daemon.logged("left behind"), 2);
}

/// A host was stopped when the list had the new name and the cfg the old one.
#[tokio::test]
async fn a_renaming_that_was_cut_short_is_finished_when_the_host_starts() {
    let Host { root, ada, port } = host("cut-short");
    let of_sunday = free_udp_port();
    server(&root, "sunday", of_sunday);
    let of_the_owner = cfg("Of the owner", of_sunday, "4", "sunday");
    std::fs::write(root.join("sunday").join(CFG), &of_the_owner).unwrap();
    let renamed = |name: &str, to: &str| {
        let mut entry = entry(name);
        entry["displayName"] = to.into();
        entry["renamedFrom"] = format!("On {name}").into();
        entry
    };
    let list = json!([
        renamed("friday", "Friday #1"),
        renamed("sunday", "Sunday #1")
    ]);
    write_list(&root, list);
    let daemon = Daemon::with_args(root, &["--sync-only"]);
    daemon.ready("/friday", "friday").await;
    assert_eq!(told(&daemon, "/friday", "friday").await.1, "Friday #1");
    let finished = cfg("Friday #1", port, "4", "friday");
    assert_eq!(read_cfg(&daemon.root, "friday"), finished);
    daemon.ready("/sunday", "sunday").await;
    // The owner has given it another one since.
    assert_eq!(read_cfg(&daemon.root, "sunday"), of_the_owner);
    let list = daemon.list_on_disk();
    for (at, name) in ["Friday #1", "Sunday #1"].into_iter().enumerate() {
        assert_eq!(list["servers"][at]["displayName"], name);
        assert_eq!(list["servers"][at].get("renamedFrom"), None, "{list}");
    }
    let (_, now) = daemon.ask(&ada, "GET", "/friday/admin/settings").await;
    assert_eq!(now["displayName"], "Friday #1");
}

/// The host was stopped in the middle, and the server was removed before it ran again.
#[tokio::test]
async fn a_renaming_that_was_cut_short_is_finished_when_the_server_is_restored() {
    let Host { root, ada, port } = host("cut-short-removed");
    let mut removed = entry("friday");
    removed["displayName"] = "Friday #1".into();
    removed["renamedFrom"] = "On friday".into();
    removed["removedAt"] = "2026-05-31T18:00:00Z".into();
    write_list(&root, json!([removed]));
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    let old = cfg("On friday", port, "4", "friday");
    assert_eq!(read_cfg(&daemon.root, "friday"), old);

    let restore = "/admin/servers/friday/restore";
    let (code, said) = daemon.ask(&ada, "POST", restore).await;
    assert_eq!(code, 200, "{said}");
    let finished = cfg("Friday #1", port, "4", "friday");
    assert_eq!(read_cfg(&daemon.root, "friday"), finished);
    let friday = json!({"name": "friday", "id": "id-of-friday", "displayName": "Friday #1"});
    assert_eq!(daemon.list_on_disk()["servers"][0], friday);
}
