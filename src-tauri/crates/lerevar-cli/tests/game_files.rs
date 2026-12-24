//! `lerevar-cli sync` for a player without the game files the host needs.
//!
//! Runs the real binary against a real host, because what is checked is what
//! `run` does around core's check: it comes before `--install-runtime`
//! installs anything, and the player reads the message on stderr. The runtime
//! here is a folder that does not exist, so trying to install it is an error
//! and exit code 2.
//!
//! Linux only: the XDG variables are what keep the binary away from the
//! OpenMW configuration of whoever runs the test.
#![cfg(target_os = "linux")]

use std::path::Path;

use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// Serves one mod to players who are to have the host's `Tribunal.esm`
/// themselves (a few made-up bytes here), and returns the port.
async fn start_host(root: &Path) -> u16 {
    let instance_root = root.join("host");
    let data_dir = instance_root.join("data");
    write(&data_dir.join("ModA/plugin.esp"), "a mod");
    write(
        &instance_root.join("tes3mp/tes3mp-server-default.cfg"),
        "[General]\nport = 25565\npassword = \n",
    );
    write(
        &instance_root.join("tes3mp/server/scripts/config.lua"),
        "config = {}\n",
    );
    std::fs::create_dir_all(instance_root.join("tes3mp/server/data")).unwrap();
    let game = root.join("host-game");
    write(&game.join("Tribunal.esm"), "the host's Tribunal");

    let mut no_progress = None;
    scan_and_merge_load_order(&data_dir, &mut no_progress).unwrap();
    let mut load_order = load_load_order(&data_dir).unwrap();
    load_order.base_game_data = Some(game.display().to_string());
    build_manifest(
        "host",
        "Host",
        &instance_root,
        &data_dir,
        &load_order,
        &mut no_progress,
    )
    .unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut host = sync_host.lock().unwrap();
        host.hosting_instance_id = Some("host".to_string());
        host.hosting_data_dir = Some(data_dir);
        host.hosting_instance_root = Some(instance_root);
    }
    let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = serve(listener, router(ctx)).await;
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_game_file_stops_the_run_before_the_runtime_is_installed() {
    let root = std::env::temp_dir().join(format!("lerevar-cli-game-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let port = start_host(&root).await;

    let player_game = root.join("player-game");
    std::fs::create_dir_all(&player_game).unwrap();
    let instance_root = root.join("player");
    write(
        &instance_root.join("data/.lerevar/load-order.json"),
        &serde_json::json!({
            "version": 1,
            "baseGameData": player_game,
            "entries": [],
        })
        .to_string(),
    );
    let config = root.join("config.json");
    write(
        &config,
        &serde_json::json!({
            "onboardingComplete": true,
            "syncPort": 25567,
            "syncedInstances": [{
                "id": "player",
                "name": "Player",
                "description": "",
                "path": instance_root,
                "dataDir": instance_root.join("data"),
                "runtime": {"kind": "localDirectory", "path": root.join("no-runtime-here")},
                "remoteHost": "127.0.0.1",
                "remoteSyncPort": port,
            }],
        })
        .to_string(),
    );

    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_lerevar-cli"))
        .args(["sync", "--instance", "player", "--install-runtime"])
        .arg("--config")
        .arg(&config)
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("XDG_DATA_HOME", root.join("xdg-data"))
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stdout.contains("\"game-files-problem\""), "{stdout}");
    for said in [
        "Tribunal.esm",
        &player_game.display().to_string(),
        "--onboard",
    ] {
        assert!(stderr.contains(said), "{said} is not in: {stderr}");
    }

    let _ = std::fs::remove_dir_all(&root);
}
