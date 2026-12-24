//! The link to where players can download a server's TES3MP. The owner sets it
//! in the app and a co-admin over HTTP, it is one and the same link, players
//! are told from the next request on, and it is never one that is not a page.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lerevar_core::admin::{
    add_admin, load_admins, save_admins, ADMIN_DOWNLOAD_PAGE_EVENT, ROLE_ADMIN,
    ROLE_TEST_STATUS_ONLY,
};
use lerevar_core::connection::instance_edit::{
    get_instance_download_page, set_instance_download_page,
};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::reporter::{CollectingEventSink, EventSink};
use lerevar_core::sync_client::fetch_manifest_summary;
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use lerevar_core::AppState;
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

const PAGE: &str = "https://example.org/tes3mp";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tes3mp/server/data")).unwrap();
        std::fs::create_dir_all(dir.join("tes3mp/server/scripts")).unwrap();
        std::fs::write(
            dir.join("tes3mp/server/scripts/config.lua"),
            "config = {}\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        Scratch(dir)
    }

    fn data_dir(&self) -> PathBuf {
        self.0.join("data")
    }

    /// The app's state on the computer that hosts this instance as `hosted`,
    /// and has joined another as `joined`.
    fn app_state(&self) -> Mutex<AppState> {
        let instance = |id: &str, remote_host: Option<&str>| -> InstanceConfig {
            serde_json::from_value(json!({
                "id": id, "name": id, "description": "", "remoteHost": remote_host,
                "path": self.0, "dataDir": self.data_dir(),
            }))
            .unwrap()
        };
        Mutex::new(AppState {
            lerevar_config: LerevarConfig {
                owned_instances: Some(vec![instance("hosted", None)]),
                synced_instances: Some(vec![instance("joined", Some("192.0.2.1"))]),
                ..Default::default()
            },
            ..Default::default()
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_owner_sets_changes_and_removes_the_page() {
    let host = Scratch::new("owner-download-page");
    let state = host.app_state();
    let set = |id: &str, page: &str| set_instance_download_page(&state, id, page);
    let stored = || {
        get_instance_download_page(&state, "hosted")
            .unwrap()
            .map(String::from)
    };

    assert_eq!(stored(), None);
    set("hosted", &format!(" {PAGE} ")).unwrap();
    assert_eq!(stored().as_deref(), Some(PAGE));

    set("hosted", "http://example.org").unwrap_err();
    assert_eq!(stored().as_deref(), Some(PAGE), "a refusal changes nothing");

    set("hosted", "  ").unwrap();
    assert_eq!(stored(), None);
    set("hosted", "").expect("removing what is not there is no fault");

    set("joined", PAGE).expect_err("a player does not set it for the server");
    assert_eq!(stored(), None);
}

#[tokio::test]
async fn a_co_admin_sets_and_removes_the_page_for_everyone() {
    let host = Scratch::new("co-admin-download-page");
    let data_dir = host.data_dir();
    std::fs::write(
        host.0.join("tes3mp/tes3mp-server-default.cfg"),
        "[General]\nport = 25565\n",
    )
    .unwrap();
    scan_and_merge_load_order(&data_dir, &mut None).unwrap();
    let order = load_load_order(&data_dir).unwrap();
    build_manifest("hosted", "Hosted", &host.0, &data_dir, &order, &mut None).unwrap();

    let sync_host = new_shared_sync_host();
    {
        let mut hosting = sync_host.lock().unwrap();
        hosting.hosting_instance_id = Some("hosted".to_string());
        hosting.hosting_data_dir = Some(data_dir.clone());
        hosting.hosting_instance_root = Some(host.0.clone());
    }
    let journal = Arc::new(CollectingEventSink::default());
    let ctx = ServerContext::builder(sync_host, new_shared_hosting_manifest_cache())
        .with_sink(journal.clone() as Arc<dyn EventSink>)
        .shared();
    let listener = try_bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = serve(listener, router(ctx)).await;
    });

    let ada = add_admin(&data_dir, "ada", ROLE_ADMIN).unwrap().token;
    let onlooker = add_admin(&data_dir, "vic", ROLE_ADMIN).unwrap().token;
    let mut store = load_admins(&data_dir).unwrap();
    store.admins[1].role = ROLE_TEST_STATUS_ONLY.to_string();
    save_admins(&data_dir, &store).unwrap();

    let call = |method: Method, route: &str, token: &str, body: Value| {
        let request = reqwest::Client::new()
            .request(method, format!("http://127.0.0.1:{port}{route}"))
            .bearer_auth(token)
            .json(&body);
        async move {
            let answer = request.send().await.unwrap();
            (answer.status(), answer.json::<Value>().await.unwrap())
        }
    };
    let told = || async {
        let summary = fetch_manifest_summary("127.0.0.1", port, None).await;
        summary.unwrap().tes3mp_download_page.map(String::from)
    };
    const ROUTE: &str = "/admin/download-page";
    assert_eq!(told().await, None);

    let (status, answer) = call(Method::POST, ROUTE, &ada, json!({ "address": PAGE })).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["tes3mpDownloadPage"], PAGE);
    assert_eq!(told().await.as_deref(), Some(PAGE));

    let (status, answer) = call(Method::POST, ROUTE, &onlooker, json!({ "address": PAGE })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    let (status, answer) = call(Method::DELETE, ROUTE, &onlooker, json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    let plain = json!({ "address": "http://example.org" });
    let (status, answer) = call(Method::POST, ROUTE, &ada, plain).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        told().await.as_deref(),
        Some(PAGE),
        "a refusal changes nothing"
    );

    let (_, answer) = call(Method::POST, "/admin/apply", &ada, json!({})).await;
    assert_eq!(answer["tes3mpDownloadPage"], PAGE, "{answer}");
    let (_, answer) = call(Method::GET, "/admin/status", &ada, json!({})).await;
    assert_eq!(answer["tes3mpDownloadPage"], PAGE, "{answer}");
    let owner_sees = get_instance_download_page(&host.app_state(), "hosted").unwrap();
    assert_eq!(owner_sees.map(String::from).as_deref(), Some(PAGE));

    let (status, answer) = call(Method::DELETE, ROUTE, &ada, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(told().await, None);

    // The journal says who pointed players where.
    let changes: Vec<Value> = journal
        .events()
        .into_iter()
        .filter(|(name, _)| *name == ADMIN_DOWNLOAD_PAGE_EVENT)
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(
        changes,
        [
            json!({ "admin": "ada", "downloadPage": PAGE }),
            json!({ "admin": "ada", "downloadPage": null }),
        ]
    );
}

/// A file changed by hand can hold something unusable. Players are not told of
/// it, and everything else is served as before.
#[test]
fn an_unusable_page_is_not_told_to_players() {
    use lerevar_core::runtime::{advertised_download_page, load_download_page};

    let host = Scratch::new("broken-download-page");
    let data_dir = host.data_dir();
    let state = host.app_state();
    set_instance_download_page(&state, "hosted", PAGE).unwrap();
    assert!(advertised_download_page(&data_dir).is_some());

    let file = data_dir.join(".lerevar/tes3mp-download-page.json");
    std::fs::write(&file, r#"{ "address": "http://example.org" }"#).unwrap();
    assert_eq!(advertised_download_page(&data_dir), None);
    let reason = load_download_page(&data_dir).unwrap_err();
    assert!(reason.contains("https://"), "{reason}");
}
