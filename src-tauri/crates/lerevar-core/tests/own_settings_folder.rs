//! What a started TES3MP reads and writes, with small scripts in the place of TES3MP.
//!
//! Every instance has a settings folder of its own, and an OpenMW or TES3MP that is installed
//! outside Lerevar shares nothing with it.
//!
//! Linux only: `XDG_CONFIG_HOME` and `XDG_DATA_HOME` are what keep the test away from the
//! OpenMW folder of whoever runs it. One test, since they hold for the whole program.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lerevar_core::instance_data::launch_settings_overlay_path;
use lerevar_core::openmw_ini_importer::setup_lerevar_openmw_scaffold;
use lerevar_core::process_manager::{
    launch_tes3mp_client, launch_tes3mp_server, ProcessManager, ProcessRole,
};
use lerevar_core::reporter::CollectingEventSink;

const PLAYERS_SETTINGS: &str = "[Camera]\nviewing distance = 3000\n[Video]\ngamma = 1.5\n";
const HOSTS_SETTINGS: &str = "[Camera]\nviewing distance = 7168\n";

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every file under `dir` with its contents.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            false => drop(found.insert(path.clone(), std::fs::read(&path).unwrap())),
        }
    }
    found
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Notes down what it was started with and runs until there is a file `quit` beside it, or for a
/// minute, so that a failed test leaves nothing running.
const PROGRAM: &str = r#"#!/bin/sh
{
  echo "HOME=$HOME"
  echo "XDG_CONFIG_HOME=$XDG_CONFIG_HOME"
  echo "XDG_DATA_HOME=$XDG_DATA_HOME"
  for option in "$@"; do echo "$option"; done
} > seen.part
mv seen.part seen
left=1200
while [ ! -e quit ] && [ $left -gt 0 ]; do sleep 0.05; left=$((left - 1)); done
"#;

struct Instance {
    root: PathBuf,
}

impl Instance {
    fn new(dir: &Path, name: &str, openmw: &str, game: &Path) -> Self {
        let root = dir.join(name);
        let tes3mp = root.join("tes3mp/TES3MP");
        write(&tes3mp.join("resources/version"), &format!("{openmw}.0\n"));
        write(&tes3mp.join("server/data/requiredDataFiles.json"), "[]");
        for program in ["tes3mp", "tes3mp-server"] {
            write(&tes3mp.join(program), PROGRAM);
            std::fs::set_permissions(tes3mp.join(program), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        write(
            &root.join("data/.lerevar/load-order.json"),
            &serde_json::json!({"version": 1, "baseGameData": game, "entries": []}).to_string(),
        );
        write(
            &launch_settings_overlay_path(&root.join("data")),
            HOSTS_SETTINGS,
        );
        Self { root }
    }

    fn own_folder(&self) -> PathBuf {
        self.root.join("profile/config/openmw")
    }

    /// What the program was started with, by name.
    fn seen(&self) -> BTreeMap<String, String> {
        let seen = self.root.join("tes3mp/TES3MP/seen");
        wait_for("the program starts", || seen.exists());
        text(&seen)
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn quit(&self) {
        write(&self.root.join("tes3mp/TES3MP/quit"), "");
    }

    fn start_client(&self, manager: &Arc<ProcessManager>) {
        launch_tes3mp_client(
            Arc::new(CollectingEventSink::default()),
            manager.clone(),
            "instance",
            &self.root,
            &self.root.join("data"),
        )
        .unwrap();
    }
}

#[test]
fn every_instance_plays_and_hosts_in_a_folder_of_its_own() {
    let dir = std::env::temp_dir().join(format!("lerevar-own-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::env::set_var("HOME", &home);
    std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));

    let players_own = home.join(".config/openmw");
    write(
        &players_own.join("openmw.cfg"),
        "content=The player's.esp\n",
    );
    write(&players_own.join("settings.cfg"), PLAYERS_SETTINGS);
    write(&players_own.join("input_v3.xml"), "the player's keys");
    let before = files(&players_own);

    let game = dir.join("Morrowind/Data Files");
    for file in ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm"] {
        write(&game.join(file), "not a game file");
    }
    setup_lerevar_openmw_scaffold(&game).unwrap();
    assert_eq!(files(&players_own), before, "choosing the game");

    let instances = dir.join("Lerevar/some instances");
    let manager = Arc::new(ProcessManager::new());
    let play = |name: &str, openmw: &str, changed_in_the_game: &str| {
        let instance = Instance::new(&instances, name, openmw, &game);
        instance.start_client(&manager);
        let seen = instance.seen();

        let own = instance.own_folder();
        assert!(text(&own.join("openmw.cfg")).contains("Morrowind/Data Files"));
        assert!(!text(&own.join("openmw.cfg")).contains("The player's"));
        let settings = text(&own.join("settings.cfg"));
        assert!(settings.contains("viewing distance = 7168"), "{settings}");
        assert!(settings.contains("gamma = 1.5"), "{settings}");
        assert_eq!(files(&players_own), before, "while {name} is played");
        let keys_at_the_start = std::fs::read_to_string(own.join("input_v3.xml")).ok();

        std::fs::write(own.join("settings.cfg"), settings + changed_in_the_game).unwrap();
        write(&own.join("input_v3.xml"), &format!("the keys in {name}"));
        instance.quit();
        wait_for("the session ends", || !manager.has_openmw_session());
        wait_for("the client is gone", || {
            manager
                .pid("instance", ProcessRole::Client)
                .unwrap()
                .is_none()
        });
        let settings = text(&own.join("settings.cfg"));
        assert!(settings.contains("viewing distance = 3000"), "{settings}");
        assert_eq!(files(&players_own), before, "after {name}");
        (instance, seen, settings, keys_at_the_start)
    };

    // OpenMW 0.47 follows the environment.
    let (first, seen, _, keys) = play("First", "0.47", "\n[GUI]\nsubtitles = true\n");
    let profile = first.root.join("profile");
    assert_eq!(
        seen["XDG_CONFIG_HOME"],
        profile.join("config").display().to_string()
    );
    assert_eq!(
        seen["XDG_DATA_HOME"],
        profile.join("data").display().to_string()
    );
    assert!(!seen.contains_key("--config"), "0.47 has no such option");
    assert_eq!(
        keys, None,
        "key bindings do not carry over between versions"
    );

    // Later ones have options, and a start script may set the environment itself.
    let (newer, seen, settings, _) = play("Newer", "0.51", "");
    let profile = newer.root.join("profile");
    assert_eq!(seen["--replace"], "config");
    assert_eq!(
        seen["--config"],
        profile.join("config/openmw").display().to_string()
    );
    assert_eq!(
        seen["--user-data"],
        profile.join("data/openmw").display().to_string()
    );
    assert_eq!(
        seen["--data-local"],
        profile.join("data/openmw/data").display().to_string(),
        "mods the player installed for themselves stay out of the game"
    );
    assert_eq!(
        seen["XDG_CONFIG_HOME"],
        profile.join("config").display().to_string(),
        "where TES3MP itself looks for a tes3mp-client.cfg, whatever the options say"
    );
    assert!(
        !settings.contains("subtitles"),
        "it starts with the settings of the player's own OpenMW: {settings}"
    );

    let (_, _, settings, keys) = play("Second", "0.47", "");
    assert!(
        settings.contains("subtitles = true"),
        "it starts as the server played last on the same version: {settings}"
    );

    assert_eq!(keys.as_deref(), Some("the keys in First"));

    let hosted = Instance::new(&instances, "Hosted", "0.47", &game);
    launch_tes3mp_server(
        Arc::new(CollectingEventSink::default()),
        manager.clone(),
        "hosted",
        &hosted.root,
        &hosted.root.join("data"),
        None,
    )
    .unwrap();
    let seen = hosted.seen();
    let profile = hosted.root.join("profile");
    assert_eq!(
        seen["XDG_CONFIG_HOME"],
        profile.join("config").display().to_string()
    );
    assert_eq!(
        seen["XDG_DATA_HOME"],
        profile.join("data").display().to_string()
    );
    assert_eq!(
        seen["HOME"],
        profile.display().to_string(),
        "where the start script of official TES3MP looks for a server config to edit"
    );
    hosted.quit();
    wait_for("the server is gone", || {
        manager
            .pid("hosted", ProcessRole::Server)
            .unwrap()
            .is_none()
    });
    assert_eq!(files(&players_own), before, "after hosting");

    let _ = std::fs::remove_dir_all(&dir);
}
