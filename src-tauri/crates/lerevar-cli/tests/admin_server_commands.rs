//! `lerevar-cli admin server …` against the routes of a host whose servers are ready
//! at once.

#![cfg(unix)]

use std::path::Path;
use std::sync::Arc;

use lerevar_cli::cli::{AdminAction, AdminOptions, ServerAction};
use lerevar_core::admin::{add_admin, ROLE_ADMIN};
use lerevar_core::admin_client::AdminClient;
use lerevar_core::hosted_servers::{FirstServer, HostedServers, ListedServer, Management, Runner};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{serve, try_bind};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

fn write(path: &Path, contents: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

struct Folder(std::path::PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs one command and returns what a person would have seen on stdout.
async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: AdminAction,
) -> Result<String, String> {
    let mut out = Vec::new();
    lerevar_cli::admin::run(client, options, &action, &mut out).await?;
    Ok(String::from_utf8(out).unwrap())
}

/// Makes every server ready at once, with nothing in it.
struct AtOnce;

impl Runner for AtOnce {
    fn make_ready(&self, server: &ListedServer, _: bool) -> Result<Arc<ServerContext>, String> {
        let ctx =
            ServerContext::builder(new_shared_sync_host(), new_shared_hosting_manifest_cache());
        Ok(ctx.with_name(&server.name).shared())
    }

    fn start(&self, _: Arc<ServerContext>) -> bool {
        true
    }

    fn forget(&self, _: &str) {}

    fn is_ending(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn the_cli_makes_removes_restores_and_purges_servers() {
    let root = std::env::temp_dir().join(format!("lerevar-cli-servers-{}", uuid::Uuid::new_v4()));
    let _folder = Folder(root.clone());
    let first = root.join("first");
    for name in ["first", "friday"] {
        let tes3mp = root.join(name).join("tes3mp");
        write(
            &tes3mp.join("tes3mp-server-default.cfg"),
            b"[General]\nport = 1\npassword = a\n",
        );
        write(&tes3mp.join("server/scripts/config.lua"), b"config = {}\n");
        std::fs::create_dir_all(tes3mp.join("server/data")).unwrap();
    }
    let free = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let game_port = free.local_addr().unwrap().port();
    drop(free);
    let now = "2026-01-01T00:00:00Z";
    let list = serde_json::json!({"version": 1, "servers": [{
        "name": "friday", "id": "1", "displayName": "Friday evenings", "createdAt": now,
        "createdBy": "ada"}]});
    write(&root.join("servers.json"), list.to_string().as_bytes());
    std::fs::create_dir_all(first.join("data")).unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut hosted = sync_host.lock().unwrap();
        hosted.hosting_data_dir = Some(first.join("data"));
        hosted.hosting_instance_root = Some(first.clone());
    }
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache()).shared();
    let first_server = FirstServer {
        id: "first".to_string(),
        root: first.clone(),
        data_dir: first.join("data"),
    };
    let management = Management::new(
        root.clone(),
        first_server,
        Some(game_port..=game_port),
        vec![],
        Arc::new(AtOnce),
    );
    let servers = HostedServers::with_others(ctx, ["friday".to_string()]);
    let servers = Arc::new(servers.with_management(Ok(management)));
    let friday =
        ServerContext::builder(new_shared_sync_host(), new_shared_hosting_manifest_cache());
    servers.host("friday", friday.with_name("friday").shared());

    let listener = try_bind(0).await.expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    let app = servers.router();
    let server = tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });
    let ada = add_admin(&first.join("data"), "ada", ROLE_ADMIN).expect("add admin");
    let options = AdminOptions {
        host: Some("127.0.0.1".to_string()),
        port,
        token: Some(ada.token.clone()),
        ..AdminOptions::default()
    };
    let client = lerevar_cli::admin::connect(&options).await.expect("client");
    let ask = async |action| run(&client, &options, AdminAction::Server { action }).await;
    let (name, yes) = ("friday".to_string(), true);

    let text = ask(ServerAction::List).await.unwrap();
    assert!(
        text.contains(&format!(
            "http://127.0.0.1:{port}/friday\n    Friday evenings runs"
        )),
        "{text}"
    );
    assert!(text.contains("game port 1\n"), "{text}");
    assert!(text.contains("room for 1 more server."), "{text}");

    let remove = |name: &str| ServerAction::Remove {
        name: name.to_string(),
        yes,
    };
    let text = ask(remove("friday")).await.unwrap();
    assert!(text.contains("Friday evenings is removed"), "{text}");
    assert!(text.contains("by ada"), "{text}");
    assert!(text.contains("can be deleted for good from"), "{text}");
    assert!(text.contains("kept for 30 days"), "{text}");
    let too_early = ask(ServerAction::Purge {
        name: name.clone(),
        yes,
    });
    let error = too_early.await.unwrap_err();
    assert!(error.contains("kept for 30 days"), "{error}");
    let text = ask(ServerAction::Restore { name: name.clone() }).await;
    assert!(text.unwrap().contains("Friday evenings runs"));

    // With its folder gone there is nothing to keep.
    ask(remove("friday")).await.unwrap();
    std::fs::remove_dir_all(root.join("friday")).unwrap();
    let text = ask(ServerAction::Purge { name, yes }).await.unwrap();
    assert!(text.contains("Deleted \"friday\""), "{text}");
    let error = ask(remove("friday")).await.unwrap_err();
    assert!(error.contains("no server"), "{error}");

    let password_file = root.join("password");
    write(&password_file, b"not to be seen\n");
    let add = |name: &str| ServerAction::Add {
        name: name.to_string(),
        display_name: "Monday nights".to_string(),
        password_file: Some(password_file.clone()),
        max_players: Some(4),
        copy_of: None,
        without_mods: true,
    };
    let text = ask(add("monday")).await.unwrap();
    assert!(text.contains("Monday nights runs"), "{text}");
    assert!(text.contains(&format!("game port {game_port}")), "{text}");
    assert!(!text.contains("not to be seen"), "{text}");
    let cfg = root.join("monday/tes3mp/tes3mp-server-default.cfg");
    let cfg = std::fs::read_to_string(cfg).unwrap();
    assert!(cfg.contains("password = not to be seen\n"), "{cfg}");
    assert!(cfg.contains("maximumPlayers = 4\n"), "{cfg}");
    let error = ask(add("tuesday")).await.unwrap_err();
    assert!(error.contains("game port"), "{error}");

    let text = ask(remove("monday")).await.unwrap();
    assert!(text.contains("`server purge` can delete it"), "{text}");
    assert!(!text.contains("30 days"), "{text}");
    assert!(text.contains("`server restore monday`"), "{text}");

    // A name that would be another address does not leave this machine.
    let error = ask(remove("../status")).await.unwrap_err();
    assert!(!error.contains("host"), "{error}");

    // The servers are the host's, whichever of them the command names.
    let at_friday = AdminOptions {
        host: options.host.clone(),
        port,
        server: Some("friday".to_string()),
        token: options.token.clone(),
        ..AdminOptions::default()
    };
    let its_own = lerevar_cli::admin::connect(&at_friday).await.unwrap();
    assert_eq!(
        its_own.base_url(),
        format!("http://127.0.0.1:{port}/friday")
    );
    let action = AdminAction::Server {
        action: ServerAction::List,
    };
    let error = run(&client, &at_friday, action).await.unwrap_err();
    assert!(error.contains("--server"), "{error}");

    server.abort();
}
