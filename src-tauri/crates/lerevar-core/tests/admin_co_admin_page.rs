//! What the co-admin page does through `admin_client`, against a real host.

mod co_admin_host;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use co_admin_host::{write, zip, CoAdminHost};
use lerevar_core::admin::{
    add_admin, load_pending, revoke_admin, save_admins, AdminStore, StagedPackage, UploadLimits,
    ROLE_TEST_STATUS_ONLY,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{
    apply_changes_seen, discard_changes_seen, edit_server, read_server, remove_package,
    restart_server, set_download_page, stage_edit, ManagedPackageState, ManagedServer,
};
use lerevar_core::admin_client::{
    AdminClient, AdminProblem, AdminProblemKind, AdminUploads, SavedHosts, ADMIN_UPLOAD_EVENT,
};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::load_load_order;
use lerevar_core::reporter::{CollectingEventSink, EventSink, NullEventSink};

fn client(address: &str, token: &str) -> AdminClient {
    AdminClient::new(address, 0, token.to_string())
        .unwrap()
        .with_time_limits()
}

fn turn(package: &str, enabled: bool) -> LoadOrderEdit {
    LoadOrderEdit::SetPackageEnabled {
        package: package.to_string(),
        enabled,
    }
}

fn turn_plugin(package: &str, plugin: &str) -> LoadOrderEdit {
    LoadOrderEdit::SetPluginEnabled {
        package: package.to_string(),
        plugin: plugin.to_string(),
        enabled: false,
    }
}

fn names(server: &ManagedServer) -> Vec<&str> {
    server
        .packages
        .iter()
        .map(|package| package.entry.relative_dir.as_str())
        .collect()
}

const THREE: &[(&str, &[&str])] = &[
    ("ModA", &["a.esp"]),
    ("ModB", &["b.esp"]),
    ("ModC", &["c.esp"]),
];

/// Two co-admins read the same page, and both change something. `address` is
/// the host as the second one reaches it.
async fn both_edits_are_kept(host: &CoAdminHost, address: &str) {
    let mine = client(address, &host.token);
    let page = read_server(&mine).await.unwrap();
    host.somebody_else_turns_off("ModA");

    let edited = edit_server(&mine, &page.seen, &turn("ModB", false))
        .await
        .unwrap();
    assert_eq!(host.staged_as_enabled(), ["ModC"]);
    assert!(edited.changed_by_others, "the page says so");
    assert_eq!(edited.server.changes.disabled, ["ModA", "ModB"]);

    // From here on the page is up to date, as is one that is read anew.
    assert_eq!(
        read_server(&mine).await.unwrap().seen,
        edited.server.seen,
        "the state after an edit is the one the host is in"
    );
    let again = edit_server(&mine, &edited.server.seen, &turn("ModB", true))
        .await
        .unwrap();
    assert!(!again.changed_by_others);
    assert_eq!(host.staged_as_enabled(), ["ModB", "ModC"]);
}

#[tokio::test]
async fn an_edit_made_on_an_old_page_keeps_what_somebody_else_changed() {
    let host = CoAdminHost::start(THREE).await;
    both_edits_are_kept(&host, &host.address).await;
}

#[tokio::test]
async fn an_older_host_loses_no_edit_either() {
    let host = CoAdminHost::start(THREE).await;
    let older = host.as_an_older_one().await;
    both_edits_are_kept(&host, &older).await;
}

/// The narrower case: somebody else is faster between the reading of the load
/// order and the posting of it, within one edit.
#[tokio::test]
async fn an_edit_that_is_overtaken_is_made_again_on_top() {
    let host = CoAdminHost::start(THREE).await;
    for address in [host.address.clone(), host.as_an_older_one().await] {
        let calls = AtomicUsize::new(0);
        stage_edit(&client(&address, &host.token), |order, state| {
            if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                host.somebody_else_turns_off("ModA");
            }
            turn("ModC", false)
                .make(order, &state.load_order.plugin_order)
                .unwrap();
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(calls.into_inner(), 2);
        assert_eq!(host.staged_as_enabled(), ["ModB"], "at {address}");
        lerevar_core::admin::clear_staging(&host.data_dir).unwrap();
    }
}

#[tokio::test]
async fn nobody_applies_or_throws_away_what_they_have_not_seen() {
    let host = CoAdminHost::start(THREE).await;
    for address in [host.address.clone(), host.as_an_older_one().await] {
        let mine = client(&address, &host.token);
        let page = read_server(&mine).await.unwrap();
        host.somebody_else_turns_off("ModA");

        let refused = apply_changes_seen(&mine, &page.seen).await.unwrap_err();
        assert_eq!(refused.kind, AdminProblemKind::Changed, "at {address}");
        let refused = discard_changes_seen(&mine, &page.seen).await.unwrap_err();
        assert_eq!(refused.kind, AdminProblemKind::Changed, "at {address}");
        assert_eq!(host.staged_as_enabled(), ["ModB", "ModC"]);

        let page = read_server(&mine).await.unwrap();
        let after = discard_changes_seen(&mine, &page.seen).await.unwrap();
        assert!(after.unwrap().status.pending_changes.is_none());
        assert!(load_pending(&host.data_dir).unwrap().is_empty());
    }
}

/// Uploads `archive`, and returns its bytes' journey as the page hears of it.
async fn upload(host: &CoAdminHost, file: &str, archive: &[u8], package: &str) -> Vec<u64> {
    let path = host.root.join(file);
    write(&path, archive);
    let events = Arc::new(CollectingEventSink::default());
    let uploads = AdminUploads::new(host.root.join("repacked"));
    let mine = client(&host.address, &host.token);
    let chosen = uploads.choose(&path).path;
    uploads
        .upload(&mine, events.clone(), "upload-1", &chosen, package)
        .await
        .unwrap();
    let events = events.events();
    assert!(events.iter().all(|(name, _)| *name == ADMIN_UPLOAD_EVENT));
    events
        .iter()
        .map(|(_, progress)| progress["doneBytes"].as_u64().unwrap())
        .collect()
}

/// Most mods come as one of these, and a host unpacks neither.
#[tokio::test]
async fn a_7z_and_a_rar_reach_the_host_as_a_zip() {
    let host = CoAdminHost::start(&[]).await;
    let mine = client(&host.address, &host.token);
    let uploads = AdminUploads::new(host.root.join("repacked"));

    let plugin = b"TES3";
    let mut seven_zip = sevenz_rust2::ArchiveWriter::new(std::io::Cursor::new(vec![])).unwrap();
    let entry = sevenz_rust2::ArchiveEntry::new_file("Mod/a.esp");
    seven_zip
        .push_archive_entry(entry, Some(&plugin[..]))
        .unwrap();
    let mut rar = rars::Builder::new(rars::ArchiveVersion::Rar50);
    rar.add_bytes(b"Mod/a.esp".to_vec(), plugin.to_vec(), None, None)
        .unwrap();

    for (file, archive) in [
        ("One.7z", seven_zip.finish().unwrap().into_inner()),
        ("Two.rar", rar.to_bytes().unwrap()),
        // Many are not what their name says.
        ("Three.zip", rar.to_bytes().unwrap()),
    ] {
        let path = host.root.join(file);
        write(&path, &archive);
        let chosen = uploads.choose(&path);
        assert_eq!(chosen.problem, None, "{file}");
        let (events, name) = (
            Arc::new(CollectingEventSink::default()),
            &chosen.package_name,
        );
        let staged = uploads
            .upload(&mine, events.clone(), "it", &chosen.path, name)
            .await
            .unwrap();
        assert_eq!(staged.plugins, ["a.esp"], "{file}");
        let events = events.events();
        let steps: Vec<_> = events
            .iter()
            .map(|(_, progress)| &progress["step"])
            .collect();
        assert_eq!(steps, ["repacking", "sending"], "{file}");
    }
    let page = read_server(&mine).await.unwrap();
    assert_eq!(names(&page), ["One", "Three", "Two"]);
    let left = std::fs::read_dir(host.root.join("repacked")).unwrap();
    assert_eq!(left.count(), 0);
}

#[tokio::test]
async fn the_page_says_what_an_apply_changes_and_that_is_what_it_does() {
    let host = CoAdminHost::start(THREE).await;
    let mine = client(&host.address, &host.token);

    let archive = zip(&["New/new.esp", "New/textures/new.dds"]);
    let sent = upload(&host, "New.zip", &archive, "New").await;
    assert_eq!(sent.last(), Some(&(archive.len() as u64)));
    upload(&host, "b2.zip", &zip(&["b.esp", "extra.esp"]), "ModB").await;
    let server = remove_package(&mine, "ModA", None).await.unwrap().unwrap();
    assert_eq!(names(&server), ["ModB", "ModC", "New"]);

    // The order can be edited although a package in it is about to go.
    let edits = [
        LoadOrderEdit::MovePackage {
            package: "New".to_string(),
            after: None,
        },
        turn("ModC", false),
        turn("New", false),
        turn_plugin("ModB", "b.esp"),
        turn_plugin("New", "new.esp"),
    ];
    let mut page = server;
    for edit in &edits {
        page = edit_server(&mine, &page.seen, edit).await.unwrap().server;
    }
    assert_eq!(names(&page), ["New", "ModB", "ModC"]);
    let states: Vec<_> = page.packages.iter().map(|package| package.state).collect();
    use ManagedPackageState::*;
    assert_eq!(states, [New, Replaced, Installed]);
    let changes = &page.changes;
    assert_eq!(changes.added.len(), 1);
    assert_eq!(changes.added[0].plugins, ["new.esp"]);
    assert_eq!(changes.replaced[0].name, "ModB");
    assert_eq!(changes.removed, ["ModA"]);
    assert_eq!(changes.disabled, ["New", "ModC"]);
    let off: Vec<_> = changes.plugins_disabled.iter().map(|p| &p.plugin).collect();
    assert_eq!(off, ["new.esp", "b.esp"]);
    assert!(
        changes.moved.is_empty(),
        "ModB and ModC are where they were"
    );

    let expected: Vec<_> = page.packages.iter().map(|p| p.entry.clone()).collect();
    let applied = apply_changes_seen(&mine, &page.seen)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(applied.changes, Default::default());
    assert!(applied.status.tes3mp_plugin_list_stale);
    for (after, before) in applied.packages.iter().zip(&expected) {
        assert_eq!(after.entry.relative_dir, before.relative_dir);
        assert_eq!(after.entry.enabled, before.enabled);
        assert_eq!(after.entry.plugins, before.plugins);
    }
    assert_eq!(applied.packages.len(), expected.len());
}

#[tokio::test]
async fn an_upload_that_is_taken_back_does_not_stand_in_the_way() {
    let host = CoAdminHost::start(&[("ModA", &["a.esp"])]).await;
    let mine = client(&host.address, &host.token);
    upload(&host, "New.zip", &zip(&["New/new.esp"]), "New").await;
    let page = read_server(&mine).await.unwrap();
    let edited = edit_server(&mine, &page.seen, &turn("New", false)).await;
    let page = edited.unwrap().server;

    // The staged order still names New, and a host refuses an order that does.
    let staged_at = page.packages[1].staged_at.as_deref();
    let page = remove_package(&mine, "New", staged_at)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(names(&page), ["ModA"]);
    edit_server(&mine, &page.seen, &turn("ModA", false))
        .await
        .unwrap();
}

/// The host has one request for "take the upload back" and "remove the package".
#[tokio::test]
async fn a_delete_does_what_the_page_showed_or_nothing() {
    let host = CoAdminHost::start(THREE).await;
    for address in [host.address.clone(), host.as_an_older_one().await] {
        let mine = client(&address, &host.token);
        let shown = async || {
            let page = read_server(&mine).await.unwrap();
            let upload = page.packages.into_iter().find(|p| p.staged_at.is_some());
            upload.unwrap().staged_at
        };
        let delete = async |staged_at: &Option<String>| {
            remove_package(&mine, "ModA", staged_at.as_deref()).await
        };
        let refused = async |staged_at: &Option<String>| {
            let problem = delete(staged_at).await.unwrap_err();
            assert_eq!(problem.kind, AdminProblemKind::Changed, "at {address}");
        };
        let pending = || load_pending(&host.data_dir).unwrap();

        // Twice on an upload over a package: the second is not for the package.
        host.stage_by_hand("ModA");
        let first = shown().await;
        delete(&first).await.unwrap().unwrap();
        refused(&first).await;
        assert!(pending().is_empty());

        // Somebody has uploaded it anew, or for the first time.
        host.stage_by_hand("ModA");
        refused(&first).await;
        refused(&None).await;
        assert_eq!(pending().staged.len(), 1);
        assert!(pending().removals.is_empty());

        // What somebody else did to another package does not stand in the way.
        delete(&shown().await).await.unwrap().unwrap();
        host.somebody_else_turns_off("ModB");
        delete(&None).await.unwrap().unwrap();
        assert_eq!(pending().removals, ["ModA"]);
        assert_eq!(host.staged_as_enabled(), ["ModA", "ModC"]);
        lerevar_core::admin::clear_staging(&host.data_dir).unwrap();
    }
}

/// Uploads a new archive of this size, or as small as it gets, as "Large" and
/// with the id "it".
fn start_upload(
    host: &CoAdminHost,
    size: u64,
    uploads: &Arc<AdminUploads>,
    sink: Arc<dyn EventSink>,
) -> tokio::task::JoinHandle<Result<StagedPackage, AdminProblem>> {
    let path = host.root.join("Large.zip");
    let archive = zip(&["Large/large.esp"]);
    write(&path, &archive);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_len(size.max(archive.len() as u64)).unwrap();
    let chosen = uploads.choose(&path).path;
    let uploads = uploads.clone();
    let mine = client(&host.address, &host.token);
    tokio::spawn(async move { uploads.upload(&mine, sink, "it", &chosen, "Large").await })
}

/// Cancels the upload "it" as soon as the host has begun to store it. It does so
/// from within the upload, which therefore cannot get to its end first.
struct CancelsOnceStored {
    uploads: Arc<AdminUploads>,
    stored_in: PathBuf,
}

impl EventSink for CancelsOnceStored {
    fn emit(&self, _: &'static str, _: serde_json::Value) {
        if std::fs::read_dir(&self.stored_in).is_ok_and(|mut files| files.next().is_some()) {
            self.uploads.cancel("it");
        }
    }
}

#[tokio::test]
async fn an_upload_cancelled_before_its_last_byte_leaves_nothing_on_the_host() {
    let host = CoAdminHost::start(&[]).await;
    let uploads = Arc::new(AdminUploads::new(host.root.join("repacked")));
    let stored_in = host.data_dir.join(".lerevar/uploads");
    let sink = Arc::new(CancelsOnceStored {
        uploads: uploads.clone(),
        stored_in: stored_in.clone(),
    });
    // Large enough for a second report of its progress.
    let running = start_upload(&host, 2_000_000_000, &uploads, sink);
    let problem = running.await.unwrap().unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::Cancelled);

    let left = || std::fs::read_dir(&stored_in).unwrap().count();
    for _ in 0..200 {
        if left() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(left(), 0);
    assert!(load_pending(&host.data_dir).unwrap().is_empty());
}

/// Gigabytes are not sent first, and the reason is not lost with the connection.
#[tokio::test]
async fn a_co_admin_reads_why_the_host_has_no_room() {
    let limits = UploadLimits::default();
    let (little, all_of_it) = (100 << 20, u64::MAX / 2);
    for (not_applied, stays_free, kind, words) in [
        (little, 0, AdminProblemKind::Refused, "at most 100 MiB"),
        (
            limits.not_applied,
            all_of_it,
            AdminProblemKind::HostFailed,
            "are free now",
        ),
    ] {
        let limits = UploadLimits {
            not_applied,
            stays_free,
        };
        let host = CoAdminHost::start_with(&[], |ctx, _| ctx.with_upload_limits(limits)).await;
        let uploads = Arc::new(AdminUploads::new(host.root.join("repacked")));
        let events = Arc::new(CollectingEventSink::default());
        let running = start_upload(&host, 2_000_000_000, &uploads, events.clone());
        let problem = running.await.unwrap().unwrap_err();
        assert_eq!(problem.kind, kind, "{problem}");
        assert!(problem.message.contains(words), "{problem}");
        assert_eq!(problem.clone().explained(), problem);

        let events = events.events();
        // There is none when the host answers before the first is due.
        let sent = events
            .last()
            .map(|(_, progress)| progress["doneBytes"].clone());
        let sent = sent.map_or(0, |sent| sent.as_u64().unwrap());
        assert!(sent < 1_000_000_000, "{sent}");
        let left = std::fs::read_dir(host.data_dir.join(".lerevar/uploads")).unwrap();
        assert_eq!(left.count(), 0);
    }
}

#[tokio::test]
async fn an_upload_that_is_all_sent_is_not_called_cancelled() {
    let host = CoAdminHost::start(&[]).await;
    let uploads = Arc::new(AdminUploads::new(host.root.join("repacked")));
    let events = Arc::new(CollectingEventSink::default());
    // The host has all of it, and does not get to unpacking it.
    let held = host.context.admin_write_lock.lock().await;
    let running = start_upload(&host, 0, &uploads, events.clone());
    let all_sent =
        |(_, progress): &(_, serde_json::Value)| progress["doneBytes"] == progress["totalBytes"];
    while !events.events().iter().any(all_sent) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    uploads.cancel("it");
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(held);

    let staged = running.await.unwrap().expect("the host has staged it");
    assert_eq!(staged.plugins, ["large.esp"]);
    assert_eq!(load_pending(&host.data_dir).unwrap().staged.len(), 1);
}

#[tokio::test]
async fn only_an_archive_that_was_chosen_and_that_a_host_takes_is_sent() {
    let host = CoAdminHost::start(&[]).await;
    let mine = client(&host.address, &host.token);
    let uploads = AdminUploads::new(host.root.join("repacked"));
    let send = async |path: &str| {
        uploads
            .upload(&mine, Arc::new(NullEventSink), "it", path, "Bodies")
            .await
    };

    let path = host.root.join("Better Bodies-3880-2-2.7z");
    write(&path, b"7z\xbc\xaf\x27\x1c");
    let chosen = uploads.choose(&path);
    assert_eq!(chosen.package_name, "Better Bodies-3880-2-2");
    assert!(chosen.problem.unwrap().contains("damaged"));
    let refused = send(&chosen.path).await.unwrap_err();
    assert_eq!(refused.kind, AdminProblemKind::Local);

    let path = host.root.join("Bodies.tar.xz");
    write(&path, b"\xfd7zXZ\0");
    let problem = uploads.choose(&path).problem.unwrap();
    assert!(problem.contains(".zip, .7z, .rar and .tar.gz"), "{problem}");

    let path = host.root.join("Bodies.zip");
    write(&path, &zip(&["a.esp"]));
    let refused = send(path.to_str().unwrap()).await.unwrap_err();
    assert_eq!(refused.kind, AdminProblemKind::Local);
    assert!(load_pending(&host.data_dir).unwrap().is_empty());
    let chosen = uploads.choose(&path);
    send(&chosen.path).await.unwrap();
}

/// A server that answers everything the same way, and counts who asked.
async fn stub(answer: axum::response::Response<String>) -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let (parts, body) = answer.into_parts();
    let handler = move || async move {
        count.fetch_add(1, Ordering::Relaxed);
        (parts.status, parts.headers, body)
    };
    let router = axum::Router::new().fallback(handler);
    (serve(router).await, asked)
}

async fn serve(router: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

fn answer(status: u16, body: impl Into<String>) -> axum::response::Response<String> {
    axum::response::Response::builder()
        .status(status)
        .body(body.into())
        .unwrap()
}

#[tokio::test]
async fn a_request_with_a_token_follows_nobody_to_another_address() {
    let (elsewhere, asked) = stub(answer(200, "{}")).await;
    for status in [301, 302, 303, 307, 308] {
        let redirect = axum::response::Response::builder()
            .status(status)
            .header("Location", format!("{elsewhere}/admin/status"))
            .body(String::new())
            .unwrap();
        let (address, _) = stub(redirect).await;
        let problem = read_server(&client(&address, "secret")).await.unwrap_err();
        assert_eq!(problem.kind, AdminProblemKind::Redirected);
        assert!(problem.message.contains(&elsewhere), "{}", problem.message);
    }
    assert_eq!(asked.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn every_refusal_is_told_apart() {
    use AdminProblemKind::*;
    let host = CoAdminHost::start(THREE).await;
    let mine = client(&host.address, &host.token);

    // No game server to restart, and no such page.
    assert_eq!(restart_server(&mine).await.unwrap_err().kind, Conflict);
    let http = set_download_page(&mine, "http://example.org").await;
    assert_eq!(http.unwrap_err().kind, Refused);

    let looker = add_admin(&host.data_dir, "looker", ROLE_TEST_STATUS_ONLY).unwrap();
    let problem = read_server(&client(&host.address, &looker.token)).await;
    assert_eq!(problem.unwrap_err().kind, NotAllowed);

    revoke_admin(&host.data_dir, "ada").unwrap();
    assert_eq!(read_server(&mine).await.unwrap_err().kind, TokenRefused);
    save_admins(&host.data_dir, &AdminStore::default()).unwrap();
    assert_eq!(read_server(&mine).await.unwrap_err().kind, TokenRefused);

    for (status, body, kind) in [
        // The router of a host from before a route.
        (404, "", Unsupported),
        (404, r#"{"error":"No package \"X\""}"#, Refused),
        (405, "", Unsupported),
        (409, r#"{"error":"Another admin change"}"#, Conflict),
        (413, "", Refused),
        (502, "<html>proxy</html>", HostFailed),
        (
            503,
            r#"{"error":"No instance is hosting sync"}"#,
            NotHosting,
        ),
        (504, "", NoAnswer),
        (200, "<html>Welcome</html>", Unsupported),
    ] {
        let (address, _) = stub(answer(status, body)).await;
        let problem = read_server(&client(&address, "t")).await.unwrap_err();
        assert_eq!(problem.kind, kind, "for {status} {body}");
        assert!(!problem.explained().message.is_empty());
    }

    // A port that was free a moment ago.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", free.local_addr().unwrap());
    drop(free);
    let problem = read_server(&client(&address, "t")).await.unwrap_err();
    assert_eq!(problem.kind, Unreachable);
}

#[tokio::test]
async fn a_reply_without_an_end_is_not_read_to_the_end() {
    let (address, _) = stub(answer(200, " ".repeat(9 * 1024 * 1024))).await;
    let problem = read_server(&client(&address, "t")).await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::HostFailed);
}

#[tokio::test]
async fn an_order_of_plugins_reaches_the_players() {
    let host = CoAdminHost::start(THREE).await;
    let mine = client(&host.address, &host.token);
    let page = read_server(&mine).await.unwrap();
    assert!(page.plugins_sorted_by_host);
    assert_eq!(page.plugin_order.len(), 3);

    let first = page.plugin_order[0].clone();
    let last = page.plugin_order[2].clone();
    let edit = LoadOrderEdit::MovePlugin {
        plugin: first.clone(),
        after: Some(last),
    };
    let page = edit_server(&mine, &page.seen, &edit).await.unwrap().server;
    assert!(page.changes.plugins_reordered);
    assert!(!page.plugins_sorted_by_host);
    assert_eq!(page.plugin_order[2], first);

    let applied = apply_changes_seen(&mine, &page.seen)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(applied.plugin_order, page.plugin_order);
    let manifest = lerevar_core::instance_data::load_manifest(&host.data_dir).unwrap();
    let players: Vec<_> = manifest
        .resolved
        .content
        .into_iter()
        .filter(|name| page.plugin_order.contains(name))
        .collect();
    assert_eq!(players, page.plugin_order);
    assert!(load_load_order(&host.data_dir)
        .unwrap()
        .content_order
        .is_some());
}

/// A name that the host sent is shown without what could disguise it, and still
/// names the package it belongs to.
#[tokio::test]
async fn a_name_that_disguises_itself_is_shown_plain_and_can_be_changed() {
    let disguised = "Mod\u{202e}A";
    let host = CoAdminHost::start(&[(disguised, &["pse.\u{202e}a.esp"]), THREE[1]]).await;
    let mine = client(&host.address, &host.token);
    let long = "x".repeat(1_000);
    let mut manifest = lerevar_core::instance_data::load_manifest(&host.data_dir).unwrap();
    manifest.instance_name = format!("Friday\u{2066}{long}");
    write(
        &lerevar_core::instance_data::manifest_path(&host.data_dir),
        &serde_json::to_vec(&manifest).unwrap(),
    );

    let page = read_server(&mine).await.unwrap();
    let told = serde_json::to_string(&page).unwrap();
    assert!(!told.contains(['\u{202e}', '\u{2066}']), "{told}");
    assert!(!told.contains(&"x".repeat(300)));
    assert!(told.contains("Fridayx"));
    assert_eq!(names(&page), ["ModA", "ModB"]);

    let edit = turn_plugin("ModA", "pse.a.esp");
    let page = edit_server(&mine, &page.seen, &edit).await.unwrap().server;
    let page = edit_server(&mine, &page.seen, &turn("ModA", false)).await;
    assert_eq!(page.unwrap().server.changes.disabled, ["ModA"]);
    assert_eq!(host.staged_as_enabled(), ["ModB"]);
    remove_package(&mine, "ModA", None).await.unwrap().unwrap();
    assert_eq!(load_pending(&host.data_dir).unwrap().removals, [disguised]);
}

/// A host that answers with these lists, and how long a page takes over them.
async fn a_page_of(
    entries: usize,
    staged: usize,
    removals: usize,
    plugins: usize,
) -> (Result<ManagedServer, AdminProblem>, Duration) {
    use serde_json::json;
    // Every id is the same, which made each new one a search of its own.
    let entry = |index: usize, plugins: Vec<serde_json::Value>| {
        json!({ "id": "x", "name": "x", "kind": "mod", "relativeDir": format!("Mod {index}"),
                "enabled": true, "priority": 10, "plugins": plugins })
    };
    let names: Vec<String> = (0..plugins).map(|n| format!("{n}.esp")).collect();
    let on = |names: &[String]| -> Vec<_> {
        let plugin = |file: &String| json!({ "file": file, "enabled": true });
        names.iter().map(plugin).collect()
    };
    let current: Vec<_> = (0..entries)
        .map(|index| entry(index, if index == 0 { on(&names) } else { vec![] }))
        .collect();
    let load_order = json!({
        "current": { "version": 1, "entries": current },
        "pending": { "version": 1, "entries": [], "contentOrder": names },
        "pluginOrder": names,
    });
    let uploads: Vec<_> = (0..staged)
        .map(|index| {
            json!({ "name": format!("New {index}"), "kind": "mod", "plugins": [],
                    "replacesExisting": false, "archiveBytes": 1, "extractedBytes": 1,
                    "stagedAt": "now", "stagedBy": "bo" })
        })
        .collect();
    let gone: Vec<_> = (0..removals).map(|index| format!("Gone {index}")).collect();
    let status = json!({
        "hosting": true, "tes3mpPluginListStale": false,
        "pendingChanges": { "staged": uploads, "removals": gone, "hasLoadOrder": true },
    });
    let (status, load_order) = (status.to_string(), load_order.to_string());
    let router = axum::Router::new()
        .route("/admin/status", axum::routing::get(|| async { status }))
        .route(
            "/admin/load-order",
            axum::routing::get(|| async { load_order }),
        );
    let mine = client(&serve(router).await, "t");
    let started = Instant::now();
    let page = read_server(&mine).await;
    (page, started.elapsed())
}

#[tokio::test]
async fn a_list_of_any_length_keeps_the_app_only_for_a_moment() {
    let (page, took) = a_page_of(3_000, 3_000, 3_000, 20_000).await;
    let page = page.unwrap();
    assert_eq!(page.packages.len(), 6_000);
    assert_eq!(page.plugin_order.len(), 20_000);
    assert!(took < Duration::from_secs(20), "it took {took:?}");

    for (entries, staged, removals, plugins) in [
        (3_001, 0, 0, 1),
        (1, 3_001, 0, 1),
        (1, 0, 100_000, 1),
        (1, 0, 0, 20_001),
    ] {
        let (page, _) = a_page_of(entries, staged, removals, plugins).await;
        assert_eq!(page.unwrap_err().kind, AdminProblemKind::HostFailed);
    }
}

#[tokio::test]
async fn a_change_that_was_made_is_not_reported_as_failed() {
    let done = axum::routing::any(async || "{}");
    let router = axum::Router::new()
        .route("/admin/apply", done.clone())
        .route("/admin/discard", done.clone())
        .route("/admin/restart", done.clone())
        .route("/admin/download-page", done)
        .fallback(async || axum::http::StatusCode::BAD_GATEWAY);
    let mine = client(&serve(router).await, "t");
    for made in [
        apply_changes_seen(&mine, "seen").await,
        discard_changes_seen(&mine, "seen").await,
        restart_server(&mine).await,
        set_download_page(&mine, "").await,
    ] {
        let unread = made.expect("it was made").unwrap_err();
        assert_eq!(unread.kind, AdminProblemKind::HostFailed);
    }
}

/// A server may be joined at an address that leads to another one. The token
/// goes to the other one only, and the joined server is still known by its own.
#[tokio::test]
async fn a_joined_server_is_recognised_by_the_address_it_was_joined_at() {
    let host = CoAdminHost::start(&[]).await;
    let hosts = SavedHosts::beside(&host.root.join("config.json"));
    let joined: InstanceConfig = serde_json::from_value(serde_json::json!({
        "id": "friday", "name": "Friday", "description": "", "path": "", "dataDir": "",
        "remoteHost": "http://mw.example.org", "remoteSyncPort": 25567,
    }))
    .unwrap();
    let config = LerevarConfig {
        synced_instances: Some(vec![joined]),
        ..LerevarConfig::default()
    };

    let id = hosts
        .add(&host.address, &host.address, &host.token)
        .await
        .unwrap();
    assert!(hosts.list(&config).unwrap()[0].joined.is_empty());
    let again = hosts
        .add(&host.address, "http://mw.example.org", &host.token)
        .await
        .unwrap();
    assert_eq!(again, id);
    let joined = &hosts.list(&config).unwrap()[0].joined;
    assert_eq!(joined[0].instance_id, "friday");
    assert!(hosts.client(&id, &host.address).is_ok());
    assert!(hosts.client(&id, "http://mw.example.org").is_err());
}
