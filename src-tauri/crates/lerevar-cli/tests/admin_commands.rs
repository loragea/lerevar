//! End-to-end test of `lerevar-cli admin` against the real host.
//!
//! Boots the same axum router `lerevar-host` serves, in-process on an
//! ephemeral port over a temporary instance — the pattern
//! `lerevar-core`'s `tests/admin_api.rs` and `tests/admin_staging_api.rs` use
//! — and then drives it through this crate's own command functions rather
//! than through `curl`. So what it checks is the CLI's half: the routes it
//! picks, the load-order edit it computes, the name it derives from an
//! archive, and the errors it surfaces from the host.
//!
//! The walk is the one `docs/headless-hosting.md` documents: status, upload,
//! enable, apply — and then a restart, which this host refuses with a 409
//! because no process manager is wired into its context (the desktop app and
//! a `--sync-only` daemon are in the same position).

use std::io::Write;
use std::sync::Arc;

use lerevar_cli::cli::{AdminAction, AdminOptions, DownloadPageAction, ServerAction};
use lerevar_core::admin::{add_admin, ROLE_ADMIN};
use lerevar_core::admin_client::AdminClient;
use lerevar_core::hosted_servers::{FirstServer, HostedServers, ListedServer, Management, Runner};
use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};

const INSTANCE_ID: &str = "cli-instance";
const INSTANCE_NAME: &str = "CLI Instance";
const NEW_PACKAGE: &str = "New Mod";

fn write(path: &std::path::Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

/// A zip holding one plugin and one asset under a top-level directory, the
/// shape a mod archive actually has.
fn wrapped_zip(path: &std::path::Path) {
    let mut buffer = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
        for (name, bytes) in [
            (
                format!("{NEW_PACKAGE}/new.esp"),
                b"New Mod plugin payload".as_slice(),
            ),
            (
                format!("{NEW_PACKAGE}/textures/new.dds"),
                b"new texture bytes".as_slice(),
            ),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    write(path, &buffer);
}

/// Runs one command and returns what a person would have seen on stdout.
async fn run(
    client: &AdminClient,
    options: &AdminOptions,
    action: AdminAction,
) -> Result<String, String> {
    let mut out = Vec::new();
    lerevar_cli::admin::run(client, options, &action, &mut out).await?;
    Ok(String::from_utf8(out).expect("command output is UTF-8"))
}

#[tokio::test]
async fn the_cli_walks_a_package_from_upload_to_applied() {
    walk_a_package(None).await;
}

/// Every request a command sends goes below the name in the address.
#[tokio::test]
async fn the_cli_does_the_same_at_an_address_with_a_path() {
    walk_a_package(Some("friday")).await;
}

/// On a host's only server, or on the one with this name beside another.
async fn walk_a_package(name: Option<&str>) {
    // ---- FIXTURE: a hosted instance with one package already in data/ ------------
    let root = std::env::temp_dir().join(format!(
        "lerevar-cli-admin-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let instance_root = root.join("instance");
    let data_dir = instance_root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    write(&data_dir.join("ModA/plugin.esp"), b"ModA plugin payload");
    write(&data_dir.join("ModA/textures/a.dds"), b"ModA texture bytes");

    let tes3mp_dir = instance_root.join("tes3mp");
    write(
        &tes3mp_dir.join("tes3mp-server-default.cfg"),
        b"[General]\nhostname = CLI Test\nport = 25565\npassword = swordfish\n",
    );
    std::fs::create_dir_all(tes3mp_dir.join("server/data")).unwrap();
    write(
        &tes3mp_dir.join("server/scripts/config.lua"),
        b"config = {}\n",
    );

    let mut no_progress = None;
    scan_and_merge_load_order(&data_dir, &mut no_progress).expect("scan");
    let load_order = load_load_order(&data_dir).expect("load order");
    build_manifest(
        INSTANCE_ID,
        INSTANCE_NAME,
        &instance_root,
        &data_dir,
        &load_order,
        &mut no_progress,
    )
    .expect("build manifest");

    // ---- HOST: no process manager, which is why restart below is a 409 ----------
    let sync_host = new_shared_sync_host();
    {
        let mut host = sync_host.lock().unwrap();
        host.hosting_instance_id = Some(INSTANCE_ID.to_string());
        host.hosting_data_dir = Some(data_dir.clone());
        host.hosting_instance_root = Some(instance_root.clone());
        host.hosting_sync_password = Some("swordfish".to_string());
    }
    let ctx =
        ServerContext::builder(sync_host.clone(), new_shared_hosting_manifest_cache()).shared();

    let listener = try_bind(0).await.expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    let app = match name {
        None => router(ctx),
        Some(name) => {
            // It hosts nothing, so whatever reaches it is refused.
            let first =
                ServerContext::new(new_shared_sync_host(), new_shared_hosting_manifest_cache());
            let servers = Arc::new(HostedServers::with_others(first, [name.to_string()]));
            servers.host(name, ctx);
            servers.router()
        }
    };
    let server = tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    let created = add_admin(&data_dir, "ada", ROLE_ADMIN).expect("add admin");
    let bare = format!("http://127.0.0.1:{port}");
    let (host, address) = match name {
        None => ("127.0.0.1".to_string(), bare),
        Some(name) => (format!("{bare}/{name}/"), format!("{bare}/{name}")),
    };
    let options = AdminOptions {
        host: Some(host),
        port,
        token: Some(created.token.clone()),
        ..AdminOptions::default()
    };
    let client = lerevar_cli::admin::connect(&options).await.expect("client");
    assert_eq!(client.base_url(), address);
    let json_options = AdminOptions {
        json: true,
        ..AdminOptions::default()
    };

    // ---- STATUS: before anything is staged --------------------------------------
    let text = run(&client, &options, AdminAction::Status).await.unwrap();
    assert!(text.contains(INSTANCE_NAME), "{text}");
    assert!(text.contains(INSTANCE_ID), "{text}");
    assert!(text.contains("1 package, 1 plugin enabled"), "{text}");
    assert!(text.contains("nothing staged"), "{text}");
    assert!(
        text.contains("supervises no game server"),
        "a context with no process manager cannot say: {text}"
    );

    // `--json` is the same request, printed as the host sent it.
    let raw = run(&client, &json_options, AdminAction::Status)
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("--json emits the raw body");
    assert_eq!(parsed["instanceId"], serde_json::json!(INSTANCE_ID));
    assert_eq!(parsed["pendingChanges"], serde_json::Value::Null);

    // ---- UPLOAD: the package name comes from the archive's file name ------------
    let archive = root.join(format!("{NEW_PACKAGE}.zip"));
    wrapped_zip(&archive);
    let text = run(
        &client,
        &options,
        AdminAction::Upload {
            archive: archive.clone(),
            name: None,
        },
    )
    .await
    .unwrap();
    assert!(
        text.contains(&format!("Staged \"{NEW_PACKAGE}\"")),
        "{text}"
    );
    assert!(text.contains("new.esp"), "{text}");
    assert!(text.contains("mod,"), "{text}");
    assert!(
        !text.contains("already in data/"),
        "the host has never had this package: {text}"
    );

    let text = run(&client, &options, AdminAction::Status).await.unwrap();
    assert!(text.contains("1 upload"), "{text}");
    assert!(text.contains("staged by ada"), "{text}");

    // ---- ENABLE: a staged package has no load-order entry until an apply --------
    let text = run(
        &client,
        &options,
        AdminAction::Enable {
            name: NEW_PACKAGE.to_string(),
        },
    )
    .await
    .unwrap();
    assert!(
        text.contains(&format!("Enabled \"{NEW_PACKAGE}\"")),
        "{text}"
    );
    assert!(
        text.contains("a load order"),
        "the edit is staged too: {text}"
    );

    // ---- APPLY -------------------------------------------------------------------
    let text = run(&client, &options, AdminAction::Apply).await.unwrap();
    assert!(text.contains("Applied."), "{text}");
    assert!(text.contains("2 packages"), "{text}");
    assert!(text.contains(INSTANCE_NAME), "{text}");

    assert!(
        data_dir.join(NEW_PACKAGE).join("new.esp").is_file(),
        "apply moves the staged tree into data/"
    );
    let applied = load_load_order(&data_dir).expect("load order after apply");
    let entry = applied
        .entries
        .iter()
        .find(|entry| entry.relative_dir == NEW_PACKAGE)
        .expect("the enabled package survived the apply's rescan");
    assert!(entry.enabled);

    let text = run(&client, &options, AdminAction::Status).await.unwrap();
    assert!(text.contains("2 packages, 2 plugins enabled"), "{text}");
    assert!(text.contains("nothing staged"), "{text}");

    // ---- DOWNLOAD PAGE: live at once, and shown by status ------------------------
    let set = AdminAction::DownloadPage {
        action: DownloadPageAction::Set {
            address: "https://example.org/tes3mp".to_string(),
        },
    };
    let text = run(&client, &options, set).await.unwrap();
    assert!(text.contains("https://example.org/tes3mp"), "{text}");
    let text = run(&client, &options, AdminAction::Status).await.unwrap();
    assert!(text.contains("https://example.org/tes3mp"), "{text}");
    let remove = AdminAction::DownloadPage {
        action: DownloadPageAction::Remove,
    };
    let text = run(&client, &options, remove).await.unwrap();
    assert!(text.contains("removed"), "{text}");
    let text = run(&client, &options, AdminAction::Status).await.unwrap();
    assert!(!text.contains("example.org"), "{text}");

    // ---- RESTART: refused, because this host supervises no game server ----------
    let error = run(&client, &options, AdminAction::Restart { yes: true })
        .await
        .expect_err("a host with no process manager has nothing to restart");
    assert!(
        error.contains("nothing to restart"),
        "the host's own 409 message must come through: {error}"
    );

    server.abort();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_wrong_token_and_an_unreachable_host_fail_differently() {
    let root = std::env::temp_dir().join(format!(
        "lerevar-cli-admin-errors-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let data_dir = root.join("instance/data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut host = sync_host.lock().unwrap();
        host.hosting_instance_id = Some(INSTANCE_ID.to_string());
        host.hosting_data_dir = Some(data_dir.clone());
        host.hosting_instance_root = Some(root.join("instance"));
    }
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache()).shared();
    let listener = try_bind(0).await.expect("bind ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    let server = tokio::spawn(async move {
        let _ = serve(listener, router(ctx)).await;
    });

    add_admin(&data_dir, "ada", ROLE_ADMIN).expect("add admin");
    let options = AdminOptions::default();

    // A token the store does not know: the host's 401 message, not a panic.
    let wrong = AdminClient::new("127.0.0.1", port, "f".repeat(64)).unwrap();
    let error = run(&wrong, &options, AdminAction::Status)
        .await
        .expect_err("an unrecognised token is refused");
    assert!(error.to_lowercase().contains("token"), "{error}");
    assert!(
        !error.contains(&"f".repeat(64)),
        "an error must never echo the token: {error}"
    );

    server.abort();

    // Nothing listening any more: the message names the address it tried, so
    // a wrong --host or --port is diagnosable from the one line.
    let dead = AdminClient::new("127.0.0.1", port, "irrelevant".to_string()).unwrap();
    let error = run(&dead, &options, AdminAction::Status)
        .await
        .expect_err("a connection failure is an error, not an empty status");
    assert!(
        error.contains(&format!("http://127.0.0.1:{port}")),
        "{error}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// Makes every server ready at once, with nothing in it.
struct AtOnce;

impl Runner for AtOnce {
    fn make_ready(
        &self,
        server: &ListedServer,
        _just_made: bool,
    ) -> Result<Arc<ServerContext>, String> {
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

#[cfg(unix)]
#[tokio::test]
async fn the_cli_removes_restores_and_purges_a_server() {
    let root = std::env::temp_dir().join(format!("lerevar-cli-servers-{}", uuid::Uuid::new_v4()));
    let first = root.join("first");
    write(
        &root.join("friday/tes3mp/tes3mp-server-default.cfg"),
        b"[General]\nport = 25566\n",
    );
    let now = "2026-01-01T00:00:00Z";
    let list = serde_json::json!({"version": 1, "servers": [{
        "name": "friday", "id": "1", "displayName": "Friday evenings", "createdAt": now,
        "createdBy": "ada"}]});
    write(&root.join("servers.json"), list.to_string().as_bytes());
    std::fs::create_dir_all(first.join("data")).unwrap();

    let sync_host = new_shared_sync_host();
    sync_host.lock().unwrap().hosting_data_dir = Some(first.join("data"));
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache()).shared();
    let first_server = FirstServer {
        id: "first".to_string(),
        root: first.clone(),
        data_dir: first.join("data"),
    };
    let management = Management::new(
        root.clone(),
        first_server,
        Some(25566..=25567),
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
    assert!(text.contains("game port 25566"), "{text}");
    assert!(text.contains("room for 1 more server."), "{text}");

    let remove = |name: &str| ServerAction::Remove {
        name: name.to_string(),
        yes,
    };
    let text = ask(remove("friday")).await.unwrap();
    assert!(text.contains("Friday evenings is removed"), "{text}");
    assert!(text.contains("by ada"), "{text}");
    assert!(text.contains("can be deleted for good from"), "{text}");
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
    let _ = std::fs::remove_dir_all(&root);
}
