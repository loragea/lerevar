//! What a player's folder holds after syncs with a host whose mods change.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_core::data::InstanceConfig;
use lerevar_core::instance_data::{
    build_manifest, load_load_order, manifest_path, save_load_order, scan_and_merge_load_order,
};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::reporter::CollectingEventSink;
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::{sync_if_needed, SyncCoordinator, SyncOutcome};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use serde_json::json;

fn write(path: &Path, contents: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// A host and a player, each with a folder.
struct Trial(PathBuf);

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Trial {
    fn new() -> Self {
        let name = format!("lerevar-with-a-host-{}", uuid::Uuid::new_v4());
        let trial = Trial(std::env::temp_dir().join(name));
        write(
            &trial.0.join("host/tes3mp/server/scripts/config.lua"),
            b"config = {}\n",
        );
        write(
            &trial.0.join("host/tes3mp/tes3mp-server-default.cfg"),
            b"[General]\nport = 25565\n",
        );
        std::fs::create_dir_all(trial.0.join("host/tes3mp/server/data")).unwrap();
        write(
            &trial.0.join("player/tes3mp/tes3mp-client-default.cfg"),
            b"[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(trial.0.join("player/data")).unwrap();
        trial
    }

    fn hosts(&self, file: &str) -> PathBuf {
        self.0.join("host/data").join(file)
    }

    fn players(&self, file: &str) -> PathBuf {
        self.0.join("player/data").join(file)
    }

    /// Lets the host take in the mods in its folder.
    fn publish(&self) {
        let (root, data_dir) = (self.0.join("host"), self.hosts(""));
        scan_and_merge_load_order(&data_dir, &mut None).unwrap();
        let order = load_load_order(&data_dir).unwrap();
        build_manifest("host", "Host", &root, &data_dir, &order, &mut None).unwrap();
    }

    /// Starts the host, and returns the port it answers on.
    async fn host(&self) -> u16 {
        let sync_host = new_shared_sync_host();
        {
            let mut host = sync_host.lock().unwrap();
            host.hosting_instance_id = Some("host".to_string());
            host.hosting_data_dir = Some(self.hosts(""));
            host.hosting_instance_root = Some(self.0.join("host"));
        }
        let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
        let listener = try_bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = serve(listener, router(ctx)).await;
        });
        port
    }

    fn player(&self, port: u16) -> InstanceConfig {
        serde_json::from_value(json!({
            "id": "player", "name": "Player", "description": "",
            "path": self.0.join("player"), "dataDir": self.players(""),
            "remoteHost": "127.0.0.1", "remoteSyncPort": port,
        }))
        .unwrap()
    }
}

async fn sync(player: &InstanceConfig) -> Result<SyncOutcome, String> {
    sync_if_needed(
        Arc::new(CollectingEventSink::default()),
        Arc::new(SyncCoordinator::new()),
        player,
        false,
        &TrustedRuntimeRepos::builtin_only(),
        None,
        &[],
    )
    .await
}

/// Windows keeps the first spelling of a name, so there the new files are in folders
/// with the old names.
#[tokio::test]
async fn a_new_version_that_spells_its_files_otherwise_arrives_whole() {
    let trial = Trial::new();
    write(&trial.hosts("Armor/Textures/Helm.dds"), b"the old helm");
    write(
        &trial.hosts("Armor/Textures/Old.dds"),
        b"not in the new one",
    );
    write(&trial.hosts("Armor/Readme.TXT"), b"words");
    trial.publish();
    let player = trial.player(trial.host().await);
    assert!(sync(&player).await.unwrap().validation.valid);

    std::fs::remove_dir_all(trial.hosts("Armor")).unwrap();
    write(&trial.hosts("Armor/textures/helm.dds"), b"the new helm");
    write(&trial.hosts("Armor/readme.txt"), b"words");
    trial.publish();
    assert!(sync(&player).await.unwrap().validation.valid);

    let read = |file| std::fs::read(trial.players(file)).unwrap();
    assert_eq!(read("Armor/textures/helm.dds"), b"the new helm");
    assert_eq!(read("Armor/readme.txt"), b"words");
    assert!(!trial.players("Armor/textures/old.dds").exists());
    assert!(!trial.players("Armor/Textures/Old.dds").exists());
}

/// A host on Linux can have both, a player on Windows only one of them.
#[tokio::test]
async fn of_two_files_that_differ_in_case_a_player_gets_one() {
    let trial = Trial::new();
    write(&trial.hosts("Armor/Meshes/helm.nif"), b"one");
    write(&trial.hosts("Armor/meshes/HELM.nif"), b"another");
    write(&trial.hosts("Armor/meshes/boots.nif"), b"boots");
    trial.publish();
    let player = trial.player(trial.host().await);
    assert!(sync(&player).await.unwrap().validation.valid);

    let both = ["Armor/Meshes/helm.nif", "Armor/meshes/HELM.nif"];
    let found: Vec<_> = both
        .iter()
        .filter_map(|file| std::fs::canonicalize(trial.players(file)).ok())
        .map(|file| std::fs::read(file).unwrap())
        .collect();
    let first = std::fs::read(trial.hosts(both[0])).unwrap();
    assert!(
        !found.is_empty() && found.iter().all(|file| *file == first),
        "{found:?}"
    );
    assert_eq!(
        std::fs::read(trial.players("Armor/meshes/boots.nif")).unwrap(),
        b"boots"
    );
}

#[tokio::test]
async fn a_host_sends_none_of_its_own_paths() {
    let trial = Trial::new();
    let game = trial.0.join("host/Morrowind/Data Files");
    std::fs::create_dir_all(&game).unwrap();
    write(&trial.hosts("Armor/helm.nif"), b"helm");
    trial.publish();
    let data_dir = trial.hosts("");
    let mut order = load_load_order(&data_dir).unwrap();
    order.base_game_data = Some(game.display().to_string());
    save_load_order(&data_dir, &order).unwrap();
    trial.publish();
    let stored = std::fs::read_to_string(manifest_path(&data_dir)).unwrap();
    let folder = trial.0.file_name().unwrap().to_str().unwrap();
    assert!(stored.contains(folder), "nothing to leave out: {stored}");

    let port = trial.host().await;
    let get = |route: &'static str| async move {
        let answer = reqwest::get(format!("http://127.0.0.1:{port}{route}"));
        answer.await.unwrap().text().await.unwrap()
    };
    let routes = ["/", "/manifest", "/packages/x/files/helm.nif"];
    for route in routes {
        let sent = get(route).await;
        assert!(!sent.contains(folder), "{route}: {sent}");
    }
    std::fs::remove_file(trial.0.join("host/tes3mp/tes3mp-server-default.cfg")).unwrap();
    for route in routes {
        let sent = get(route).await;
        assert!(
            !sent.is_empty() && !sent.contains(folder),
            "{route}: {sent}"
        );
    }
}
