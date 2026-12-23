//! Several co-admins at one host at the same time.

mod co_admin_host;

use co_admin_host::CoAdminHost;
use lerevar_core::admin::{load_pending, EXPECTED_REVISION_HEADER};
use serde_json::{json, Value};

async fn load_order(host: &CoAdminHost) -> Value {
    reqwest::Client::new()
        .get(format!("{}/admin/load-order", host.address))
        .bearer_auth(&host.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// `document` with the package at `index` turned off.
fn without(document: &Value, index: usize) -> Value {
    let mut changed = document.clone();
    changed["entries"][index]["enabled"] = json!(false);
    changed
}

async fn post(
    host: &CoAdminHost,
    route: &str,
    revision: Option<&Value>,
    body: Option<&Value>,
) -> reqwest::StatusCode {
    let mut request = reqwest::Client::new()
        .post(format!("{}/admin/{route}", host.address))
        .bearer_auth(&host.token);
    if let Some(revision) = revision {
        request = request.header(EXPECTED_REVISION_HEADER, revision.as_str().unwrap());
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    request.send().await.unwrap().status()
}

#[tokio::test]
async fn a_change_based_on_a_state_that_is_gone_is_refused() {
    let host = CoAdminHost::start(&[("ModA", &["a.esp"]), ("ModB", &["b.esp"])]).await;
    let read = load_order(&host).await;
    let revision = Some(&read["revision"]);

    // Somebody else turns ModA off, after both have read the same order.
    let theirs = without(&read["current"], 0);
    assert_eq!(
        post(&host, "load-order", revision, Some(&theirs)).await,
        200
    );

    let mine = without(&read["current"], 1);
    assert_eq!(post(&host, "load-order", revision, Some(&mine)).await, 412);
    assert_eq!(post(&host, "discard", revision, None).await, 412);
    assert_eq!(post(&host, "apply", revision, None).await, 412);
    let staged = load_pending(&host.data_dir).unwrap().load_order.unwrap();
    assert!(!staged.entries[0].enabled, "their change is still staged");
    assert!(staged.entries[1].enabled);

    // With the state of now it goes through, and a caller that names no state
    // is taken as it comes, as before there were revisions.
    let now = load_order(&host).await;
    assert_eq!(
        post(&host, "load-order", Some(&now["revision"]), Some(&mine)).await,
        200
    );
    assert_eq!(post(&host, "load-order", None, Some(&theirs)).await, 200);
}
