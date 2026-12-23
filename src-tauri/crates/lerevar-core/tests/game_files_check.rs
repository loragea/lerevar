//! A player whose own Morrowind files are not the ones a host needs, end to
//! end against a real host.
//!
//! The host here owns all three game files and its server compares them, so its
//! manifest names them without sending them. What is checked is where the
//! player learns of a difference: when joining, and at any later sync, each
//! time before anything is downloaded.
//!
//! The `.esm` files are a few made-up bytes. No real game file is ever part of
//! a fixture.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_core::data::InstanceConfig;
use lerevar_core::instance_data::{
    build_manifest, load_load_order, manifest_path, scan_and_merge_load_order,
};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{serve, try_bind};
use lerevar_core::reporter::CollectingEventSink;
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::{
    check_game_files_for_host, sync_if_needed, GameFileFault, GameFilesProblem, SyncCoordinator,
    SyncOutcome,
};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

const GAME_FILES: [&str; 3] = ["Morrowind.esm", "Tribunal.esm", "Bloodmoon.esm"];

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

/// The host's copy of the game, which an accepted player's copy equals.
fn write_game(folder: &Path) {
    for file in GAME_FILES {
        write(&folder.join(file), &format!("the host's {file}"));
    }
}

struct Fixture {
    root: PathBuf,
    port: u16,
    instance: InstanceConfig,
}

impl Fixture {
    async fn start(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("lerevar-game-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);

        let host_root = root.join("host");
        let host_data = host_root.join("data");
        write(&host_data.join("ModA/plugin.esp"), "a mod");
        write(
            &host_root.join("tes3mp/tes3mp-server-default.cfg"),
            "[General]\nhostname = Host\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(host_root.join("tes3mp/server/data")).unwrap();
        write(
            &host_root.join("tes3mp/server/scripts/config.lua"),
            "config = {}\n",
        );
        let host_game = root.join("host-game/Data Files");
        write_game(&host_game);

        let mut no_progress = None;
        scan_and_merge_load_order(&host_data, &mut no_progress).unwrap();
        let mut load_order = load_load_order(&host_data).unwrap();
        load_order.base_game_data = Some(host_game.display().to_string());
        build_manifest(
            "host",
            "Host",
            &host_root,
            &host_data,
            &load_order,
            &mut no_progress,
        )
        .unwrap();

        let sync_host = new_shared_sync_host();
        {
            let mut host = sync_host.lock().unwrap();
            host.hosting_instance_id = Some("host".to_string());
            host.hosting_data_dir = Some(host_data);
            host.hosting_instance_root = Some(host_root);
        }
        let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
        let listener = try_bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = serve(listener, ctx).await;
        });

        let instance_root = root.join("client");
        let instance_data = instance_root.join("data");
        std::fs::create_dir_all(&instance_data).unwrap();
        write(
            &instance_root.join("tes3mp/tes3mp-client-default.cfg"),
            "[General]\ndestinationAddress = 0.0.0.0\nport = 0\npassword = \n",
        );
        let instance = InstanceConfig {
            id: "client".to_string(),
            name: "Client".to_string(),
            description: String::new(),
            path: instance_root.to_string_lossy().into_owned(),
            data_dir: instance_data.to_string_lossy().into_owned(),
            release_id: None,
            runtime: None,
            runtime_hint: None,
            tes3mp_download_page: None,
            remote_host: Some("127.0.0.1".to_string()),
            remote_sync_port: Some(port),
            last_synced_at: None,
            tes3mp_server_port: None,
            sync_password: None,
        };
        Self {
            root,
            port,
            instance,
        }
    }

    fn game_folder(&self) -> PathBuf {
        self.root.join("client-game/Data Files")
    }

    async fn check_before_joining(&self) -> Option<GameFilesProblem> {
        check_game_files_for_host("127.0.0.1", self.port, None, Some(&self.game_folder()))
            .await
            .unwrap()
    }

    async fn sync(&self) -> (SyncOutcome, Arc<CollectingEventSink>) {
        let sink = Arc::new(CollectingEventSink::default());
        let outcome = sync_if_needed(
            sink.clone(),
            Arc::new(SyncCoordinator::new()),
            &self.instance,
            false,
            &TrustedRuntimeRepos::builtin_only(),
            Some(&self.game_folder()),
        )
        .await
        .unwrap();
        (outcome, sink)
    }

    fn downloaded_mod(&self) -> PathBuf {
        Path::new(&self.instance.data_dir).join("ModA/plugin.esp")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn faults(problem: &GameFilesProblem) -> Vec<(&str, GameFileFault)> {
    problem
        .files
        .iter()
        .map(|issue| (issue.file.as_str(), issue.fault))
        .collect()
}

/// The `sync-progress` phases and the `game-files-problem` payloads of a sync.
fn phases_and_problems(sink: &CollectingEventSink) -> (Vec<String>, Vec<serde_json::Value>) {
    let mut phases = Vec::new();
    let mut problems = Vec::new();
    for (name, payload) in sink.events() {
        match name {
            "sync-progress" => phases.push(payload["phase"].as_str().unwrap().to_string()),
            "game-files-problem" => problems.push(payload),
            _ => {}
        }
    }
    (phases, problems)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_without_an_expansion_is_told_before_anything_is_downloaded() {
    let fixture = Fixture::start("missing").await;
    write_game(&fixture.game_folder());
    std::fs::remove_file(fixture.game_folder().join("Tribunal.esm")).unwrap();
    let missing = vec![("Tribunal.esm", GameFileFault::Missing)];

    let problem = fixture
        .check_before_joining()
        .await
        .expect("told on joining");
    assert_eq!(faults(&problem), missing);

    let (outcome, sink) = fixture.sync().await;
    let problem = outcome.game_files_problem.expect("told at the sync");
    assert_eq!(faults(&problem), missing);
    assert!(
        !outcome.validation.valid,
        "a caller that only knows `validation` must not launch"
    );

    let (phases, problems) = phases_and_problems(&sink);
    assert_eq!(phases, ["checkingUpdates", "failed"]);
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0]["instanceId"], "client");
    assert_eq!(problems[0]["problem"]["message"], problem.message.as_str());

    assert!(!fixture.downloaded_mod().exists());
    assert!(!manifest_path(Path::new(&fixture.instance.data_dir)).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_who_switches_the_comparison_off_needs_no_new_manifest() {
    let fixture = Fixture::start("not-compared").await;
    let config_lua = fixture.root.join("host/tes3mp/server/scripts/config.lua");
    let tribunal = fixture.game_folder().join("Tribunal.esm");
    write_game(&fixture.game_folder());
    write(&tribunal, "another edition");
    let wrong = vec![("Tribunal.esm", GameFileFault::WrongEdition)];

    let problem = fixture.check_before_joining().await.expect("compared");
    assert_eq!(faults(&problem), wrong);

    write(
        &config_lua,
        "config = {}\nconfig.enforceDataFiles = false\n",
    );
    assert_eq!(fixture.check_before_joining().await, None);
    std::fs::remove_file(&tribunal).unwrap();
    let problem = fixture.check_before_joining().await.expect("still needed");
    assert_eq!(
        faults(&problem),
        vec![("Tribunal.esm", GameFileFault::Missing)]
    );

    write(&tribunal, "another edition");
    write(&config_lua, "config = {}\n");
    let problem = fixture
        .check_before_joining()
        .await
        .expect("compared again");
    assert_eq!(faults(&problem), wrong);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_whose_files_change_later_is_told_at_the_next_sync() {
    let fixture = Fixture::start("later").await;
    write_game(&fixture.game_folder());

    assert_eq!(fixture.check_before_joining().await, None);
    let (outcome, sink) = fixture.sync().await;
    assert!(outcome.validation.valid);
    assert_eq!(outcome.game_files_problem, None);
    assert!(phases_and_problems(&sink).1.is_empty());
    assert!(fixture.downloaded_mod().is_file());

    // Nothing is left to download, which is when a sync does the least.
    write(
        &fixture.game_folder().join("Morrowind.esm"),
        "cleaned by a tool",
    );
    let (outcome, _) = fixture.sync().await;
    let problem = outcome.game_files_problem.expect("told at the next sync");
    assert_eq!(
        faults(&problem),
        vec![("Morrowind.esm", GameFileFault::WrongEdition)]
    );
    assert!(!outcome.validation.valid);
}
