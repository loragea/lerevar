//! `lerevar-cli admin settings` against the routes of a server without a game, where a
//! change is in force at once.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_cli::admin::render;
use lerevar_cli::cli::{AdminAction, AdminOptions, SettingsAction};
use lerevar_core::admin::{add_admin, AdminServerSettings, ROLE_ADMIN};
use lerevar_core::admin_client::AdminClient;
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind, Router};
use lerevar_core::process_manager::ProcessManager;
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn client(app: Router, token: &str) -> AdminClient {
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(serve(listener, app));
    AdminClient::new("127.0.0.1", port, token.to_string()).unwrap()
}

/// What a person sees who runs `admin settings`, or `admin settings set`.
async fn settings(client: &AdminClient, action: Option<SettingsAction>) -> Result<String, String> {
    let action = AdminAction::Settings { action };
    let mut out = Vec::new();
    lerevar_cli::admin::run(client, &AdminOptions::default(), &action, &mut out).await?;
    Ok(String::from_utf8(out).unwrap())
}

fn set(max_players: Option<u32>, password_file: Option<&Path>) -> Option<SettingsAction> {
    Some(SettingsAction::Set {
        display_name: None,
        max_players,
        password_file: password_file.map(Path::to_path_buf),
        password_from_env: false,
        listed: None,
    })
}

#[tokio::test]
async fn the_cli_shows_and_changes_the_settings_of_a_server() {
    let root = std::env::temp_dir().join(format!("lerevar-cli-settings-{}", uuid::Uuid::new_v4()));
    let _folder = Folder(root.clone());
    let cfg = root.join("tes3mp/tes3mp-server-default.cfg");
    std::fs::create_dir_all(root.join("tes3mp")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    let before = "[General]\nport = 1\nmaximumPlayers = 4\npassword = swordfish\n";
    std::fs::write(&cfg, before).unwrap();
    let sync_host = new_shared_sync_host();
    {
        let mut hosted = sync_host.lock().unwrap();
        hosted.hosting_instance_id = Some("first".to_string());
        hosted.hosting_data_dir = Some(root.join("data"));
        hosted.hosting_instance_root = Some(root.clone());
    }
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache())
        .with_process_manager(Arc::new(ProcessManager::new()));
    let ada = add_admin(&root.join("data"), "ada", ROLE_ADMIN).unwrap();
    let client = client(router(ctx.shared()), &ada.token).await;

    let text = settings(&client, None).await.unwrap();
    assert!(text.contains("Room for    4 players\n"), "{text}");
    assert!(text.contains("Password    yes\n"), "{text}");
    assert!(text.contains("config.json"), "{text}");
    assert!(text.contains("Listed      no\n"), "{text}");
    let error = settings(&client, set(None, None)).await.unwrap_err();
    assert!(error.contains("--password-file"), "{error}");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before);

    let password = root.join("password");
    std::fs::write(&password, "not to be seen\n").unwrap();
    let text = settings(&client, set(Some(9), Some(&password)));
    let text = text.await.unwrap();
    assert!(text.contains("Room for    9 players\n"), "{text}");
    assert!(text.contains("No restart is due."), "{text}");
    assert!(!text.contains("not to be seen"), "{text}");
    let after = before.replace("= 4", "= 9");
    let after = after.replace("swordfish", "not to be seen");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), after);

    let listed = SettingsAction::Set {
        display_name: None,
        max_players: None,
        password_file: None,
        password_from_env: false,
        listed: Some(true),
    };
    let text = settings(&client, Some(listed)).await.unwrap();
    assert!(text.contains("Listed      yes"), "{text}");
    let after = after + "[MasterServer]\nenabled = true\n";
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), after);

    std::fs::write(&password, " not to be seen").unwrap();
    let error = settings(&client, set(None, Some(&password)));
    let error = error.await.unwrap_err();
    assert!(error.contains("begins or ends with a blank"), "{error}");
    assert!(!error.contains("not to be seen"), "{error}");
}

#[test]
fn a_restart_that_is_due_is_named_with_its_command() {
    let changed = AdminServerSettings {
        display_name: "Friday evenings".to_string(),
        display_name_fixed_because: None,
        max_players: Some(8),
        has_password: true,
        listed_publicly: None,
        wait_for_restart: true,
    };
    let mut out = Vec::new();
    render::settings(&changed, "https://example.org/friday", &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let command = "lerevar-cli admin --host https://example.org/friday restart\n";
    assert!(text.contains(command), "{text}");
    assert!(!text.contains("No restart is due"), "{text}");
    // An older host does not say, and then nor do we.
    assert!(!text.contains("Listed"), "{text}");
}

#[tokio::test]
async fn a_host_from_before_these_routes_is_said_to_be_older() {
    let client = client(Router::new(), "a token").await;
    for action in [None, set(Some(9), None)] {
        let error = settings(&client, action).await.unwrap_err();
        assert!(error.contains("an older version of Lerevar"), "{error}");
    }
}
