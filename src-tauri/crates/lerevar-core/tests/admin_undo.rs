//! A co-admin takes their changes back in the app, against a real host.

mod co_admin_host;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use co_admin_host::{write, zip, CoAdminHost};
use lerevar_core::admin::{
    clear_staging, execute_apply, load_pending, save_pending, staged_package_dir,
};
use lerevar_core::admin_client::load_order::LoadOrderEdit;
use lerevar_core::admin_client::server::{read_server, Made, ManagedServer};
use lerevar_core::admin_client::undo::{OwnCopies, UndoHistory, UndoableChange};
use lerevar_core::admin_client::{AdminClient, AdminProblem, AdminProblemKind, AdminUploads};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{load_load_order, LoadOrder};
use lerevar_core::reporter::{CollectingEventSink, NullEventSink};
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::{sync_if_needed, SyncCoordinator};

const THREE: &[(&str, &[&str])] = &[
    ("ModA", &["a.esp"]),
    ("ModB", &["b.esp"]),
    ("ModC", &["c.esp"]),
];

/// The app of a co-admin who also plays on the server.
struct App<'a> {
    host: &'a CoAdminHost,
    client: AdminClient,
    history: UndoHistory,
    uploads: AdminUploads,
    joined: InstanceConfig,
}

impl<'a> App<'a> {
    fn at(host: &'a CoAdminHost, address: &str) -> Self {
        let root = host.root.join("joined");
        write(
            &root.join("tes3mp/tes3mp-client-default.cfg"),
            b"[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(root.join("data")).unwrap();
        let joined = serde_json::json!({
            "id": "joined", "name": "Friday", "description": "",
            "path": root, "dataDir": root.join("data"),
            "remoteHost": host.address, "remoteSyncPort": 0, "syncPassword": "swordfish",
        });
        Self {
            host,
            client: AdminClient::new(address, 0, host.token.clone()).unwrap(),
            history: UndoHistory::default(),
            uploads: AdminUploads::new(host.root.join("repacked")),
            joined: serde_json::from_value(joined).unwrap(),
        }
    }

    fn of(host: &'a CoAdminHost) -> Self {
        Self::at(host, &host.address)
    }

    async fn sync(&self) {
        let trusted = TrustedRuntimeRepos::builtin_only();
        let outcome = sync_if_needed(
            Arc::new(CollectingEventSink::default()),
            Arc::new(SyncCoordinator::new()),
            &self.joined,
            false,
            &trusted,
            None,
            &[],
        );
        assert!(outcome.await.unwrap().validation.valid);
    }

    async fn look(&self) -> ManagedServer {
        let server = read_server(&self.client).await.unwrap();
        self.history.show(&self.client, server)
    }

    async fn edit(&self, edit: LoadOrderEdit) {
        let seen = self.look().await.seen;
        let edited = self.history.edit(&self.client, &seen, &edit).await;
        edited.unwrap();
    }

    async fn turn_off(&self, package: &str) {
        let package = package.to_string();
        self.edit(LoadOrderEdit::SetPackageEnabled {
            package,
            enabled: false,
        })
        .await;
    }

    async fn remove(&self, package: &str) {
        let removed = self.history.remove(&self.client, package, None).await;
        removed.unwrap().unwrap();
    }

    async fn upload(&self, package: &str, files: &[&str]) {
        let path = self.host.root.join(format!("{package}.zip"));
        write(&path, &zip(files));
        let chosen = self.uploads.choose(&path).path;
        let (sink, id) = (Arc::new(NullEventSink), "upload");
        let sent = self
            .uploads
            .upload(&self.client, sink, id, &chosen, package);
        self.history.uploaded(&self.client, &sent.await.unwrap());
    }

    /// Applies what waits, and expects that all of it can be taken back.
    async fn apply(&self) -> ManagedServer {
        let config = LerevarConfig::default();
        let copies = OwnCopies::of(self.joined.clone(), &config);
        let seen = self.look().await.seen;
        let answer = self
            .history
            .apply(&self.client, &seen, Some(&copies), false)
            .await
            .unwrap();
        assert_eq!(answer.gone, Vec::<String>::new());
        answer.made.unwrap().unwrap()
    }

    async fn try_undo(&self) -> Result<Made, AdminProblem> {
        let step = self.look().await.undo.expect("something to take back");
        let sink = Arc::new(NullEventSink);
        self.history
            .undo(&self.client, &step.id, &self.uploads, sink, "undo")
            .await
    }

    async fn undo(&self) -> ManagedServer {
        self.try_undo().await.unwrap().unwrap()
    }

    /// Where the old files are put aside.
    fn put_aside(&self) -> PathBuf {
        self.host.root.join("joined/data/.lerevar/undo")
    }
}

fn move_first(package: &str) -> LoadOrderEdit {
    LoadOrderEdit::MovePackage {
        package: package.to_string(),
        after: None,
    }
}

/// The files below `folder` with what is in them, without Lerevar's own.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    fn collect(root: &Path, folder: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name() == ".lerevar" {
                continue;
            }
            if path.is_dir() {
                collect(root, &path, files);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                files.insert(name.replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    collect(folder, folder, &mut found);
    found
}

/// What players notice of a load order: the packages and plugins, and which are on.
fn meaning(order: &LoadOrder) -> Vec<String> {
    let mut entries: Vec<_> = order.entries.iter().collect();
    entries.sort_by_key(|entry| entry.priority);
    let words = entries.iter().map(|entry| {
        let plugins: Vec<_> = entry.plugins.iter().map(|p| (&p.file, p.enabled)).collect();
        format!("{} {} {plugins:?}", entry.relative_dir, entry.enabled)
    });
    words.collect()
}

fn names(server: &ManagedServer) -> Vec<&str> {
    let packages = server.packages.iter();
    packages.map(|p| p.entry.relative_dir.as_str()).collect()
}

/// Somebody else applies what waits.
fn applied_by_bo(host: &CoAdminHost) {
    let root = host.data_dir.parent().unwrap();
    execute_apply("co-admin-instance", "Friday Server", root, &host.data_dir).unwrap();
}

#[tokio::test]
async fn changes_that_wait_are_taken_back_one_after_the_other() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    assert_eq!(app.look().await.undo, None);

    app.turn_off("ModA").await;
    app.edit(move_first("ModC")).await;
    app.remove("ModB").await;
    app.upload("New", &["New/new.esp"]).await;
    let page = app.look().await;
    assert_eq!(names(&page), ["ModC", "ModA", "New"]);
    let last = page.undo.unwrap().change;
    let package = "New".to_string();
    assert_eq!(last, UndoableChange::Upload { package });

    let page = app.undo().await;
    assert_eq!(names(&page), ["ModC", "ModA"]);
    let package = "ModB".to_string();
    assert_eq!(
        page.undo.unwrap().change,
        UndoableChange::Removal { package }
    );
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModC", "ModA", "ModB"]);
    assert_eq!(page.changes.removed, Vec::<String>::new());
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(page.changes.disabled, ["ModA"]);
    let page = app.undo().await;
    assert_eq!(page.undo, None);
    // Nor does an order wait that says what the server has already.
    assert_eq!(page.status.pending_changes, None);
}

/// The host deletes the old files at the apply, and the co-admin's own copy loses them at
/// the sync after it.
#[tokio::test]
async fn what_was_applied_comes_back_after_a_sync_too() {
    let host = CoAdminHost::start(THREE).await;
    // Everything in it is in one folder, which an upload may lose.
    let alone = host.data_dir.join("ModA/a.esp");
    std::fs::remove_file(alone).unwrap();
    let state = || {
        let order = load_load_order(&host.data_dir).unwrap();
        (files(&host.data_dir), meaning(&order))
    };
    let app = App::of(&host);
    app.edit(move_first("ModB")).await;
    app.apply().await;
    app.sync().await;
    let first = state();

    app.remove("ModA").await;
    app.upload("ModB", &["ModB/b.esp", "ModB/extra.esp"]).await;
    app.upload("New", &["New/new.esp"]).await;
    app.turn_off("ModC").await;
    app.edit(move_first("New")).await;
    let page = app.apply().await;
    assert_eq!(names(&page), ["New", "ModB", "ModC"]);
    app.sync().await;
    let second = state();
    app.upload("ModC", &["ModC/c.esp", "ModC/d.esp"]).await;
    // It is off, so that no player has it.
    app.edit(LoadOrderEdit::SetPackageEnabled {
        package: "ModC".to_string(),
        enabled: true,
    })
    .await;
    app.undo().await;
    app.undo().await;
    app.remove("New").await;
    app.apply().await;
    app.sync().await;

    app.undo().await;
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModB", "ModA", "ModC"]);
    let change = |of: &[lerevar_core::admin::StagedPackage]| -> Vec<String> {
        of.iter().map(|package| package.name.clone()).collect()
    };
    assert_eq!(change(&page.changes.added), ["ModA"]);
    assert_eq!(change(&page.changes.replaced), ["ModB"]);
    assert_ne!(state(), first, "players notice nothing before an apply");

    // Thrown away, it is there to be taken back again.
    let seen = page.seen;
    let page = app.history.discard(&app.client, &seen).await;
    let page = page.unwrap().unwrap();
    assert!(matches!(
        page.undo.unwrap().change,
        UndoableChange::Apply { .. }
    ));
    app.undo().await;
    app.apply().await;
    app.sync().await;
    assert_eq!(state(), second);
    app.undo().await;
    app.undo().await;
    app.undo().await;
    app.apply().await;
    assert_eq!(state(), first);

    assert!(app.put_aside().is_dir());
    let left = |folder: &Path| std::fs::read_dir(folder).unwrap().count();
    let joined = app.joined.clone();
    let put_aside = app.put_aside();
    drop(app);
    assert_eq!(left(&put_aside), 0);
    write(&put_aside.join("left/behind.esp"), b"");
    let config = LerevarConfig {
        synced_instances: Some(vec![joined]),
        ..LerevarConfig::default()
    };
    lerevar_core::admin_client::undo::delete_all(&config);
    assert!(!put_aside.exists());
}

#[tokio::test]
async fn what_cannot_come_back_is_not_applied_before_the_co_admin_agrees() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    // Players do not get what is off.
    app.turn_off("ModA").await;
    app.apply().await;
    app.sync().await;
    app.remove("ModA").await;
    app.remove("ModB").await;

    let page = app.look().await;
    let copies = OwnCopies::of(app.joined.clone(), &LerevarConfig::default());
    for (copies, gone) in [(Some(&copies), &["ModA"][..]), (None, &["ModA", "ModB"])] {
        let apply = |agreed| app.history.apply(&app.client, &page.seen, copies, agreed);
        let answer = apply(false).await.unwrap();
        assert_eq!(answer.made, None);
        assert_eq!(answer.gone, gone);
        assert!(host.data_dir.join("ModA").is_dir());
    }
    let left = || std::fs::read_dir(app.put_aside()).unwrap().count();
    assert_eq!(left(), 0, "nothing is kept for what was not done");
    let agreed = app
        .history
        .apply(&app.client, &page.seen, Some(&copies), true);
    let page = agreed.await.unwrap().made.unwrap().unwrap();
    assert!(!host.data_dir.join("ModA").exists());
    let UndoableChange::Apply { gone, .. } = page.undo.unwrap().change else {
        panic!("the apply is what can be taken back");
    };
    assert_eq!(gone, ["ModA"]);
    assert_eq!(left(), 1);
    assert_eq!(names(&app.undo().await), ["ModB", "ModC"]);
}

#[tokio::test]
async fn only_what_the_host_had_is_sent_back_and_only_once() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    app.remove("ModB").await;
    app.apply().await;

    let mut put_aside = std::fs::read_dir(app.put_aside()).unwrap();
    let plugin = put_aside.next().unwrap().unwrap().path().join("ModB/b.esp");
    let old = std::fs::read(&plugin).unwrap();
    std::fs::remove_file(&plugin).unwrap();
    std::fs::write(&plugin, old.to_ascii_uppercase()).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert!(problem.message.contains("changed b.esp"), "{problem}");
    let staged = || load_pending(&host.data_dir).unwrap().staged;
    let first = staged();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].name, "ModA");

    std::fs::write(&plugin, old).unwrap();
    let page = app.undo().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(staged()[0], first[0]);
}

#[tokio::test]
async fn what_somebody_else_does_stays() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.turn_off("ModA").await;
    host.somebody_else_turns_off("ModC");
    let page = app.undo().await;
    assert_eq!(page.changes.disabled, ["ModC"]);

    app.remove("ModB").await;
    app.apply().await;
    host.stage_by_hand("ModB");
    let theirs = load_pending(&host.data_dir).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::Conflict);
    assert!(
        problem.message.contains("bo has uploaded ModB"),
        "{problem}"
    );
    assert_eq!(load_pending(&host.data_dir).unwrap(), theirs);
    // It can be done once that is out of the way.
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}

#[tokio::test]
async fn what_somebody_else_has_applied_or_thrown_away_is_not_offered() {
    let host = CoAdminHost::start(THREE).await;
    let app = App::of(&host);
    app.sync().await;
    app.remove("ModA").await;
    let before = app.apply().await.undo;

    app.turn_off("ModB").await;
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(app.look().await.undo, before);
    // Also where what they threw away was the way back.
    app.undo().await;
    assert_eq!(app.look().await.undo, None);
    clear_staging(&host.data_dir).unwrap();
    assert_eq!(app.look().await.undo, before);

    app.undo().await;
    applied_by_bo(&host);
    let page = app.look().await;
    assert_eq!(names(&page), ["ModA", "ModB", "ModC"]);
    assert_eq!(page.undo, None);

    // Between two looks.
    app.remove("ModC").await;
    let step = app.look().await.undo.unwrap();
    applied_by_bo(&host);
    let sink = Arc::new(NullEventSink);
    let late = app
        .history
        .undo(&app.client, &step.id, &app.uploads, sink, "undo");
    let problem = late.await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert_eq!(app.look().await.undo, None);
    let mut pending = load_pending(&host.data_dir).unwrap();
    assert!(pending.is_empty());

    // Nor is an upload that they have taken out.
    app.upload("New", &["New/new.esp"]).await;
    pending = load_pending(&host.data_dir).unwrap();
    pending.remove_staged("New").unwrap();
    pending.mark_removal("ModA");
    save_pending(&host.data_dir, &pending).unwrap();
    std::fs::remove_dir_all(staged_package_dir(&host.data_dir, "New")).unwrap();
    let problem = app.try_undo().await.unwrap_err();
    assert!(problem.message.contains("any more"), "{problem}");
    assert_eq!(app.look().await.undo, None);
}

/// A proxy in front of the host gives up on an apply that takes long, and the host goes on.
#[tokio::test]
async fn an_apply_without_an_answer_can_be_taken_back() {
    use axum::extract::Request;
    use axum::response::IntoResponse as _;

    let host = CoAdminHost::start(THREE).await;
    let behind = host.address.clone();
    let proxy = move |request: Request| async move {
        let (parts, body) = request.into_parts();
        let mut headers = parts.headers;
        headers.remove("host");
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let reply = reqwest::Client::new()
            .request(parts.method, format!("{behind}{}", parts.uri))
            .headers(headers)
            .body(body);
        let reply = reply.send().await.unwrap();
        if parts.uri.path() == "/admin/apply" {
            return reqwest::StatusCode::GATEWAY_TIMEOUT.into_response();
        }
        (reply.status(), reply.bytes().await.unwrap()).into_response()
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let router = axum::Router::new().fallback(proxy);
        axum::serve(listener, router).await.unwrap();
    });

    let app = App::at(&host, &address);
    app.sync().await;
    app.remove("ModA").await;
    let seen = app.look().await.seen;
    let copies = OwnCopies::of(app.joined.clone(), &LerevarConfig::default());
    let applied = app.history.apply(&app.client, &seen, Some(&copies), false);
    let problem = applied.await.unwrap_err();
    assert_eq!(problem.kind, AdminProblemKind::NoAnswer);
    assert!(!host.data_dir.join("ModA").exists());
    assert_eq!(names(&app.undo().await), ["ModA", "ModB", "ModC"]);
}
