//! A player's sync with a host: what the folder holds afterwards when mods change, what the
//! host tells, and how a sync ends that does not succeed.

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
use lerevar_core::sync_client::{
    refresh_instance_host, sync_if_needed, SyncCoordinator, SyncOutcome,
};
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

/// The list of 60,000 files is 9 MB, which a home connection may take ten seconds to send.
#[tokio::test]
async fn a_host_packs_its_list_for_an_app_that_asks() {
    let trial = Trial::new();
    for number in 0..100 {
        let file = format!("Armor/meshes/a/helm_of_the_{number:03}.nif");
        write(&trial.hosts(&file), &[number]);
    }
    trial.publish();
    let port = trial.host().await;
    let get = |encodings: Option<&'static str>| async move {
        let mut request = reqwest::Client::new().get(format!("http://127.0.0.1:{port}/manifest"));
        if let Some(encodings) = encodings {
            request = request.header("accept-encoding", encodings);
        }
        let answer = request.send().await.unwrap();
        let packed = answer.headers().get("content-encoding").cloned();
        (packed, answer.bytes().await.unwrap())
    };
    let (packed, plain) = get(None).await;
    assert_eq!(packed, None);
    for refused in ["br", "gzip;q=0", "gzip; q=0.0, identity"] {
        assert_eq!(get(Some(refused)).await, (None, plain.clone()), "{refused}");
    }
    for asked in ["gzip", "br, gzip;q=0.8"] {
        let (packed, sent) = get(Some(asked)).await;
        assert_eq!(packed.unwrap(), "gzip", "{asked}");
        assert!(sent.len() < plain.len(), "{}", sent.len());
    }

    // The app gets the same.
    let manifest = lerevar_core::sync_client::fetch_full_manifest("127.0.0.1", port, None).await;
    let plain: serde_json::Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(serde_json::to_value(manifest.unwrap()).unwrap(), plain);
}

/// A host that never answers a request for `silent`, and any other with nothing. The receiver
/// hears when that request has come.
async fn host_silent_at(silent: &'static str) -> (u16, tokio::sync::oneshot::Receiver<()>) {
    let (came, has_come) = tokio::sync::oneshot::channel();
    let came = Arc::new(std::sync::Mutex::new(Some(came)));
    let answer = move |uri: axum::http::Uri| async move {
        if uri.path() == silent {
            if let Some(came) = came.lock().unwrap().take() {
                let _ = came.send(());
            }
            std::future::pending::<()>().await;
        }
        axum::http::StatusCode::OK
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = axum::Router::new().fallback(answer);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (port, has_come)
}

const LONG_ENOUGH: std::time::Duration = std::time::Duration::from_secs(60);

#[tokio::test]
async fn a_sync_is_cancelled_while_the_host_keeps_it_waiting() {
    for silent in ["/ping", "/", "/manifest"] {
        let trial = Trial::new();
        let (port, has_come) = host_silent_at(silent).await;
        let mut player = trial.player(port);
        let coordinator = Arc::new(SyncCoordinator::new());
        let sink = Arc::new(CollectingEventSink::default());
        let sync = {
            let (coordinator, sink) = (coordinator.clone(), sink.clone());
            tokio::spawn(async move {
                refresh_instance_host(&coordinator, &mut player).await?;
                let trusted = TrustedRuntimeRepos::builtin_only();
                sync_if_needed(sink, coordinator, &player, false, &trusted, None, &[]).await
            })
        };
        let has_come = tokio::time::timeout(LONG_ENOUGH, has_come).await;
        has_come.expect(silent).unwrap();
        assert!(coordinator.cancel("player"), "{silent}");

        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), sync).await;
        let ended = ended.unwrap_or_else(|_| panic!("still waiting for {silent}"));
        assert_eq!(ended.unwrap().unwrap_err(), "Sync cancelled", "{silent}");
        // The app shows a sync as running until it hears of its end.
        if silent != "/ping" {
            assert_eq!(last_phase(&sink), "cancelled", "{silent}");
        }
    }
}

#[tokio::test]
async fn a_sync_that_fails_says_that_it_is_over() {
    let trial = Trial::new();
    let (port, _) = host_silent_at("nowhere").await;
    let sink = Arc::new(CollectingEventSink::default());
    let failed = sync_if_needed(
        sink.clone(),
        Arc::new(SyncCoordinator::new()),
        &trial.player(port),
        false,
        &TrustedRuntimeRepos::builtin_only(),
        None,
        &[],
    )
    .await;
    assert!(failed.is_err());
    assert_eq!(last_phase(&sink), "failed");
}

fn last_phase(sink: &CollectingEventSink) -> String {
    let events = sink.events();
    let (_, last) = events
        .iter()
        .rfind(|(name, _)| *name == "sync-progress")
        .unwrap();
    last["phase"].as_str().unwrap().to_string()
}
