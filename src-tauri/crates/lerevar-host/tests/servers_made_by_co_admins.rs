//! What a co-admin gets who makes a server on a daemon that runs, and what is left
//! when that fails.

#![cfg(unix)]

mod daemon;

use std::ops::RangeInclusive;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use daemon::{co_admin, days_ago, edit_config, entry, free_udp_port, free_udp_ports, instance};
use daemon::{new_server, server, signal, until, write_list, Daemon};
use lerevar_core::admin_client::AdminClient;
use lerevar_core::instance_data::{load_order_path, manifest_path, scan_and_merge_load_order};
use lerevar_core::instance_settings::instance_settings_path;
use serde_json::{json, Value};

const SERVERS: &str = "/admin/servers";

/// A host with one server, some ports for more, and the token of a co-admin.
fn host(label: &str, ports: u16) -> (PathBuf, String, RangeInclusive<u16>) {
    let root = instance(label, free_udp_port(), true);
    let ports = free_udp_ports(ports);
    let range = format!("{}-{}", ports.start(), ports.end());
    edit_config(&root, |config| config["gamePorts"] = range.into());
    let ada = co_admin(&root, "ada");
    (root, ada, ports)
}

/// `new` with some fields changed.
fn with(mut new: Value, fields: Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        new[key] = value.clone();
    }
    new
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// What there is in the host's folder, and in the one for servers that are not whole.
fn beside(root: &Path) -> Vec<String> {
    let names = |folder: PathBuf| {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path().display().to_string())
    };
    let mut all: Vec<_> = names(root.into())
        .chain(names(root.join(".making")))
        .collect();
    all.sort();
    all
}

/// The files below `folder` that have `words` in them.
fn having(folder: &Path, words: &str) -> Vec<String> {
    let mut grep = Command::new("grep");
    let found = grep
        .args(["-rlF", "--", words])
        .arg(folder)
        .output()
        .unwrap();
    let found = String::from_utf8(found.stdout).unwrap();
    let shown = format!("{}/", folder.display());
    let mut found: Vec<_> = found.lines().map(|line| line.replace(&shown, "")).collect();
    found.sort();
    found
}

#[tokio::test]
async fn a_co_admin_makes_a_server_that_is_there_after_a_restart() {
    let (root, ada, ports) = host("made", 3);
    let cfg = "[General]\nhostname = First\nport = 1\nmaximumPlayers = 3\npassword = swordfish\n\
               [Plugins]\nhome = ./server\n[MasterServer]\nenabled = true\n";
    let port = free_udp_port();
    let cfg = cfg.replace("port = 1\n", &format!("port = {port}\n"));
    write(&root, "instance/tes3mp/tes3mp-server-default.cfg", &cfg);
    let client = "[General]\ndestinationAddress = 127.0.0.1\nport = 1\npassword = swordfish\n";
    write(&root, "instance/tes3mp/tes3mp-client-default.cfg", client);
    let world = "instance/tes3mp/server/data";
    for part in ["cell", "custom", "map", "player", "recordstore", "world"] {
        write(
            &root,
            &format!("{world}/{part}/first.json"),
            "the world of the first",
        );
    }
    write(
        &root,
        &format!("{world}/database.db"),
        "the world of the first",
    );
    let bans = r#"{"playerNames":["mallory"],"ipAddresses":[]}"#;
    write(&root, &format!("{world}/banlist.json"), bans);
    // What scripts keep there besides, and what one could have put there to get at the
    // tokens of the co-admins.
    write(&root, &format!("{world}/scores/all.json"), "{}");
    let admins = root.join("instance/data/.lerevar/admins.json");
    assert!(admins.is_file());
    for link in ["notes.json", "scores/notes.json", "cell/notes.json"] {
        symlink(&admins, root.join(world).join(link)).unwrap();
    }
    write(
        &root,
        "instance/tes3mp/server/scripts/custom/own.lua",
        "-- own",
    );
    let page = r#"{"address": "https://example.org/tes3mp"}"#;
    write(
        &root,
        "instance/data/.lerevar/tes3mp-download-page.json",
        page,
    );
    write(&root, "instance/data/.lerevar/staging/Later/later.esp", "");
    let settings = r#"{"version": 1, "tes3mpGameSettings": [],
        "openmwCfgOverrides": ["groundcover=grass.esp"]}"#;
    write(
        &root,
        "instance/data/.lerevar/instance-settings.json",
        settings,
    );

    let mut daemon = Daemon::hosting(root);
    let first = daemon.ready("/", "swordfish").await;
    until("the first game is up", || {
        daemon.game_servers_up("instance") == 1
    });
    let new = with(
        new_server("friday"),
        json!({"displayName": "Friday, 8 o'clock #1", "password": "s3cret #1"}),
    );
    let (code, made) = daemon.send(&ada, "POST", SERVERS, &new).await;
    assert_eq!(code, 201, "{made}");
    assert_eq!(made, daemon.listed(&ada, "friday").await);
    let expected: [(&str, Value); 6] = [
        ("state", "running".into()),
        ("displayName", "Friday, 8 o'clock #1".into()),
        ("createdBy", "ada".into()),
        ("gamePort", (*ports.start()).into()),
        ("gameServerRunning", true.into()),
        ("first", false.into()),
    ];
    for (key, value) in expected {
        assert_eq!(made[key], value, "{key}: {made}");
    }

    // It has the first one's mods, scripts and settings, and none of its world.
    let friday = daemon.ready("/friday", "s3cret #1").await;
    assert_eq!(friday["instanceName"], "Friday, 8 o'clock #1");
    assert_eq!(friday["tes3mpServerPort"], *ports.start());
    assert_eq!(friday["tes3mpDownloadPage"], first["tes3mpDownloadPage"]);
    assert_eq!(daemon.get("/friday", "swordfish").await.0, 401);
    let packages = async |path: &str, password: &str| {
        let manifest: Value = serde_json::from_str(&daemon.get(path, password).await.1).unwrap();
        manifest["packages"].clone()
    };
    let of_the_first = packages("/manifest", "swordfish").await;
    assert_eq!(of_the_first.as_array().unwrap().len(), 1);
    assert_eq!(
        packages("/friday/manifest", "s3cret #1").await,
        of_the_first
    );
    let friday = daemon.root.join("friday");
    assert_eq!(having(&friday, "the world of the first"), [""; 0]);
    let data = friday.join("tes3mp/server/data");
    let names = |folder: PathBuf| {
        let entries = std::fs::read_dir(folder).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    };
    let parts = ["cell", "custom", "map", "player", "recordstore", "world"];
    let mut expected = [&["banlist.json", "requiredDataFiles.json"], &parts[..]].concat();
    expected.sort();
    assert_eq!(names(data.clone()), expected);
    for part in parts {
        let mut there = names(data.join(part));
        // Which the game of these tests has written since.
        there.retain(|name| part != "world" || !["servers", "starts"].contains(&name.as_str()));
        assert_eq!(there, [""; 0], "{part}");
    }
    let its_bans = std::fs::read_to_string(data.join("banlist.json")).unwrap();
    assert_eq!(its_bans, bans);
    assert!(friday
        .join("tes3mp/server/scripts/custom/own.lua")
        .is_file());
    let settings = friday.join("data/.lerevar/instance-settings.json");
    assert!(std::fs::read_to_string(settings)
        .unwrap()
        .contains("groundcover=grass.esp"));
    for left_out in ["admins.json", "staging"] {
        assert!(!friday.join("data/.lerevar").join(left_out).exists());
    }
    let cfg = std::fs::read_to_string(friday.join("tes3mp/tes3mp-server-default.cfg")).unwrap();
    let port = ports.start();
    assert_eq!(
        cfg,
        format!(
            "[General]\nhostname = Friday, 8 o'clock #1\nport = {port}\nmaximumPlayers = 7\n\
             password = s3cret #1\n[Plugins]\nhome = ./server\n[MasterServer]\nenabled = false\n"
        )
    );

    // Its password is where a server's always is, and nowhere else.
    assert_eq!(
        having(&daemon.root, "s3cret"),
        [
            "friday/data/.lerevar/manifest.json",
            "friday/tes3mp/tes3mp-server-default.cfg"
        ]
    );
    assert!(!made.to_string().contains("s3cret"));
    assert_eq!(daemon.logged("s3cret"), 0);
    assert_eq!(having(&friday, "swordfish"), [""; 0]);
    assert_eq!(having(&friday, ".making"), [""; 0]);
    assert_eq!(
        daemon.list_on_disk()["servers"].as_array().unwrap().len(),
        1
    );

    // Its co-admins are those of the host, and the first one never noticed.
    assert_eq!(daemon.ask(&ada, "GET", "/friday/admin/status").await.0, 200);
    assert_eq!(daemon.pids("starts").len(), 1);
    daemon = daemon.restarted();
    daemon.ready("/friday", "s3cret #1").await;
    until("friday's game is up again", || {
        daemon.game_servers_up("friday") == 2
    });
    assert_eq!(daemon.listed(&ada, "friday").await, made);
    assert_eq!(daemon.terminate(), Some(0));
}

#[tokio::test]
async fn a_new_server_gets_the_lowest_port_that_nobody_has() {
    let (root, ada, ports) = host("ports", 5);
    let port = |at: usize| ports.clone().nth(at).unwrap();
    // One that an owner has listed, one that was removed, and another program's.
    server(&root, "listed", port(0));
    server(&root, "removed", port(1));
    let mut removed = entry("removed");
    removed["removedAt"] = days_ago(1).into();
    write_list(&root, json!([entry("listed"), removed]));
    let _other = std::net::UdpSocket::bind(("0.0.0.0", port(2))).unwrap();
    let daemon = Daemon::hosting(root);
    daemon.ready("/listed", "listed").await;

    let make = async |name: &str| daemon.send(&ada, "POST", SERVERS, &new_server(name)).await;
    assert_eq!(make("one").await.1["gamePort"], port(3));
    assert_eq!(make("two").await.1["gamePort"], port(4));
    let (code, said) = make("three").await;
    assert_eq!(code, 409);
    let why = said["error"].as_str().unwrap();
    assert!(why.contains("Other programs"), "{why}");
    drop(_other);
    assert_eq!(make("three").await.1["gamePort"], port(2));
    let (code, said) = make("four").await;
    assert_eq!(code, 409);
    let (_, list) = daemon.ask(&ada, "GET", SERVERS).await;
    assert_eq!(
        (&list["canMake"], &list["cannotMakeBecause"]),
        (&false.into(), &said["error"])
    );

    // Deleting one of today frees its port and its name.
    for (method, below) in [("DELETE", ""), ("POST", "/purge")] {
        let path = format!("{SERVERS}/one{below}");
        let (code, said) = daemon.ask(&ada, method, &path).await;
        assert_eq!(code, 200, "{said}");
    }
    let (code, five) = make("five").await;
    assert_eq!((code, &five["gamePort"]), (201, &port(3).into()));
    // One that is removed keeps its port.
    let path = format!("{SERVERS}/five");
    assert_eq!(daemon.ask(&ada, "DELETE", &path).await.0, 200);
    assert_eq!(make("one").await.0, 409);
}

/// Each is refused before anything is written.
#[tokio::test]
async fn what_cannot_be_made_is_refused_and_leaves_nothing() {
    let (root, ada, _) = host("refused", 2);
    std::fs::create_dir(root.join("Photos")).unwrap();
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    let before = beside(&daemon.root);

    let new = || new_server("friday");
    let long = "a".repeat(129);
    let secret = json!("s3cret");
    for (wrong, code, why) in [
        (json!({"name": "Friday"}), 400, "a-z"),
        (json!({"name": "../friday"}), 400, "a-z"),
        (json!({"name": ".making"}), 400, "a-z"),
        (json!({"name": ""}), 400, "a-z"),
        (json!({"name": "manifest"}), 400, "manifest"),
        (json!({"name": "instance"}), 409, "taken"),
        (json!({"name": "photos"}), 409, "taken"),
        (json!({"password": ""}), 400, "needs a password"),
        (
            json!({"password": "blankpassword"}),
            400,
            "needs a password",
        ),
        (json!({"password": " a"}), 400, "password begins or ends"),
        (
            json!({"password": "a\nport = 1"}),
            400,
            "password has a character",
        ),
        (json!({"password": long}), 400, "password is longer"),
        (json!({"displayName": ""}), 400, "display name"),
        (json!({"displayName": "a "}), 400, "display name begins"),
        (
            json!({"displayName": "a\r[Plugins]"}),
            400,
            "display name has",
        ),
        (json!({"displayName": long}), 400, "display name is longer"),
        (json!({"maxPlayers": 0}), 400, "1 to 1000"),
        (json!({"maxPlayers": 1001}), 400, "1 to 1000"),
        (json!({"copyOf": "sunday"}), 409, "no server \"sunday\""),
        (json!({"copyOf": "../instance"}), 409, "no server"),
        // What an owner has to do is not for a co-admin to try.
        (json!({"port": 25565}), 400, "nothing else"),
        (json!({"listed": true}), 400, "nothing else"),
        // What is wrong with these would have the password in it.
        (json!({"maxPlayers": secret}), 400, "maxPlayers"),
        (json!({"withMods": secret}), 400, "withMods"),
        (json!({"s3cret": 1}), 400, "nothing else"),
    ] {
        let (status, said) = daemon
            .send(&ada, "POST", SERVERS, &with(new(), wrong.clone()))
            .await;
        assert_eq!(status, code, "{wrong}: {said}");
        let said = said["error"].as_str().unwrap();
        assert!(said.contains(why), "{wrong}: {said}");
        assert!(!said.contains("s3cret"), "{said}");
    }

    // What is wrong with the server that is copied.
    let instance = daemon.root.join("instance");
    let cfg = instance.join("tes3mp/tes3mp-server-default.cfg");
    let sound = std::fs::read_to_string(&cfg).unwrap();
    let refused = async |code: u16, why: &str| {
        let (status, said) = daemon.send(&ada, "POST", SERVERS, &new()).await;
        assert_eq!(status, code, "{why}: {said}");
        let said = said["error"].as_str().unwrap();
        assert!(said.contains(why), "{said}");
        assert!(!said.contains(&daemon.root.display().to_string()), "{said}");
    };
    for home in ["/srv/world", "../server", "server/../../world"] {
        std::fs::write(&cfg, format!("{sound}[Plugins]\nhome = {home}\n")).unwrap();
        refused(409, "outside its own folder").await;
    }
    std::fs::write(&cfg, &sound).unwrap();
    let load_order = load_order_path(&instance.join("data"));
    let listed = std::fs::read_to_string(&load_order).unwrap();
    for outside in ["/srv/mods/ModA", "../../elsewhere"] {
        let entry = format!("\"relativeDir\": \"{outside}\"");
        let changed = listed.replace("\"relativeDir\": \"ModA\"", &entry);
        assert_ne!(changed, listed);
        std::fs::write(&load_order, changed).unwrap();
        refused(409, "is not in the folder").await;
    }
    std::fs::write(&load_order, &listed).unwrap();
    let link = instance.join("data/ModA/textures");
    symlink("/nowhere/textures", &link).unwrap();
    refused(409, "leads nowhere").await;
    assert_eq!(daemon.logged(&format!("{}", link.display())), 1);
    std::fs::remove_file(&link).unwrap();
    // Nobody would notice that a new server has no bans.
    let bans = instance.join("tes3mp/server/data/banlist.json");
    let _ = std::fs::remove_file(&bans);
    symlink(load_order, &bans).unwrap();
    refused(409, "cannot read the ban list").await;
    std::fs::remove_file(&bans).unwrap();
    // It has no blocks on the disk, and nobody hashes it.
    let huge = instance.join("data/Unlisted/huge.bsa");
    write(&instance, "data/Unlisted/huge.bsa", "");
    let file = std::fs::File::options().write(true).open(&huge).unwrap();
    file.set_len(8 << 40).unwrap();
    refused(507, "no room").await;
    std::fs::remove_file(&huge).unwrap();

    assert_eq!(beside(&daemon.root), before);
    assert_eq!(daemon.get("/friday", "friday").await, (404, String::new()));
    let (code, said) = daemon.send(&ada, "POST", SERVERS, &new()).await;
    assert_eq!(code, 201, "{said}");
    // TES3MP does not start without a list, and the other server had none.
    let bans = daemon.root.join("friday/tes3mp/server/data/banlist.json");
    let bans: Value = serde_json::from_slice(&std::fs::read(bans).unwrap()).unwrap();
    assert_eq!(bans, json!({"playerNames": [], "ipAddresses": []}));
    // And now that it is there, its name is taken in any spelling.
    let (code, _) = daemon.send(&ada, "POST", SERVERS, &new()).await;
    assert_eq!(code, 409);
    let removed = daemon
        .ask(&ada, "DELETE", &format!("{SERVERS}/friday"))
        .await;
    assert_eq!(removed.0, 200);
    let (code, said) = daemon.send(&ada, "POST", SERVERS, &new()).await;
    assert_eq!(code, 409);
    assert!(
        said["error"].as_str().unwrap().contains("was removed"),
        "{said}"
    );
}

/// Something is wrong that shows only when the copy is there.
#[tokio::test]
async fn a_server_that_could_not_be_made_leaves_nothing() {
    let (root, ada, _) = host("failed", 1);
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    let settings = instance_settings_path(&daemon.root.join("instance/data"));
    std::fs::write(&settings, "{").unwrap();
    let (code, said) = daemon
        .send(&ada, "POST", SERVERS, &new_server("friday"))
        .await;
    assert_eq!(code, 500, "{said}");
    assert!(
        said["error"].as_str().unwrap().contains("settings"),
        "{said}"
    );
    assert!(!daemon.root.join("friday").exists());
    let making = std::fs::read_dir(daemon.root.join(".making")).unwrap();
    assert_eq!(making.count(), 0);
    assert_eq!(daemon.listed(&ada, "friday").await, Value::Null);
    assert_eq!(daemon.get("/friday", "friday").await.0, 404);

    std::fs::remove_file(&settings).unwrap();
    let (code, said) = daemon
        .send(&ada, "POST", SERVERS, &new_server("friday"))
        .await;
    assert_eq!(code, 201, "{said}");
}

/// The daemon is asked to end when the copy is there and the server is not.
#[tokio::test]
async fn others_are_played_on_while_a_server_is_made_and_an_end_leaves_nothing_of_it() {
    let (root, ada, _) = host("while", 2);
    server(&root, "sunday", free_udp_port());
    write_list(&root, json!([entry("sunday")]));
    let mut daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    daemon.ready("/sunday", "sunday").await;
    let list = daemon.list_on_disk();
    // Whoever reads it waits for somebody to write it.
    let page = daemon
        .root
        .join("instance/data/.lerevar/tes3mp-download-page.json");
    assert!(Command::new("mkfifo")
        .arg(&page)
        .status()
        .unwrap()
        .success());
    let making = {
        let address = format!("http://127.0.0.1:{}{SERVERS}", daemon.sync_port);
        let request = reqwest::Client::new().post(address).bearer_auth(&ada);
        tokio::spawn(request.body(new_server("friday").to_string()).send())
    };
    let folder = daemon.root.join(".making");
    daemon.listed_as(&ada, "friday", "making").await;
    until("the copy is there", || {
        let made = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let mut made = made.map(|made| made.path().join("data/.lerevar/load-order.json"));
        made.any(|load_order| load_order.exists())
    });

    let friday = daemon.listed(&ada, "friday").await;
    assert_eq!(
        (&friday["state"], &friday["displayName"]),
        (&"making".into(), &"On friday".into())
    );
    let (code, said) = daemon.get("/friday", "friday").await;
    assert_eq!(code, 503);
    assert!(said.contains("is being made"), "{said}");
    assert_eq!(daemon.get("/manifest", "swordfish").await.0, 200);
    assert_eq!(daemon.get("/sunday/manifest", "sunday").await.0, 200);
    let (code, said) = daemon.ask(&ada, "POST", "/sunday/admin/apply").await;
    assert_eq!(code, 200, "{said}");
    // But on the one that is copied, and with the servers, nothing is changed.
    for (method, path) in [
        ("POST", "/admin/apply"),
        ("DELETE", "/admin/servers/sunday"),
        ("DELETE", "/admin/servers/friday"),
    ] {
        assert_eq!(daemon.ask(&ada, method, path).await.0, 409, "{path}");
    }
    let (code, _) = daemon
        .send(&ada, "POST", SERVERS, &new_server("monday"))
        .await;
    assert_eq!(code, 409);

    assert_eq!(daemon.terminate(), Some(0));
    assert!(making.await.unwrap().is_err());
    assert_eq!(daemon.list_on_disk(), list);
    assert!(!daemon.root.join("friday").exists());
    std::fs::remove_file(&page).unwrap();
    let daemon = daemon.restarted_after_its_end();
    daemon.ready("/sunday", "sunday").await;
    until("nothing is left of it", || {
        std::fs::read_dir(&folder).unwrap().count() == 0
    });
    assert_eq!(daemon.get("/friday", "friday").await.0, 404);
    let (code, said) = daemon
        .send(&ada, "POST", SERVERS, &new_server("friday"))
        .await;
    assert_eq!(code, 201, "{said}");
}

/// What the first server has behind links is its own, and the game is nobody's.
#[tokio::test]
async fn a_made_server_shares_no_file_with_the_one_it_is_made_from() {
    let (root, ada, _) = host("alone", 2);
    write(&root, "disk/ModB/b.esp", "a mod on another disk");
    write(&root, "disk/server/scripts/config.lua", "config = {}\n");
    write(&root, "disk/server/data/world/world.json", "the world");
    write(&root, "game/Morrowind.esm", "not the game");
    write(&root, "game/loose.nif", "not the game");
    write(&root, "disk/ModB/Bloodmoon.bsa", "not the game");
    let instance = root.join("instance");
    symlink(root.join("disk/ModB"), instance.join("data/ModB")).unwrap();
    symlink(root.join("game"), instance.join("data/Data Files")).unwrap();
    std::fs::remove_dir_all(instance.join("tes3mp/server")).unwrap();
    symlink(root.join("disk/server"), instance.join("tes3mp/server")).unwrap();
    symlink(
        "tes3mp-server",
        instance.join("tes3mp/tes3mp-server.x86_64"),
    )
    .unwrap();
    scan_and_merge_load_order(&instance.join("data"), &mut None).unwrap();
    let load_order = load_order_path(&instance.join("data"));
    let mut order: Value = serde_json::from_slice(&std::fs::read(&load_order).unwrap()).unwrap();
    order["baseGameData"] = root.join("game").display().to_string().into();
    let entries = order["entries"].as_array_mut().unwrap();
    entries.retain(|entry| entry["relativeDir"] != "Data Files");
    std::fs::write(&load_order, order.to_string()).unwrap();

    // It would put the folder of the game on the mod list.
    let daemon = Daemon::without_a_scan(root);
    daemon.ready("/", "swordfish").await;
    let (code, said) = daemon
        .send(&ada, "POST", SERVERS, &new_server("friday"))
        .await;
    assert_eq!(code, 201, "{said}");
    let friday = daemon.root.join("friday");
    let links = Command::new("find")
        .arg(&friday)
        .args(["-type", "l"])
        .output();
    let links = String::from_utf8(links.unwrap().stdout).unwrap();
    assert_eq!(
        links.trim(),
        friday.join("tes3mp/tes3mp-server.x86_64").to_str().unwrap()
    );
    assert_eq!(
        having(&friday, "a mod on another disk"),
        ["data/ModB/b.esp"]
    );
    assert_eq!(having(&friday, "not the game"), [""; 0]);
    assert_eq!(having(&friday, "the world"), [""; 0]);
    let (_, manifest) = daemon.get("/friday/manifest", "friday").await;
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    // Players are not told where the host has the game, so this is in the file alone.
    let game_of = |server: &std::path::Path| {
        let manifest = std::fs::read(manifest_path(&server.join("data"))).unwrap();
        serde_json::from_slice::<Value>(&manifest).unwrap()["baseGameData"].take()
    };
    assert_eq!(game_of(&friday), order["baseGameData"]);
    assert_eq!(manifest["requiredDataFiles"][0]["file"], "Morrowind.esm");
    assert_eq!(manifest["packages"].as_array().unwrap().len(), 2);

    // One without mods has the game all the same, and one can be made from another.
    write(
        &daemon.root,
        "friday/tes3mp/server/scripts/own.lua",
        "-- friday's",
    );
    let script = json!({
        "recipe": {"name": "hello", "source": "https://example.org/hello", "path": "hello.lua",
                   "place": "hello.lua", "module": "custom.hello"},
        "commit": "0", "date": "", "tag": null, "addedUnasked": false,
    });
    let set = json!({"version": 1, "set": 4, "at": "", "by": "ada", "scripts": [script]});
    let scripts = "data/.lerevar/scripts";
    for (path, contents) in [
        ("scripts.json", r#"{"version": 1, "current": 4}"#),
        ("sets/4/set.json", set.to_string().as_str()),
        ("sets/4/files/hello/lua/hello.lua", "-- hello"),
    ] {
        write(&daemon.root, &format!("friday/{scripts}/{path}"), contents);
    }
    let bare = with(
        new_server("bare"),
        json!({"copyOf": "friday", "withMods": false, "maxPlayers": null}),
    );
    let (code, said) = daemon.send(&ada, "POST", SERVERS, &bare).await;
    assert_eq!(code, 201, "{said}");
    let (_, manifest) = daemon.get("/bare/manifest", "bare").await;
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(manifest["packages"], json!([]));
    let bare = daemon.root.join("bare");
    assert_eq!(game_of(&bare), order["baseGameData"]);
    assert!(bare.join("tes3mp/server/scripts/own.lua").is_file());
    assert!(!bare.join("data/ModB").exists());
    let copied = bare.join(scripts).join("sets/1/lua/custom/hello.lua");
    assert_eq!(std::fs::read_to_string(copied).unwrap(), "-- hello");
    let cfg = std::fs::read_to_string(bare.join("tes3mp/tes3mp-server-default.cfg")).unwrap();
    assert!(cfg.contains("maximumPlayers = 7\n"), "{cfg}");
}

/// What the owner says for every server holds for the made ones. No game runs here, so
/// no socket says that the first server's port is taken.
#[tokio::test]
async fn the_owner_decides_whether_a_made_server_can_be_open() {
    let (root, ada, ports) = host("open", 2);
    let cfg = format!(
        "[General]\nport = {}\npassword = swordfish\n",
        ports.start()
    );
    write(&root, "instance/tes3mp/tes3mp-server-default.cfg", &cfg);
    edit_config(&root, |config| {
        config["allowServersWithoutPassword"] = true.into();
    });
    let daemon = Daemon::with_args(root, &["--sync-only"]);
    daemon.ready("/", "swordfish").await;
    let open = with(new_server("friday"), json!({"password": ""}));
    let (code, made) = daemon.send(&ada, "POST", SERVERS, &open).await;
    assert_eq!(code, 201, "{made}");
    assert_eq!(made["gameServerRunning"], Value::Null);
    assert_eq!(made["gamePort"], *ports.end());
    assert_eq!(daemon.get("/friday", "").await.0, 200);
    assert!(daemon.pids_of("friday", "starts").is_empty());
}

/// As a co-admin does it, whose client the app has too.
#[tokio::test]
async fn a_game_that_does_not_start_does_not_keep_a_server_from_being_made() {
    let (root, ada, ports) = host("down", 1);
    let daemon = Daemon::hosting(root);
    daemon.ready("/", "swordfish").await;
    // It ends as soon as it is started.
    let program = daemon.root.join("instance/tes3mp/tes3mp-server");
    std::fs::remove_file(&program).unwrap();
    symlink("/bin/false", &program).unwrap();
    let address = format!("http://127.0.0.1:{}", daemon.sync_port);
    let client = AdminClient::new(&address, 0, ada.clone()).unwrap();
    let reply = client.post_json(SERVERS, &new_server("friday"), None).await;
    assert_eq!(reply.unwrap().status.as_u16(), 201);
    until("it is noticed", || {
        daemon.logged("[friday] The TES3MP server did not start") > 0
    });
    let friday = daemon.listed(&ada, "friday").await;
    assert_eq!(friday["gamePort"], *ports.start());
    assert_eq!(
        (&friday["state"], &friday["gameServerRunning"]),
        (&"running".into(), &false.into())
    );
    assert!(friday["error"].is_string(), "{friday}");
    assert_eq!(daemon.get("/friday", "friday").await.0, 200);
    assert!(signal("-0", &daemon.pids("servers")[0]));
}
