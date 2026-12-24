//! Giving a server the player has joined another TES3MP. The mods and the
//! settings stay, whatever fails leaves the present TES3MP in place, and a
//! server the player hosts is left alone, since its world is in that folder.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use lerevar_core::config::lerevar_config::{load_lerevar_config_at, update_synced_instance};
use lerevar_core::connection::runtime_switch::{switch_instance_runtime, RuntimeChoice};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{
    build_manifest, load_load_order, load_manifest, scan_and_merge_load_order,
};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::process_manager::{ProcessManager, ProcessRole};
use lerevar_core::reporter::{EventSink, NullEventSink};
use lerevar_core::runtime::{RuntimeMismatch, RuntimeSource, TargetPlatform};
use lerevar_core::sync_client::record_sync;
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use lerevar_core::AppState;
use serde_json::json;

const HOSTS_BUILD: &str = "f5d26f9ddc8c091b113cfcd9142959c1c7c8a92d";
const OTHER_BUILD: &str = "68954091c54d0596037c4fb54d2812313b7582a1";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self, below: &str) -> PathBuf {
        self.0.join(below)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// As much of a TES3MP as makes a complete install.
fn tes3mp(folder: &Path, build: &str) {
    write(
        &folder.join("resources/version"),
        &format!("0.47.0\n{build}\n"),
    );
    for exe in ["tes3mp", "tes3mp-server"] {
        write(
            &folder.join(format!("{exe}{}", std::env::consts::EXE_SUFFIX)),
            "",
        );
    }
    for cfg in ["tes3mp-client-default.cfg", "tes3mp-server-default.cfg"] {
        write(
            &folder.join(cfg),
            "[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
    }
    write(&folder.join("server/scripts/config.lua"), "config = {}\n");
    write(&folder.join("server/data/world.json"), "{}");
}

/// A server that runs [`HOSTS_BUILD`]. Returns its port.
async fn start_host(root: &Path) -> u16 {
    tes3mp(&root.join("tes3mp"), HOSTS_BUILD);
    let data_dir = root.join("data");
    write(&data_dir.join("ModA/plugin.esp"), "a mod");
    scan_and_merge_load_order(&data_dir, &mut None).unwrap();
    let order = load_load_order(&data_dir).unwrap();
    build_manifest("host", "Host", root, &data_dir, &order, &mut None).unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut host = sync_host.lock().unwrap();
        host.hosting_instance_id = Some("host".to_string());
        host.hosting_data_dir = Some(data_dir);
        host.hosting_instance_root = Some(root.to_path_buf());
    }
    let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = serve(listener, router(ctx)).await;
    });
    port
}

/// The app of a player who has joined that server with [`OTHER_BUILD`] and
/// synced it, and who hosts one of their own.
fn players_app(scratch: &Scratch, port: u16) -> Mutex<AppState> {
    let instance = |id: &str, extra: serde_json::Value| -> InstanceConfig {
        let root = scratch.path(id);
        tes3mp(&root.join("tes3mp/TES3MP"), OTHER_BUILD);
        write(&root.join("data/ModA/plugin.esp"), "a mod");
        write(&root.join("profile/settings.cfg"), "[Video]\n");
        let mut json = json!({
            "id": id, "name": id, "description": "", "path": root, "dataDir": root.join("data"),
        });
        json.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(json).unwrap()
    };
    let joined = json!({
        "remoteHost": "127.0.0.1", "remoteSyncPort": port, "syncPassword": "swordfish",
    });
    let state = Mutex::new(AppState {
        event_sink: Some(Arc::new(NullEventSink)),
        lerevar_config_path: scratch.path("config.json").display().to_string(),
        lerevar_config: LerevarConfig {
            owned_instances: Some(vec![instance("owned", json!({}))]),
            synced_instances: Some(vec![instance("joined", joined)]),
            ..Default::default()
        },
        ..Default::default()
    });
    let manifest = std::fs::read(scratch.path("host/data/.lerevar/manifest.json")).unwrap();
    std::fs::create_dir_all(scratch.path("joined/data/.lerevar")).unwrap();
    std::fs::write(scratch.path("joined/data/.lerevar/manifest.json"), manifest).unwrap();
    state
}

async fn choose(
    state: &Mutex<AppState>,
    games: &ProcessManager,
    sink: Arc<dyn EventSink>,
    id: &str,
    folder: &Path,
) -> Result<Option<RuntimeMismatch>, String> {
    let source = RuntimeSource::LocalDirectory {
        path: folder.display().to_string(),
    };
    let choice = RuntimeChoice::Player(source);
    let platform = TargetPlatform::current();
    switch_instance_runtime(state, games, sink, id, choice, platform, None).await
}

fn folders(instance: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(instance)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

const UNTOUCHED: &str = "tes3mp/TES3MP/resources/version";

#[tokio::test]
async fn a_player_chooses_another_tes3mp_and_keeps_the_mods() {
    let scratch = Scratch::new("choose-tes3mp");
    let port = start_host(&scratch.path("host")).await;
    let state = players_app(&scratch, port);
    let games = ProcessManager::new();
    let sink = || Arc::new(NullEventSink);
    let joined = scratch.path("joined");

    // A folder without TES3MP in it changes nothing.
    write(&scratch.path("holiday/beach.txt"), "");
    let refused = choose(&state, &games, sink(), "joined", &scratch.path("holiday"))
        .await
        .unwrap_err();
    assert!(refused.contains("left in place"), "{refused}");
    assert!(joined.join(UNTOUCHED).is_file());
    assert_eq!(folders(&joined), ["data", "profile", "tes3mp"]);

    // One that still is not the server's is installed, and the player told.
    let wrong = scratch.path("downloads/wrong");
    tes3mp(&wrong, OTHER_BUILD);
    let still = choose(&state, &games, sink(), "joined", &wrong).await;
    assert!(still.unwrap().expect("another build").enforced);

    let right = scratch.path("downloads/right");
    tes3mp(&right, HOSTS_BUILD);
    let remaining = choose(&state, &games, sink(), "joined", &right).await;
    assert_eq!(remaining, Ok(None));

    let version = std::fs::read_to_string(joined.join("tes3mp/resources/version")).unwrap();
    assert!(version.contains(HOSTS_BUILD), "{version}");
    assert!(!joined.join(UNTOUCHED).exists(), "the old one is gone");
    assert_eq!(folders(&joined), ["data", "profile", "tes3mp"]);
    assert!(joined.join("data/ModA/plugin.esp").is_file());
    assert!(joined.join("profile/settings.cfg").is_file());

    // The new one knows where the server is.
    let cfg = std::fs::read_to_string(joined.join("tes3mp/tes3mp-client-default.cfg")).unwrap();
    assert!(cfg.contains("destinationAddress = 127.0.0.1"), "{cfg}");
    assert!(cfg.contains("password = swordfish"), "{cfg}");
    let config = load_lerevar_config_at(&scratch.path("config.json")).unwrap();
    assert_eq!(
        config.synced_instances.unwrap()[0].runtime,
        Some(RuntimeSource::LocalDirectory {
            path: right.display().to_string()
        })
    );
}

#[tokio::test]
async fn a_server_the_player_hosts_keeps_its_tes3mp() {
    let scratch = Scratch::new("choose-tes3mp-owned");
    let port = start_host(&scratch.path("host")).await;
    let state = players_app(&scratch, port);
    let other = scratch.path("downloads/other");
    tes3mp(&other, HOSTS_BUILD);

    let games = ProcessManager::new();
    let refused = choose(&state, &games, Arc::new(NullEventSink), "owned", &other)
        .await
        .unwrap_err();
    assert!(refused.contains("a server you host"), "{refused}");
    let world = "owned/tes3mp/TES3MP/server/data/world.json";
    assert!(scratch.path(world).is_file());
}

/// Does something with the instance once, while the new TES3MP is prepared.
struct Meanwhile<F>(Mutex<Option<F>>);

impl<F: FnOnce() + Send + 'static> EventSink for Meanwhile<F> {
    fn emit(&self, _event: &'static str, _payload: serde_json::Value) {
        if let Some(act) = self.0.lock().unwrap().take() {
            act();
        }
    }
}

fn meanwhile(act: impl FnOnce() + Send + 'static) -> Arc<dyn EventSink> {
    Arc::new(Meanwhile(Mutex::new(Some(act))))
}

#[tokio::test]
async fn what_the_player_changes_during_the_download_stays_changed() {
    let scratch = Scratch::new("choose-tes3mp-renamed");
    let port = start_host(&scratch.path("host")).await;
    let state = Arc::new(players_app(&scratch, port));
    let games = ProcessManager::new();
    let other = scratch.path("downloads/other");
    tes3mp(&other, HOSTS_BUILD);

    let theirs = state.clone();
    let rename = meanwhile(move || {
        let config = theirs.lock().unwrap().lerevar_config.clone();
        let mut instance = config.synced_instances.unwrap().remove(0);
        instance.name = "Friday evenings".to_string();
        update_synced_instance(&theirs, instance).unwrap();
    });
    let remaining = choose(&state, &games, rename, "joined", &other).await;
    assert_eq!(remaining, Ok(None));
    let saved = || load_lerevar_config_at(&scratch.path("config.json")).unwrap();
    let instance = saved().synced_instances.unwrap().remove(0);
    assert_eq!(instance.name, "Friday evenings");
    assert!(instance.runtime.is_some());

    // Nor does a sync that began before it all bring the old ones back.
    let manifest = load_manifest(&scratch.path("joined/data")).unwrap();
    let (synced, _) = record_sync(&state, "joined", &manifest).unwrap();
    assert_eq!(synced.name, "Friday evenings");
    assert_eq!(synced.runtime, instance.runtime);
    assert!(saved().synced_instances.unwrap()[0]
        .last_synced_at
        .is_some());

    // One the player removes meanwhile gets no TES3MP.
    let theirs = state.clone();
    let remove = meanwhile(move || {
        theirs.lock().unwrap().lerevar_config.synced_instances = None;
    });
    let old = scratch.path("downloads/old");
    tes3mp(&old, OTHER_BUILD);
    let refused = choose(&state, &games, remove, "joined", &old).await;
    assert!(refused.unwrap_err().contains("not found"));
    let version = scratch.path("joined/tes3mp/resources/version");
    assert!(std::fs::read_to_string(version)
        .unwrap()
        .contains(HOSTS_BUILD));
    assert_eq!(
        folders(&scratch.path("joined")),
        ["data", "profile", "tes3mp"]
    );
}

/// Starts "the game" as soon as the new TES3MP is being prepared, as a player
/// may during a long download.
struct Impatient(Arc<ProcessManager>);

impl EventSink for Impatient {
    fn emit(&self, _event: &'static str, _payload: serde_json::Value) {
        if self.0.is_running("joined", ProcessRole::Client).unwrap() {
            return;
        }
        let mut game = if cfg!(windows) {
            let mut ping = Command::new("ping");
            ping.args(["-n", "60", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("sleep");
            sleep.arg("60");
            sleep
        };
        let game = game.spawn().unwrap();
        self.0.insert("joined", ProcessRole::Client, game).unwrap();
    }
}

#[tokio::test]
async fn a_running_game_keeps_its_tes3mp() {
    let scratch = Scratch::new("choose-tes3mp-running");
    let port = start_host(&scratch.path("host")).await;
    let state = players_app(&scratch, port);
    let other = scratch.path("downloads/other");
    tes3mp(&other, HOSTS_BUILD);

    let games = Arc::new(ProcessManager::new());
    let player = Arc::new(Impatient(games.clone()));
    let refused = choose(&state, &games, player, "joined", &other).await;
    games
        .stop_blocking(None, "joined", ProcessRole::Client)
        .unwrap();

    let refused = refused.unwrap_err();
    assert!(refused.contains("Close the game first"), "{refused}");
    let joined = scratch.path("joined");
    assert!(joined.join(UNTOUCHED).is_file());
    assert_eq!(folders(&joined), ["data", "profile", "tes3mp"]);
}
