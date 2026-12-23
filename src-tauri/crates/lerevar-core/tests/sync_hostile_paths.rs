//! A host decides what a client downloads and deletes, so the paths in its manifest are
//! the fence between a hostile host and the rest of the player's disk. These tests run a
//! real `sync_if_needed` against a host whose manifest points outside the instance, and
//! check that the player's own files are untouched.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_core::data::InstanceConfig;
use lerevar_core::reporter::CollectingEventSink;
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::sync::sync_if_needed;
use lerevar_core::sync_client::SyncCoordinator;

const PAYLOAD: &[u8] = b"written by the host";
const PAYLOAD_CHECKSUM: &str =
    "sha256:b185955c4d873291dd419857aaf495825b0b602ed68b19773f7da4c446a3b7b6";

/// Serves a manifest with one package of one file, and `PAYLOAD` for every file request.
async fn hostile_host(relative_dir: String, file_path: String) -> u16 {
    use axum::routing::get;

    let manifest = serde_json::json!({
        "version": 1,
        "instanceId": "hostile",
        "instanceName": "Hostile",
        "generatedAt": "now",
        "packages": [{
            "id": "pkg",
            "name": "Hostile",
            "kind": "replacer",
            "relativeDir": relative_dir,
            "priority": 10,
            "treeChecksum": "sha256:tree",
            "totalSizeBytes": PAYLOAD.len(),
            "fileCount": 1,
            "files": [{ "path": file_path, "size": PAYLOAD.len(), "checksum": PAYLOAD_CHECKSUM }]
        }],
        "resolved": { "encoding": "win1252", "dataPaths": [], "content": [] },
        "totalDownloadBytes": PAYLOAD.len()
    });
    let router = axum::Router::new()
        .route(
            "/manifest",
            get(move || async move { axum::Json(manifest) }),
        )
        .route("/packages/{id}/files/{*path}", get(|| async { PAYLOAD }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

/// A player's disk: an instance folder, and beside it a folder that is none of the host's
/// business.
struct Player {
    root: PathBuf,
    instance: PathBuf,
    save: PathBuf,
}

impl Player {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "lerevar-hostile-paths-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let instance = root.join("instance");
        std::fs::create_dir_all(instance.join("data")).unwrap();
        std::fs::create_dir_all(instance.join("tes3mp")).unwrap();
        std::fs::write(
            instance.join("tes3mp/tes3mp-client-default.cfg"),
            "[General]\ndestinationAddress = 0.0.0.0\nport = 0\npassword = \n",
        )
        .unwrap();
        let save = root.join("saves/quicksave.omwsave");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&save, b"two hundred hours").unwrap();
        Self {
            root,
            instance,
            save,
        }
    }

    /// Syncs once and returns the outcome's error, if it had one.
    async fn sync(&self, relative_dir: &str, file_path: &str) -> Option<String> {
        let port = hostile_host(relative_dir.to_string(), file_path.to_string()).await;
        let instance = InstanceConfig {
            id: "hostile".into(),
            name: "Hostile".into(),
            description: String::new(),
            path: self.instance.to_string_lossy().into_owned(),
            data_dir: self.instance.join("data").to_string_lossy().into_owned(),
            release_id: None,
            runtime: None,
            runtime_hint: None,
            tes3mp_download_page: None,
            remote_host: Some("127.0.0.1".into()),
            remote_sync_port: Some(port),
            last_synced_at: None,
            tes3mp_server_port: None,
            sync_password: None,
        };
        sync_if_needed(
            Arc::new(CollectingEventSink::default()),
            Arc::new(SyncCoordinator::new()),
            &instance,
            false,
            &TrustedRuntimeRepos::builtin_only(),
            None,
        )
        .await
        .err()
    }

    /// Files in the data folder that no package named by the host may touch: another
    /// package's, and Lerevar's own.
    fn own_files(&self) -> Vec<PathBuf> {
        let files = ["data/Other/keep.txt", "data/.lerevar/keep.txt"];
        files
            .iter()
            .map(|file| {
                let path = self.instance.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"keep").unwrap();
                path
            })
            .collect()
    }

    fn assert_untouched(&self, case: &str) {
        assert_eq!(
            std::fs::read(&self.save).ok().as_deref(),
            Some(b"two hundred hours".as_slice()),
            "{case}: the player's save was deleted or changed"
        );
        let outside: Vec<_> = walk(&self.root)
            .into_iter()
            .filter(|path| !path.starts_with(&self.instance) && *path != self.save)
            .collect();
        assert!(outside.is_empty(), "{case}: written outside: {outside:?}");
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The same host and player with nothing hostile in the manifest: without this, the
/// refusals below could come from a sync that never works.
#[tokio::test]
async fn an_ordinary_package_still_syncs() {
    let player = Player::new("ordinary");
    let error = player
        .sync("Better..Bodies v1.2", "textures/a..b.dds")
        .await;
    assert_eq!(error, None);
    let file = player
        .instance
        .join("data/Better..Bodies v1.2/textures/a..b.dds");
    assert_eq!(std::fs::read(file).unwrap(), PAYLOAD);
    player.assert_untouched("an ordinary package");
}

#[tokio::test]
async fn a_package_folder_cannot_leave_the_instance() {
    let player = Player::new("package-relative");
    let error = player.sync("../../saves", "a.txt").await;
    player.assert_untouched("a relative package folder");
    assert_refused(error, "../../saves");

    let player = Player::new("package-absolute");
    let saves = player.save.parent().unwrap().to_string_lossy().into_owned();
    let error = player.sync(&saves, "a.txt").await;
    player.assert_untouched("an absolute package folder");
    assert_refused(error, &saves);
}

#[tokio::test]
async fn a_package_file_cannot_leave_its_package() {
    let player = Player::new("file-relative");
    let error = player.sync("Mod", "../../../saves/a.txt").await;
    player.assert_untouched("a relative file path");
    assert_refused(error, "../../../saves/a.txt");

    let player = Player::new("file-absolute");
    let target = player
        .root
        .join("saves/a.txt")
        .to_string_lossy()
        .into_owned();
    let error = player.sync("Mod", &target).await;
    player.assert_untouched("an absolute file path");
    assert_refused(error, &target);
}

/// `.` is the data folder itself: pruning it as a package would delete every other one.
#[tokio::test]
async fn a_package_cannot_claim_the_data_folder_or_lerevars_own() {
    for claimed in [".", ".lerevar", "Mod/..", "Mod/Sub", "tes3mp", ""] {
        let player = Player::new("claims-data");
        let own = player.own_files();
        let error = player.sync(claimed, "a.txt").await;
        assert_kept(&own, claimed);
        assert_refused(error, claimed);
    }
}

/// One folder can have several names, and a check of names alone sees only one of them.
#[cfg(unix)]
#[tokio::test]
async fn a_package_cannot_be_lerevars_own_folder_by_another_name() {
    let player = Player::new("alias");
    let own = player.own_files();
    let data = player.instance.join("data");
    std::os::unix::fs::symlink(data.join(".lerevar"), data.join("NEREVA~1")).unwrap();
    let error = player.sync("NEREVA~1", "a.txt").await;
    assert_kept(&own, "NEREVA~1");
    assert_refused(error, "NEREVA~1");
}

/// The same, with the aliases Windows makes by itself. A volume without short names has
/// no `NEREVA~1`, and there it is an ordinary folder.
#[cfg(windows)]
#[tokio::test]
async fn windows_names_cannot_reach_outside_a_package() {
    for claimed in [
        "NEREVA~1",
        ". ",
        "...",
        "C:",
        "C:saves",
        r"..\..\saves",
        r"Mod\Sub",
    ] {
        let player = Player::new("windows-folder");
        let own = player.own_files();
        if claimed == "NEREVA~1" && !player.instance.join("data").join(claimed).exists() {
            continue;
        }
        let error = player.sync(claimed, "a.txt").await;
        player.assert_untouched(claimed);
        assert_kept(&own, claimed);
        assert_refused(error, claimed);
    }
    for path in [r"..\..\..\saves\a.txt", "C:a.txt", r"\a.txt"] {
        let player = Player::new("windows-file");
        let error = player.sync("Mod", path).await;
        player.assert_untouched(path);
        assert_refused(error, path);
    }
}

/// Names that Linux allows and Windows does not: a host on Linux may well have them.
#[cfg(unix)]
#[tokio::test]
async fn names_only_windows_objects_to_still_sync_elsewhere() {
    for (folder, file) in [
        (r"Tamriel\Rebuilt", "a.txt"),
        ("Mod: Redux ", "a.txt"),
        ("Mod", ".../notes: old. "),
    ] {
        let player = Player::new("linux-names");
        assert_eq!(
            player.sync(folder, file).await,
            None,
            "{folder:?} / {file:?}"
        );
        let path = player.instance.join("data").join(folder).join(file);
        assert_eq!(std::fs::read(path).unwrap(), PAYLOAD);
    }
}

fn assert_kept(own: &[PathBuf], claimed: &str) {
    for file in own {
        assert_eq!(
            std::fs::read(file).ok().as_deref(),
            Some(b"keep".as_slice()),
            "{claimed:?} deleted or changed {}",
            file.display()
        );
    }
}

/// The player is told which path was refused, so that the host's owner can find it.
fn assert_refused(error: Option<String>, path: &str) {
    let error = error.unwrap_or_else(|| panic!("{path:?} was accepted"));
    assert!(
        error.contains("nothing was synced") && error.contains(&format!("{path:?}")),
        "{path:?} failed for another reason: {error}"
    );
}
