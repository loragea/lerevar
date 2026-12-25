//! Several co-admins at one host at the same time, and co-admins who leave
//! before their change is done.

mod co_admin_host;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use co_admin_host::{write, zip, CoAdminHost};
use lerevar_core::admin::{
    load_pending, staged_package_dir, ADMIN_APPLY_EVENT, ADMIN_REQUEST_EVENT,
    EXPECTED_REVISION_HEADER,
};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;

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
    let removal = reqwest::Client::new()
        .delete(format!("{}/admin/packages/ModB", host.address))
        .bearer_auth(&host.token)
        .header(EXPECTED_REVISION_HEADER, read["revision"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(removal.status(), 412);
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

/// Opens a request by hand, so that a test decides how much of it is sent and
/// when the connection goes.
async fn open_request(host: &CoAdminHost, line: &str, body_length: usize) -> TcpStream {
    let authority = host.address.strip_prefix("http://").unwrap();
    let mut connection = TcpStream::connect(authority).await.unwrap();
    let head = format!(
        "{line} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {}\r\n\
         Content-Length: {body_length}\r\n\r\n",
        host.token
    );
    connection.write_all(head.as_bytes()).await.unwrap();
    connection
}

/// Every file under the instance's own folder that an unfinished upload left.
fn unfinished_uploads(host: &CoAdminHost) -> Vec<PathBuf> {
    ["uploads", "staging"]
        .iter()
        .filter_map(|dir| std::fs::read_dir(host.data_dir.join(".lerevar").join(dir)).ok())
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "part")
        })
        .collect()
}

async fn wait_until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !holds() {
        assert!(Instant::now() < deadline, "{what}: not within two minutes");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Whether the host keeps other changes out in this moment.
fn a_change_is_being_made(host: &CoAdminHost) -> bool {
    host.context.admin_write_lock.try_lock().is_err()
}

#[tokio::test]
async fn an_upload_on_its_way_keeps_nobody_else_from_changing_things() {
    let host = CoAdminHost::start(&[("ModA", &["a.esp"])]).await;
    let archive = zip(&["New/new.esp"]);
    let (first, rest) = archive.split_at(20);
    let mut upload = open_request(&host, "PUT /admin/packages/New", archive.len()).await;
    upload.write_all(first).await.unwrap();
    wait_until("the upload has begun", || {
        !unfinished_uploads(&host).is_empty()
    })
    .await;

    let read = load_order(&host).await;
    let changed = without(&read["current"], 0);
    let others = async {
        assert_eq!(post(&host, "load-order", None, Some(&changed)).await, 200);
        assert_eq!(post(&host, "apply", None, None).await, 200);
    };
    tokio::time::timeout(Duration::from_secs(20), others)
        .await
        .expect("others need not wait for the upload");

    upload.write_all(rest).await.unwrap();
    wait_until("the upload is staged", || {
        load_pending(&host.data_dir).is_ok_and(|pending| pending.staged.len() == 1)
    })
    .await;
    assert!(unfinished_uploads(&host).is_empty());
}

/// What each announces counts from its first byte on.
#[cfg(unix)]
#[tokio::test]
async fn uploads_at_the_same_time_share_one_limit() {
    use lerevar_core::admin::UploadLimits;

    let limits = UploadLimits {
        not_applied: 10 << 20,
        ..UploadLimits::default()
    };
    let host = CoAdminHost::start_with(&[], |ctx, _| ctx.with_upload_limits(limits)).await;
    let mut first = open_request(&host, "PUT /admin/packages/First", 6 << 20).await;
    first.write_all(b"PK").await.unwrap();
    wait_until("the first upload has begun", || {
        let files = unfinished_uploads(&host);
        let mut sizes = files.iter().filter_map(|file| std::fs::metadata(file).ok());
        sizes.any(|file| file.len() == 6 << 20)
    })
    .await;

    let mut second = open_request(&host, "PUT /admin/packages/Second", 6 << 20).await;
    let mut answer = [0; 12];
    let read = tokio::io::AsyncReadExt::read_exact(&mut second, &mut answer);
    let read = tokio::time::timeout(Duration::from_secs(60), read).await;
    read.expect("it is let in").unwrap();
    assert_eq!(&answer, b"HTTP/1.1 413");
    assert_eq!(unfinished_uploads(&host).len(), 1);
}

/// It has the size that was announced, and nobody could take it back.
#[tokio::test]
async fn what_a_stopped_host_left_of_an_upload_does_not_count() {
    use lerevar_core::admin::UploadLimits;

    let limits = UploadLimits {
        not_applied: 10 << 20,
        stays_free: 0,
    };
    let host = CoAdminHost::start_with(&[], |ctx, _| ctx.with_upload_limits(limits)).await;
    let uploads = host.data_dir.join(".lerevar/uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    let left = std::fs::File::create(uploads.join("left.part")).unwrap();
    left.set_len(10 << 20).unwrap();
    drop(left);

    let answer = reqwest::Client::new()
        .put(format!("{}/admin/packages/New", host.address))
        .bearer_auth(&host.token)
        .body(zip(&["New/new.esp"]))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 200, "{}", answer.text().await.unwrap());
    assert!(unfinished_uploads(&host).is_empty());
}

#[tokio::test]
async fn an_upload_that_is_broken_off_leaves_nothing_on_the_host() {
    let host = CoAdminHost::start(&[]).await;
    let archive = zip(&["New/new.esp"]);
    let mut upload = open_request(&host, "PUT /admin/packages/New", archive.len()).await;
    upload.write_all(&archive[..20]).await.unwrap();
    wait_until("the upload has begun", || {
        !unfinished_uploads(&host).is_empty()
    })
    .await;

    drop(upload);
    wait_until("the unfinished file is gone", || {
        unfinished_uploads(&host).is_empty()
    })
    .await;
    assert!(load_pending(&host.data_dir).unwrap().is_empty());
}

#[tokio::test]
async fn an_apply_is_finished_after_its_caller_has_gone() {
    let host = CoAdminHost::start(&[("ModA", &["a.esp"])]).await;
    // Large enough to hash that the caller is gone before the apply is done.
    write(
        &host.data_dir.join("ModA/meshes/large.nif"),
        &vec![7; 2_000_000],
    );

    let request = open_request(&host, "POST /admin/apply", 0).await;
    wait_until("the apply has begun", || {
        a_change_is_being_made(&host) || host.journal_has(ADMIN_APPLY_EVENT)
    })
    .await;
    drop(request);

    wait_until("the apply is finished", || {
        host.journal_has(ADMIN_APPLY_EVENT)
    })
    .await;
}

/// Another co-admin's upload in this moment would be answered with success and
/// then be deleted, or be left out of the record.
#[tokio::test]
async fn nobody_else_gets_in_while_what_a_lost_caller_asked_for_goes_on() {
    let host = CoAdminHost::start(&[]).await;
    let staged = staged_package_dir(&host.data_dir, "Large");
    for request in ["POST /admin/discard", "DELETE /admin/packages/Large"] {
        host.stage_by_hand("Large");
        for index in 0..40_000 {
            std::fs::write(staged.join(index.to_string()), b"").unwrap();
        }
        let connection = open_request(&host, request, 0).await;
        wait_until("the files are being deleted", || {
            a_change_is_being_made(&host) || !staged.exists()
        })
        .await;
        drop(connection);

        // It clears up after that too, and the next round puts new files there.
        wait_until("the files are gone and the change is over", || {
            let others_kept_out = a_change_is_being_made(&host);
            let goes_on = staged.exists();
            assert!(
                others_kept_out || !goes_on,
                "{request} goes on, and others are let in"
            );
            !goes_on && !others_kept_out
        })
        .await;
    }
}

#[tokio::test]
async fn a_failure_that_no_caller_waits_for_is_in_the_journal() {
    let host = CoAdminHost::start(&[]).await;
    let held = host.context.admin_write_lock.lock().await;
    let body = b"no archive at all";
    let mut upload = open_request(&host, "PUT /admin/packages/New", body.len()).await;
    upload.write_all(body).await.unwrap();
    wait_until("all of it has arrived", || {
        unfinished_uploads(&host)
            .iter()
            .any(|file| std::fs::metadata(file).is_ok_and(|file| file.len() == body.len() as u64))
    })
    .await;
    drop(upload);
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(held);

    wait_until("the request is in the journal", || {
        host.journal_has(ADMIN_REQUEST_EVENT)
    })
    .await;
    let (_, line) = host.journal.events().pop().unwrap();
    assert_eq!(line["admin"], "ada");
    assert_eq!(line["path"], "/admin/packages/New");
    assert_eq!(line["status"], 400);
    assert!(line["error"].as_str().unwrap().contains(".zip"), "{line}");
}
