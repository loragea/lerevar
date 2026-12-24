//! Several servers under one address: which one a request reaches, with whose
//! password and by whose word, also while a co-admin takes one of them away.

mod co_admin_host;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use co_admin_host::{scratch, write, zip};
use lerevar_core::admin::{
    add_admin, admins_file_path, ADMIN_REQUEST_EVENT, ROLE_ADMIN, ROLE_TEST_STATUS_ONLY,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{
    apply_changes_seen, discard_changes_seen, edit_server, read_server, remove_package,
    set_download_page,
};
use lerevar_core::admin_client::{AdminAddress, AdminClient, AdminUploads, SavedHosts};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::hosted_servers::{
    FirstServer, HostedServers, ListedServer, Management, NotHosted, Runner,
};
use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind, Router};
use lerevar_core::process_manager::ProcessManager;
use lerevar_core::reporter::{CollectingEventSink, EventSink};
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_auth::SYNC_PASSWORD_HEADER;
use lerevar_core::sync_client::{resolve_reachable_address, sync_if_needed, SyncCoordinator};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

const FIRST_PASSWORD: &str = "swordfish";
const FRIDAY_PASSWORD: &str = "guar";

/// One server of the host, called after its folder, with one mod of that name.
struct Server {
    root: PathBuf,
    ctx: Arc<ServerContext>,
    journal: Arc<CollectingEventSink>,
}

/// A host with a server at the bare address and one called `friday`.
struct Host {
    root: PathBuf,
    first: Server,
    friday: Server,
    servers: Arc<HostedServers>,
    address: String,
    token: String,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn server(host: &Path, name: &str, password: &str) -> Server {
    let root = host.join(name);
    let data_dir = root.join("data");
    let cfg = format!("[General]\nport = 25565\npassword = {password}\n");
    write(
        &root.join("tes3mp/tes3mp-server-default.cfg"),
        cfg.as_bytes(),
    );
    write(
        &root.join("tes3mp/server/scripts/config.lua"),
        b"config = {}\n",
    );
    std::fs::create_dir_all(root.join("tes3mp/server/data")).unwrap();
    write(
        &data_dir.join(format!("Mod of {name}/{name}.esp")),
        name.as_bytes(),
    );
    scan_and_merge_load_order(&data_dir, &mut None).unwrap();
    let order = load_load_order(&data_dir).unwrap();
    build_manifest(name, name, &root, &data_dir, &order, &mut None).unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut hosted = sync_host.lock().unwrap();
        hosted.hosting_instance_id = Some(name.to_string());
        hosted.hosting_data_dir = Some(data_dir);
        hosted.hosting_instance_root = Some(root.clone());
        hosted.hosting_sync_password = Some(password.to_string());
    }
    let journal = Arc::new(CollectingEventSink::default());
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache())
        .with_sink(journal.clone() as Arc<dyn EventSink>)
        .with_admins_file(admins_file_path(&host.join("first/data")))
        .with_process_manager(Arc::new(ProcessManager::new()));
    let ctx = match name {
        "first" => ctx,
        name => ctx.with_name(name),
    };
    let ctx = ctx.shared();
    Server { root, ctx, journal }
}

async fn listen(app: Router) -> String {
    let listener = try_bind(0).await.unwrap();
    let address = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(serve(listener, app));
    address
}

impl Host {
    async fn start() -> Self {
        let root = scratch("by-name");
        let first = server(&root, "first", FIRST_PASSWORD);
        let friday = server(&root, "friday", FRIDAY_PASSWORD);
        let names = ["friday", "sunday"].map(str::to_string);
        let servers = Arc::new(HostedServers::with_others(first.ctx.clone(), names));
        servers.host("friday", friday.ctx.clone());
        let address = listen(servers.router()).await;
        let created = add_admin(&root.join("first/data"), "ada", ROLE_ADMIN).unwrap();
        Self {
            root,
            first,
            friday,
            servers,
            address,
            token: created.token,
        }
    }
}

/// What a request was answered.
#[derive(Debug, PartialEq)]
struct Reply {
    status: StatusCode,
    kind: Option<String>,
    body: String,
}

async fn ask(
    method: Method,
    address: &str,
    password: Option<&str>,
    token: Option<&str>,
    body: Vec<u8>,
) -> Reply {
    let mut request = reqwest::Client::new()
        .request(method, address)
        .timeout(Duration::from_secs(60))
        .body(body);
    if let Some(password) = password {
        request = request.header(SYNC_PASSWORD_HEADER, password);
    }
    if let Some(token) = token {
        request = request
            .bearer_auth(token)
            .header("Content-Type", "application/json");
    }
    let reply = request.send().await.unwrap();
    Reply {
        status: reply.status(),
        kind: reply
            .headers()
            .get("content-type")
            .map(|kind| kind.to_str().unwrap().to_string()),
        body: reply.text().await.unwrap(),
    }
}

async fn get(address: &str, password: &str) -> Reply {
    ask(Method::GET, address, Some(password), None, Vec::new()).await
}

/// Every file of a server, but for the list of co-admins.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if !path.ends_with("admins.json") {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// The routes of a server, `{id}` being that of its one package, and what is
/// sent there.
fn routes() -> Vec<(Method, &'static str, Vec<u8>)> {
    let order = json!({"version": 1, "entries": []})
        .to_string()
        .into_bytes();
    let page = json!({"address": "https://example.org/x"}).to_string();
    vec![
        (Method::GET, "/health", vec![]),
        (Method::GET, "/ping", vec![]),
        (Method::GET, "/", vec![]),
        (Method::GET, "/manifest", vec![]),
        (Method::GET, "/manifest?and=more", vec![]),
        (Method::POST, "/download", vec![]),
        (Method::GET, "/packages/{id}/files/friday.esp", vec![]),
        (Method::GET, "/packages/{id}/files/nothing.esp", vec![]),
        (Method::GET, "/admin/status", vec![]),
        (Method::GET, "/admin/load-order", vec![]),
        (Method::POST, "/admin/load-order", order),
        (
            Method::PUT,
            "/admin/packages/New%20Mod",
            b"no archive".to_vec(),
        ),
        (Method::DELETE, "/admin/packages/Mod%20of%20friday", vec![]),
        (Method::POST, "/admin/discard", vec![]),
        (Method::POST, "/admin/download-page", page.into_bytes()),
        (Method::DELETE, "/admin/download-page", vec![]),
        (Method::POST, "/admin/restart", vec![]),
        // Neither is a route of any server.
        (Method::GET, "/admin/nothing", vec![]),
        (Method::DELETE, "/manifest", vec![]),
    ]
}

/// The same requests go to the server below its name and to the same server on
/// an address of its own, and are answered the same.
#[tokio::test]
async fn every_route_below_a_name_is_that_servers_and_no_others() {
    let host = Host::start().await;
    let alone = listen(router(host.friday.ctx.clone())).await;
    let untouched = files(&host.first.root);
    let order = load_load_order(&host.friday.root.join("data")).unwrap();
    let id = &order.entries[0].id;

    let routes = routes();
    for (method, route, body) in &routes {
        let route = route.replace("{id}", id);
        let ask = |address: String| {
            let (method, body) = (method.clone(), body.clone());
            let token = Some(host.token.as_str());
            async move { ask(method, &address, Some(FRIDAY_PASSWORD), token, body).await }
        };
        let mut below = ask(format!("{}/friday{route}", host.address)).await;
        let mut own = ask(format!("{alone}{route}")).await;
        for reply in [&mut below, &mut own] {
            // The one thing that differs from one moment to the next.
            if let Ok(mut told) = serde_json::from_str::<Value>(&reply.body) {
                if let Some(manifest) = told.get_mut("manifest").and_then(Value::as_object_mut) {
                    manifest.remove("ageSeconds");
                }
                reply.body = told.to_string();
            }
        }
        assert_eq!(below, own, "{method} {route}");
    }
    let of_friday = get(
        &format!("{}/friday/packages/{id}/files/friday.esp", host.address),
        FRIDAY_PASSWORD,
    )
    .await;
    assert_eq!(
        (of_friday.status, of_friday.body.as_str()),
        (StatusCode::OK, "friday")
    );

    // An apply is a new manifest each time, so it is asked for once.
    let apply = format!("{}/friday/admin/apply", host.address);
    let applied = ask(Method::POST, &apply, None, Some(&host.token), vec![]).await;
    assert_eq!(applied.status, StatusCode::OK, "{}", applied.body);

    assert_eq!(files(&host.first.root), untouched);
    assert_eq!(host.first.journal.events(), []);
}

#[tokio::test]
async fn a_name_with_and_without_a_slash_is_the_servers_front_page() {
    let host = Host::start().await;
    for front in ["/friday", "/friday/", "/friday?a=b"] {
        let reply = get(&format!("{}{front}", host.address), FRIDAY_PASSWORD).await;
        assert!(
            reply.body.contains(r#""instanceName":"friday""#),
            "{front}: {reply:?}"
        );
    }
    let first = get(&host.address, FIRST_PASSWORD).await;
    assert!(
        first.body.contains(r#""instanceName":"first""#),
        "{first:?}"
    );
}

#[tokio::test]
async fn a_password_opens_its_own_server_and_no_other() {
    let host = Host::start().await;
    let friday = format!("{}/friday", host.address);
    for route in ["/", "/manifest", "/packages/x/files/y"] {
        let first = format!("{}{route}", host.address);
        let friday = format!("{friday}{route}");
        for (address, theirs, others) in [
            (&first, FIRST_PASSWORD, FRIDAY_PASSWORD),
            (&friday, FRIDAY_PASSWORD, FIRST_PASSWORD),
        ] {
            assert_eq!(get(address, others).await.status, StatusCode::UNAUTHORIZED);
            assert_ne!(get(address, theirs).await.status, StatusCode::UNAUTHORIZED);
        }
    }
}

#[tokio::test]
async fn the_first_servers_co_admins_are_those_of_every_server() {
    let host = Host::start().await;
    let stranger = add_admin(&host.friday.root.join("data"), "eve", ROLE_ADMIN).unwrap();
    for below in ["", "/friday"] {
        let status = format!("{}{below}/admin/status", host.address);
        let with = |token: &str| {
            let (status, token) = (status.clone(), token.to_string());
            async move {
                ask(Method::GET, &status, None, Some(&token), vec![])
                    .await
                    .status
            }
        };
        assert_eq!(with(&host.token).await, StatusCode::OK, "{below}");
        assert_eq!(
            with(&stranger.token).await,
            StatusCode::UNAUTHORIZED,
            "{below}"
        );
    }
}

#[tokio::test]
async fn the_log_says_which_server_a_co_admin_changed() {
    let host = Host::start().await;
    let discard = format!("{}/friday/admin/discard", host.address);
    ask(Method::POST, &discard, None, Some(&host.token), vec![]).await;
    let events = host.friday.journal.events();
    let (_, logged) = events
        .iter()
        .find(|(event, _)| *event == ADMIN_REQUEST_EVENT)
        .unwrap();
    assert_eq!(logged["path"], "/friday/admin/discard");
}

#[tokio::test]
async fn a_name_without_a_server_says_so_on_every_route() {
    let host = Host::start().await;
    let expect = async |name: &str, status: StatusCode, words: &str| {
        for (method, route, body) in routes() {
            let address = format!("{}/{name}{route}", host.address);
            let token = Some(host.token.as_str());
            let reply = ask(method, &address, Some(FRIDAY_PASSWORD), token, body).await;
            assert_eq!(reply.status, status, "{address}");
            assert!(reply.body.contains(words), "{address}: {reply:?}");
            assert_eq!(
                serde_json::from_str::<Value>(&reply.body)
                    .is_ok_and(|told| told["error"].is_string()),
                route.starts_with("/admin"),
                "{address}: {reply:?}"
            );
        }
    };
    expect("monday", StatusCode::NOT_FOUND, "There is no server").await;
    expect("Friday", StatusCode::NOT_FOUND, "There is no such server").await;
    expect("sunday", StatusCode::SERVICE_UNAVAILABLE, "is starting").await;
    host.servers.give_up("sunday", "no reason");
    expect(
        "sunday",
        StatusCode::SERVICE_UNAVAILABLE,
        "could not be started",
    )
    .await;

    // The others are served meanwhile.
    let friday = get(&format!("{}/friday", host.address), FRIDAY_PASSWORD).await;
    assert_eq!(friday.status, StatusCode::OK);

    let servers = Arc::new(HostedServers::without_the_others(
        host.first.ctx.clone(),
        NotHosted::ListUnreadable,
    ));
    let address = listen(servers.router()).await;
    let reply = get(&format!("{address}/friday"), FRIDAY_PASSWORD).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.body.contains("cannot read its list"), "{reply:?}");
    assert_eq!(get(&address, FIRST_PASSWORD).await.status, StatusCode::OK);
}

/// Whatever a list of servers says, the host's own routes stay the host's.
#[tokio::test]
async fn no_server_takes_the_place_of_a_route() {
    let host = Host::start().await;
    let names = ["manifest", "ping", "admin"].map(str::to_string);
    let servers = Arc::new(HostedServers::with_others(
        host.first.ctx.clone(),
        names.clone(),
    ));
    for name in &names {
        servers.host(name, host.friday.ctx.clone());
    }
    let address = listen(servers.router()).await;
    let manifest = get(&format!("{address}/manifest"), FIRST_PASSWORD).await;
    assert!(
        manifest.body.contains(r#""instanceName": "first""#)
            || manifest.body.contains(r#""instanceName":"first""#)
    );
    for beside in [
        "/manifest/manifest",
        "/admin/manifest",
        "/ping/ping",
        "//friday",
    ] {
        let reply = get(&format!("{address}{beside}"), FRIDAY_PASSWORD).await;
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (StatusCode::NOT_FOUND, ""),
            "{beside}"
        );
    }
}

/// While one server's mods are being changed, which is what the write lock is
/// held for, the other one's can be synced and changed.
#[tokio::test]
async fn work_on_one_server_does_not_hold_up_another() {
    let host = Host::start().await;
    for (busy, free, password) in [
        (
            &host.first,
            format!("{}/friday", host.address),
            FRIDAY_PASSWORD,
        ),
        (&host.friday, host.address.clone(), FIRST_PASSWORD),
    ] {
        let _busy = busy.ctx.admin_write_lock.lock().await;
        for route in ["discard", "apply"] {
            let address = format!("{free}/admin/{route}");
            let reply = ask(Method::POST, &address, None, Some(&host.token), vec![]).await;
            assert_eq!(reply.status, StatusCode::OK, "{address}: {reply:?}");
        }
        assert_eq!(get(&free, password).await.status, StatusCode::OK);
    }
}

/// Everything the app's co-admin page does, at an address with a name in it.
#[tokio::test]
async fn the_co_admin_page_works_at_a_servers_own_address() {
    let host = Host::start().await;
    let untouched = files(&host.first.root);
    let address = format!("{}/friday", host.address);

    let found = AdminAddress::find(&format!("{address}/"), 25567)
        .await
        .unwrap();
    assert_eq!(found.address.address, address);
    let hosts = SavedHosts::beside(&host.root.join("config.json"));
    let id = hosts
        .add(&address, &found.looked_for, &host.token)
        .await
        .unwrap();
    let joined: InstanceConfig = serde_json::from_value(json!({
        "id": "joined-friday", "name": "Friday", "description": "", "path": "", "dataDir": "",
        "remoteHost": address, "remoteSyncPort": 25567,
    }))
    .unwrap();
    let mut elsewhere = joined.clone();
    elsewhere.id = "joined-first".to_string();
    elsewhere.remote_host = Some(host.address.clone());
    let config = LerevarConfig {
        synced_instances: Some(vec![joined, elsewhere]),
        ..LerevarConfig::default()
    };
    let saved = &hosts.list(&config).unwrap()[0];
    assert_eq!(saved.address.address, host.address);
    assert_eq!(saved.server_name.as_deref(), Some("first"));
    let joined: Vec<_> = saved
        .joined
        .iter()
        .map(|joined| (joined.instance_id.as_str(), joined.server.as_str()))
        .collect();
    assert_eq!(joined, [("joined-friday", "friday"), ("joined-first", "")]);

    let client = hosts.client(&id, &found.address.address).unwrap();
    let seen = async || read_server(&client).await.unwrap().seen;
    let off = LoadOrderEdit::SetPackageEnabled {
        package: "Mod of friday".to_string(),
        enabled: false,
    };
    edit_server(&client, &seen().await, &off).await.unwrap();
    discard_changes_seen(&client, &seen().await)
        .await
        .unwrap()
        .unwrap();
    set_download_page(&client, "https://example.org/x")
        .await
        .unwrap()
        .unwrap();
    set_download_page(&client, "").await.unwrap().unwrap();

    let archive = host.root.join("New Mod.zip");
    write(&archive, &zip(&["new.esp"]));
    let uploads = AdminUploads::default();
    let chosen = uploads.choose(&archive);
    let sink: Arc<dyn EventSink> = Arc::new(CollectingEventSink::default());
    uploads
        .upload(&client, sink, "one", &chosen.path, "New Mod")
        .await
        .unwrap();
    remove_package(&client, "Mod of friday", None)
        .await
        .unwrap()
        .unwrap();
    let after = apply_changes_seen(&client, &seen().await)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status.instance_name.as_deref(), Some("friday"));

    let data = host.friday.root.join("data");
    assert!(data.join("New Mod/new.esp").is_file());
    assert!(!data.join("Mod of friday").exists());
    assert_eq!(files(&host.first.root), untouched);
}

/// A player joins each server at its full address, with its own password, and
/// gets the mods of that one.
#[tokio::test]
async fn a_player_joins_each_server_at_its_address() {
    let host = Host::start().await;
    for (name, below, password) in [
        ("first", "", FIRST_PASSWORD),
        ("friday", "/friday", FRIDAY_PASSWORD),
    ] {
        let typed = format!("{}{below}/", host.address);
        let found = resolve_reachable_address(&typed, 25567, Some(password))
            .await
            .unwrap();
        assert_eq!(found.summary.instance_name, name);

        let root = host.root.join(format!("joined-{name}"));
        write(
            &root.join("tes3mp/tes3mp-client-default.cfg"),
            b"[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(root.join("data")).unwrap();
        let instance: InstanceConfig = serde_json::from_value(json!({
            "id": name, "name": name, "description": "",
            "path": root, "dataDir": root.join("data"),
            "remoteHost": found.host, "remoteSyncPort": 25567, "syncPassword": password,
        }))
        .unwrap();
        sync_if_needed(
            Arc::new(CollectingEventSink::default()),
            Arc::new(SyncCoordinator::new()),
            &instance,
            false,
            &TrustedRuntimeRepos::builtin_only(),
            None,
            &[],
        )
        .await
        .unwrap();
        let mod_file = root.join(format!("data/Mod of {name}/{name}.esp"));
        assert_eq!(std::fs::read_to_string(mod_file).unwrap(), name);
        let mods = std::fs::read_dir(root.join("data")).unwrap();
        let mods = mods.filter(|folder| {
            !folder
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        });
        assert_eq!(mods.count(), 1);
    }
}

/// Whoever types a name wrong, or is too early, is told so by the host itself.
/// A web server in front of it has nothing to say about servers.
#[tokio::test]
async fn players_and_co_admins_read_the_hosts_own_words() {
    let host = Host::start().await;
    let join = async |address: &str| {
        let found = resolve_reachable_address(address, 25567, Some(FRIDAY_PASSWORD)).await;
        found.map(|_| ()).unwrap_err()
    };
    let monday = join(&format!("{}/monday", host.address)).await;
    assert_eq!(
        monday,
        "The host says: There is no server \"monday\" at this address."
    );
    let sunday = format!("{}/sunday", host.address);
    assert!(join(&sunday).await.contains("is starting"));
    host.servers.give_up("sunday", "no reason");
    assert!(join(&sunday).await.contains("could not be started"));

    let client = AdminClient::new(&sunday, 0, host.token.clone()).unwrap();
    let problem = read_server(&client).await.unwrap_err().explained();
    assert!(
        problem.message.contains("could not be started"),
        "{problem}"
    );

    // A server that stops being ready between the two requests of a join.
    let early = Router::new()
        .route("/ping", axum::routing::get(async || "pong"))
        .fallback(async || (StatusCode::SERVICE_UNAVAILABLE, "Not \u{202e}yet."));
    assert_eq!(join(&listen(early).await).await, "The host says: Not yet.");
    // No host of ours says that much, and what is left out here is not read on. The
    // rest of it would be short: a control character is not shown.
    let much = format!("Not yet.{} And more.", "\u{1}".repeat(4 * 1024));
    let much = Router::new().fallback(async || (StatusCode::NOT_FOUND, much));
    assert_eq!(join(&listen(much).await).await, "The host says: Not yet.");
    // Nothing is hosted, in the app or in a daemon that is ending.
    let nothing = router(ServerContext::new(
        new_shared_sync_host(),
        new_shared_hosting_manifest_cache(),
    ));
    let nothing = join(&listen(nothing).await).await;
    assert!(nothing.contains("Activate Lerevar syncing"), "{nothing}");

    let page = Router::new().fallback(async || {
        let page = axum::response::Html("<h1>404</h1>");
        (StatusCode::NOT_FOUND, page)
    });
    let page = join(&listen(page).await).await;
    assert_eq!(page, "Lerevar server ping failed (HTTP 404 Not Found)");
}

/// A host that cannot make a server ready, or that is ending when it has.
struct Unlucky {
    ready: Option<Arc<ServerContext>>,
    root: PathBuf,
}

impl Runner for Unlucky {
    fn make_ready(&self, server: &ListedServer, _: bool) -> Result<Arc<ServerContext>, String> {
        // By now it is where it is to stay.
        assert!(server.root.join("data/.lerevar/manifest.json").is_file());
        assert_eq!(list_on(&self.root), ["monday"]);
        self.ready.clone().ok_or("no luck".to_string())
    }

    fn start(&self, _: Arc<ServerContext>) -> bool {
        false
    }

    fn forget(&self, _: &str) {}

    fn is_ending(&self) -> bool {
        false
    }
}

/// The names in the list of the host at `root`.
fn list_on(root: &Path) -> Vec<String> {
    let list = std::fs::read(root.join("servers.json")).unwrap();
    let list: Value = serde_json::from_slice(&list).unwrap();
    let servers = list["servers"].as_array().unwrap().iter();
    let names = servers.map(|server| server["name"].as_str().unwrap().to_string());
    names.collect()
}

/// One that is made cannot be made ready, or the host is ending by then.
#[tokio::test]
#[cfg_attr(not(unix), ignore = "only a host on Linux makes servers")]
async fn a_server_that_is_not_hosted_in_the_end_is_not_there() {
    for (can_be_ready, status) in [
        (false, StatusCode::INTERNAL_SERVER_ERROR),
        (true, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let host = Host::start().await;
        let ready = can_be_ready.then(|| host.friday.ctx.clone());
        let first = FirstServer {
            id: "first".to_string(),
            root: host.first.root.clone(),
            data_dir: host.first.root.join("data"),
        };
        let runner = Arc::new(Unlucky {
            ready,
            root: host.root.clone(),
        });
        let ports = Some(20000..=30000);
        let management = Management::new(host.root.clone(), first, ports, vec![], runner);
        let servers = HostedServers::new(host.first.ctx.clone()).with_management(Ok(management));
        let address = listen(Arc::new(servers).router()).await;
        let make = format!("{address}/admin/servers");
        let token = Some(host.token.as_str());
        let reply = ask(Method::POST, &make, None, token, new_server()).await;
        assert_eq!(reply.status, status, "{reply:?}");
        assert_eq!(list_on(&host.root), [""; 0]);
        assert!(!host.root.join("monday").exists());
        let making = std::fs::read_dir(host.root.join(".making")).unwrap();
        assert_eq!(making.count(), 0);
        let monday = get(&format!("{address}/monday"), "a").await;
        assert_eq!(monday.status, StatusCode::NOT_FOUND);
    }
}

/// A host that takes as long over making a server ready as the test wants.
struct Patient {
    ready: Arc<ServerContext>,
    /// Told when it is asked, and waited for before it answers.
    asked: mpsc::Sender<()>,
    go_on: Mutex<mpsc::Receiver<()>>,
}

impl Runner for Patient {
    fn make_ready(&self, _: &ListedServer, _: bool) -> Result<Arc<ServerContext>, String> {
        self.asked.send(()).unwrap();
        let _ = self.go_on.lock().unwrap().recv();
        Ok(self.ready.clone())
    }

    fn start(&self, _: Arc<ServerContext>) -> bool {
        true
    }

    fn forget(&self, _: &str) {}

    fn is_ending(&self) -> bool {
        false
    }
}

/// `host` with a list of servers that its co-admins may change, at an address of its
/// own. When it is asked to make one ready, and what lets it.
async fn changeable(host: &Host) -> (String, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let list = json!({"version": 1, "servers": [
        {"name": "friday", "id": "1", "displayName": "Friday"},
        {"name": "sunday", "id": "2", "displayName": "Sunday"},
    ]});
    write(&host.root.join("servers.json"), list.to_string().as_bytes());
    let (asked, asking) = mpsc::channel();
    let (go_on, waiting) = mpsc::channel();
    let runner = Patient {
        ready: host.friday.ctx.clone(),
        asked,
        go_on: Mutex::new(waiting),
    };
    let first = FirstServer {
        id: "first".to_string(),
        root: host.first.root.clone(),
        data_dir: host.first.root.join("data"),
    };
    let management = Management::new(host.root.clone(), first, None, vec![], Arc::new(runner));
    let names = ["friday", "sunday"].map(str::to_string);
    let servers = HostedServers::with_others(host.first.ctx.clone(), names);
    let servers = Arc::new(servers.with_management(Ok(management)));
    servers.host("friday", host.friday.ctx.clone());
    servers.give_up("sunday", "no reason");
    (listen(servers.router()).await, asking, go_on)
}

fn new_server() -> Vec<u8> {
    let new = json!({"name": "monday", "displayName": "Monday", "password": "a", "withMods": true});
    new.to_string().into_bytes()
}

#[tokio::test]
async fn the_settings_of_a_server_are_changed_by_whom_that_is_granted_to() {
    let host = Host::start().await;
    let (address, ..) = changeable(&host).await;
    let looker = add_admin(&host.root.join("first/data"), "eve", ROLE_TEST_STATUS_ONLY).unwrap();
    for of in ["", "/friday"] {
        let address = format!("{address}{of}/admin/settings");
        let by = async |token: Option<&str>, method: Method| {
            let body = json!({"maxPlayers": 5}).to_string().into_bytes();
            ask(method, &address, None, token, body).await.status
        };
        for method in [Method::GET, Method::POST] {
            assert_eq!(by(None, method.clone()).await, StatusCode::UNAUTHORIZED);
            assert_eq!(by(Some("nobody"), method).await, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(by(Some(&looker.token), Method::GET).await, StatusCode::OK);
        let refused = by(Some(&looker.token), Method::POST).await;
        assert_eq!(refused, StatusCode::FORBIDDEN);
        let done = by(Some(&host.token), Method::POST).await;
        assert_eq!(done, StatusCode::OK);
    }
}

#[tokio::test]
async fn servers_are_changed_by_whom_that_is_granted_to() {
    let host = Host::start().await;
    let (address, ..) = changeable(&host).await;
    let looker = add_admin(&host.root.join("first/data"), "eve", ROLE_TEST_STATUS_ONLY).unwrap();
    let by = async |token: Option<&str>, method: Method, below: &str| {
        let address = format!("{address}/admin/servers{below}");
        ask(method, &address, None, token, vec![]).await.status
    };
    let changes = [
        (Method::POST, ""),
        (Method::DELETE, "/friday"),
        (Method::POST, "/friday/restore"),
        (Method::POST, "/friday/purge"),
        (Method::DELETE, "/"),
    ];
    for (method, below) in changes {
        let refused = by(Some(&looker.token), method.clone(), below).await;
        assert_eq!(refused, StatusCode::FORBIDDEN, "{below}");
        assert_eq!(by(None, method, below).await, StatusCode::UNAUTHORIZED);
    }
    let looked = by(Some(&looker.token), Method::GET, "").await;
    assert_eq!(looked, StatusCode::OK);
    assert_eq!(by(None, Method::GET, "").await, StatusCode::UNAUTHORIZED);
    assert!(!host.friday.ctx.is_gone());
}

/// Its folder may be another server's by the time it is their turn.
#[tokio::test]
async fn whoever_waited_for_a_server_that_is_removed_changes_nothing() {
    let host = Host::start().await;
    let (address, ..) = changeable(&host).await;
    let own = listen(router(host.friday.ctx.clone())).await;
    let remove = format!("{address}/admin/servers/friday");
    let token = Some(host.token.as_str());

    // While its mods are being changed it is not removed.
    let turn = host.friday.ctx.admin_write_lock.clone().lock_owned().await;
    let refused = ask(Method::DELETE, &remove, None, token, vec![]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{refused:?}");
    assert!(!host.friday.ctx.is_gone());
    drop(turn);
    let removed = ask(Method::DELETE, &remove, None, token, vec![]).await;
    assert_eq!(removed.status, StatusCode::OK, "{removed:?}");
    assert!(host.friday.ctx.is_gone());

    // Their requests had found the server before it went.
    {
        let hosted = &mut host.friday.ctx.sync_host.lock().unwrap();
        hosted.hosting_instance_id = Some("friday".to_string());
        hosted.hosting_data_dir = Some(host.friday.root.join("data"));
        hosted.hosting_instance_root = Some(host.friday.root.clone());
    }
    let untouched = files(&host.friday.root);
    let mut changes = routes();
    changes.retain(|(method, route, _)| {
        *method != Method::GET && route.starts_with("/admin") && *route != "/admin/restart"
    });
    changes.push((Method::POST, "/admin/apply", vec![]));
    let fewer = json!({"maxPlayers": 5}).to_string().into_bytes();
    changes.push((Method::POST, "/admin/settings", fewer));
    assert_eq!(changes.len(), 8);
    for (method, route, body) in changes {
        let reply = ask(method, &format!("{own}{route}"), None, token, body).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{route}: {reply:?}");
        assert!(reply.body.contains("has been removed"), "{reply:?}");
    }
    assert_eq!(files(&host.friday.root), untouched);
}

/// A second one is refused and does not wait, and nobody else is held up.
#[tokio::test]
async fn one_server_is_changed_at_a_time() {
    let host = Host::start().await;
    let (address, asked, go_on) = changeable(&host).await;
    let restoring = {
        let (address, token) = (address.clone(), host.token.clone());
        let restore = async move {
            let address = format!("{address}/admin/servers/sunday/restore");
            ask(Method::POST, &address, None, Some(&token), vec![]).await
        };
        tokio::spawn(restore)
    };
    let waited = tokio::task::spawn_blocking(move || asked.recv());
    waited.await.unwrap().unwrap();

    let token = Some(host.token.as_str());
    for (method, below) in [
        (Method::DELETE, "/friday"),
        (Method::POST, "/friday/restore"),
        (Method::POST, "/friday/purge"),
    ] {
        let address = format!("{address}/admin/servers{below}");
        let reply = ask(method, &address, None, token, vec![]).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{below}: {reply:?}");
        assert!(reply.body.contains("Another server"), "{reply:?}");
    }
    let make = format!("{address}/admin/servers");
    let reply = ask(Method::POST, &make, None, token, new_server()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{reply:?}");
    assert!(reply.body.contains("Another server"), "{reply:?}");
    // A display name is on the list of the servers, and the rest is one server's own.
    let settings = format!("{address}/friday/admin/settings");
    let change = async |change: Value| {
        let body = change.to_string().into_bytes();
        ask(Method::POST, &settings, None, token, body).await
    };
    let renamed = change(json!({"displayName": "Friday #1"})).await;
    assert_eq!(renamed.status, StatusCode::CONFLICT, "{renamed:?}");
    assert!(renamed.body.contains("Another server"), "{renamed:?}");
    let fewer = json!({"maxPlayers": 5});
    assert_eq!(change(fewer.clone()).await.status, StatusCode::OK);
    let turn = host.friday.ctx.admin_write_lock.clone().lock_owned().await;
    let refused = change(fewer).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{refused:?}");
    drop(turn);
    let list = format!("{address}/admin/servers");
    let listed = ask(Method::GET, &list, None, token, vec![]).await;
    let listed: Value = serde_json::from_str(&listed.body).unwrap();
    assert_eq!(listed["servers"][2]["state"], "starting", "{listed}");
    let friday = get(&format!("{address}/friday/manifest"), FRIDAY_PASSWORD).await;
    assert_eq!(friday.status, StatusCode::OK);
    let discard = format!("{address}/friday/admin/discard");
    let discarded = ask(Method::POST, &discard, None, token, vec![]).await;
    assert_eq!(discarded.status, StatusCode::OK);

    go_on.send(()).unwrap();
    let restored = restoring.await.unwrap();
    assert_eq!(restored.status, StatusCode::OK, "{restored:?}");
}

/// As the desktop app hosts.
#[tokio::test]
async fn a_host_that_can_have_one_server_only_says_so() {
    let host = Host::start().await;
    let address = listen(router(host.first.ctx.clone())).await;
    let token = Some(host.token.as_str());
    let list = format!("{address}/admin/servers");
    let listed = ask(Method::GET, &list, None, token, vec![]).await;
    let listed: Value = serde_json::from_str(&listed.body).unwrap();
    assert_eq!(listed["canMake"], false);
    assert_eq!(listed["servers"][0]["displayName"], "first");
    assert_eq!(listed["servers"].as_array().unwrap().len(), 1);
    let friday = format!("{list}/friday");
    let removed = ask(Method::DELETE, &friday, None, token, vec![]).await;
    assert_eq!(removed.status, StatusCode::CONFLICT);
    let why = listed["cannotMakeBecause"].as_str().unwrap();
    assert!(removed.body.contains(why), "{removed:?}");
    // The app writes a server's cfg itself.
    let sync_host = host.first.ctx.sync_host.clone();
    let app = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache());
    let app = app.with_admins_file(admins_file_path(&host.root.join("first/data")));
    let settings = format!("{}/admin/settings", listen(router(app.shared())).await);
    let settings = ask(Method::GET, &settings, None, token, vec![]).await;
    assert_eq!(settings.status, StatusCode::CONFLICT, "{settings:?}");
    assert!(settings.body.contains("Lerevar app"), "{settings:?}");
    let made = ask(Method::POST, &list, None, token, new_server()).await;
    assert_eq!(made.status, StatusCode::CONFLICT);
    assert!(made.body.contains(why), "{made:?}");
    assert!(why.contains("lerevar-host"), "{why}");
}
