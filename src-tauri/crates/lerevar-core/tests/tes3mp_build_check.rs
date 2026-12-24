//! The TES3MP build check against a real host: each side reads its own build
//! from its own install, the host's travels in what every sync fetches, and a
//! difference blocks the launch before a game is started.

use std::path::Path;
use std::sync::Arc;

use lerevar_core::data::InstanceConfig;
use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::reporter::CollectingEventSink;
use lerevar_core::runtime::{save_download_page, DownloadPage, RuntimeSource, TrustedRuntimeRepos};
use lerevar_core::sync_client::{sync_if_needed, SyncCoordinator, SyncOutcome};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

const OFFICIAL: &str = "68954091c54d0596037c4fb54d2812313b7582a1";
const FORK: &str = "f5d26f9ddc8c091b113cfcd9142959c1c7c8a92d";
const PAGE: &str = "https://example.org/tes3mp";

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// As much of a TES3MP install as a sync and this check look at, one folder
/// down as the official archives have it.
fn install(instance_root: &Path, build: &str) {
    let install = instance_root.join("tes3mp/TES3MP");
    write(
        &install.join("resources/version"),
        &format!("0.47.0\n{build}\n"),
    );
    for exe in ["tes3mp", "tes3mp-server"] {
        write(&install.join(exe), "");
    }
    for cfg in ["tes3mp-client-default.cfg", "tes3mp-server-default.cfg"] {
        write(&install.join(cfg), "[General]\nport = 25565\npassword = \n");
    }
    write(&install.join("server/scripts/config.lua"), "config = {}\n");
    std::fs::create_dir_all(install.join("server/data")).unwrap();
}

async fn start_host(instance_root: &Path) -> u16 {
    let data_dir = instance_root.join("data");
    write(&data_dir.join("ModA/plugin.esp"), "a mod");
    let mut no_progress = None;
    scan_and_merge_load_order(&data_dir, &mut no_progress).unwrap();
    let load_order = load_load_order(&data_dir).unwrap();
    build_manifest(
        "host",
        "Host",
        instance_root,
        &data_dir,
        &load_order,
        &mut no_progress,
    )
    .unwrap();

    save_download_page(&data_dir, DownloadPage::parse(PAGE).ok().as_ref()).unwrap();
    let sync_host = new_shared_sync_host();
    {
        let mut host = sync_host.lock().unwrap();
        host.hosting_instance_id = Some("host".to_string());
        host.hosting_data_dir = Some(data_dir);
        host.hosting_instance_root = Some(instance_root.to_path_buf());
    }
    let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = serve(listener, router(ctx)).await;
    });
    port
}

async fn sync(instance: &InstanceConfig) -> (SyncOutcome, usize) {
    let sink = Arc::new(CollectingEventSink::default());
    let outcome = sync_if_needed(
        sink.clone(),
        Arc::new(SyncCoordinator::new()),
        instance,
        false,
        &TrustedRuntimeRepos::builtin_only(),
        None,
        &[],
    )
    .await
    .expect("sync");
    let reported = sink
        .events()
        .iter()
        .filter(|(name, _)| *name == "runtime-mismatch")
        .count();
    (outcome, reported)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_learns_of_another_build_at_every_sync() {
    let root = std::env::temp_dir().join(format!("lerevar-build-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let host_root = root.join("host");
    install(&host_root, OFFICIAL);
    let port = start_host(&host_root).await;

    let client_root = root.join("client");
    let data_dir = client_root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    // The source that had nothing to compare before: a folder has no tag.
    let instance = InstanceConfig {
        id: "client".to_string(),
        name: "Client".to_string(),
        description: String::new(),
        path: client_root.to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        release_id: None,
        runtime: Some(RuntimeSource::LocalDirectory {
            path: "/opt/tes3mp".to_string(),
        }),
        runtime_hint: None,
        remote_host: Some("127.0.0.1".to_string()),
        remote_sync_port: Some(port),
        last_synced_at: None,
        tes3mp_server_port: None,
        sync_password: None,
    };

    install(&client_root, FORK);
    let (outcome, reported) = sync(&instance).await;
    assert!(outcome.validation.valid, "the mods still sync");
    assert!(outcome.blocks_launch());
    assert_eq!(reported, 1);
    let mismatch = outcome.runtime_mismatch.unwrap();
    assert_eq!(mismatch.download_page, DownloadPage::parse(PAGE).ok());

    install(&client_root, OFFICIAL);
    let (outcome, reported) = sync(&instance).await;
    assert!(outcome.ready_to_launch());
    assert_eq!(outcome.runtime_mismatch, None);
    assert_eq!(reported, 0);

    // The host moves to another build without touching its mods.
    install(&host_root, FORK);
    assert!(sync(&instance).await.0.blocks_launch());

    // A host that does not say, as one older than the field.
    install(&host_root, "");
    assert_eq!(sync(&instance).await.0.runtime_mismatch, None);

    let _ = std::fs::remove_dir_all(&root);
}
