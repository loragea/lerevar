//! Two servers with mods in common: a file the player has from the one is not
//! downloaded again for the other, takes up room once, and what happens to it
//! on one server does not reach the other.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{build_manifest, load_load_order, scan_and_merge_load_order};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{router, serve, try_bind};
use lerevar_core::reporter::CollectingEventSink;
use lerevar_core::runtime::TrustedRuntimeRepos;
use lerevar_core::sync_client::{other_joined_servers, sync_if_needed, SyncCoordinator};
use lerevar_core::sync_host::{new_shared_hosting_manifest_cache, new_shared_sync_host};
use serde_json::json;

const SHARED: &[u8] = b"a texture that both servers have";
const SHARED_PATH: &str = "Textures/Tx/sky.dds";

fn write(path: &Path, contents: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

struct Trial(PathBuf);

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Trial {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lerevar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Trial(root)
    }

    /// Where the host `name` keeps a mod file.
    fn hosts(&self, name: &str, file: &str) -> PathBuf {
        self.0.join(name).join("data").join(file)
    }

    /// Where the player keeps the same file.
    fn players(&self, name: &str, file: &str) -> PathBuf {
        self.0
            .join(format!("joined-{name}"))
            .join("data")
            .join(file)
    }

    /// Lets the host take in the mods in its folder.
    fn publish(&self, name: &str) {
        let root = self.0.join(name);
        write(
            &root.join("tes3mp/server/scripts/config.lua"),
            b"config = {}\n",
        );
        write(
            &root.join("tes3mp/tes3mp-server-default.cfg"),
            b"[General]\nport = 25565\n",
        );
        std::fs::create_dir_all(root.join("tes3mp/server/data")).unwrap();
        let data_dir = root.join("data");
        scan_and_merge_load_order(&data_dir, &mut None).unwrap();
        let order = load_load_order(&data_dir).unwrap();
        build_manifest(name, name, &root, &data_dir, &order, &mut None).unwrap();
    }

    /// Starts the host and gives the player an instance for it.
    async fn join(&self, name: &str) -> InstanceConfig {
        self.publish(name);
        let sync_host = new_shared_sync_host();
        {
            let mut host = sync_host.lock().unwrap();
            host.hosting_instance_id = Some(name.to_string());
            host.hosting_data_dir = Some(self.0.join(name).join("data"));
            host.hosting_instance_root = Some(self.0.join(name));
        }
        let ctx = ServerContext::new(sync_host, new_shared_hosting_manifest_cache());
        let listener = try_bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = serve(listener, router(ctx)).await;
        });

        let root = self.0.join(format!("joined-{name}"));
        write(
            &root.join("tes3mp/tes3mp-client-default.cfg"),
            b"[General]\ndestinationAddress = localhost\nport = 25565\npassword = \n",
        );
        std::fs::create_dir_all(root.join("data")).unwrap();
        serde_json::from_value(json!({
            "id": format!("joined-{name}"), "name": name, "description": "",
            "path": root, "dataDir": root.join("data"),
            "remoteHost": "127.0.0.1", "remoteSyncPort": port,
        }))
        .unwrap()
    }
}

/// Syncs, and returns how many bytes came over the network.
async fn sync(instance: &InstanceConfig, force: bool, others: &[PathBuf]) -> u64 {
    let sink = Arc::new(CollectingEventSink::default());
    let outcome = sync_if_needed(
        sink.clone(),
        Arc::new(SyncCoordinator::new()),
        instance,
        force,
        &TrustedRuntimeRepos::builtin_only(),
        None,
        others,
    )
    .await
    .expect("sync");
    assert!(outcome.validation.valid);
    let events = sink.events();
    let (_, done) = events
        .iter()
        .rfind(|(name, _)| *name == "sync-progress")
        .unwrap();
    assert_eq!(done["phase"], "complete", "{done}");
    done["bytesDone"].as_u64().unwrap()
}

#[tokio::test]
async fn a_file_two_servers_have_is_downloaded_once() {
    let trial = Trial::new("shared-files");
    let read = |path: PathBuf| std::fs::read(path).unwrap();
    // The same file under another mod's name and in another place.
    write(&trial.hosts("one", &format!("Sky/{SHARED_PATH}")), SHARED);
    write(&trial.hosts("two", "Weather/sky.dds"), SHARED);
    write(&trial.hosts("two", "Own/two.dds"), b"only two has it");

    let one = trial.join("one").await;
    let two = trial.join("two").await;
    // A server the player hosts gives nothing: its files may change in place.
    let hosted: InstanceConfig = serde_json::from_value(json!({
        "id": "hosted", "name": "Hosted", "description": "",
        "path": trial.0.join("one"), "dataDir": trial.0.join("one/data"),
    }))
    .unwrap();
    let config = LerevarConfig {
        owned_instances: Some(vec![hosted]),
        synced_instances: Some(vec![one.clone(), two.clone()]),
        ..Default::default()
    };
    let beside_one = other_joined_servers(&config, &one.id);
    let beside_two = other_joined_servers(&config, &two.id);
    assert_eq!(beside_two, [trial.players("one", "")]);

    // The other server is not synced yet, and has nothing to give.
    let all = SHARED.len() as u64;
    assert_eq!(sync(&one, false, &beside_one).await, all);
    let own = b"only two has it".len() as u64;
    assert_eq!(sync(&two, false, &beside_two).await, own);
    let ones = trial.players("one", &format!("Sky/{SHARED_PATH}"));
    let twos = trial.players("two", "Weather/sky.dds");
    assert_eq!(read(twos.clone()), SHARED);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        assert_eq!(inode(&ones), inode(&twos), "it takes up room twice");
    }

    // The second server moves to another version of it.
    write(&trial.hosts("two", "Weather/sky.dds"), b"a new sky");
    trial.publish("two");
    sync(&two, false, &beside_two).await;
    assert_eq!(read(twos.clone()), b"a new sky");
    assert_eq!(read(ones.clone()), SHARED, "the first server's changed too");

    // The first follows, and finds the new version with the second.
    write(
        &trial.hosts("one", &format!("Sky/{SHARED_PATH}")),
        b"a new sky",
    );
    trial.publish("one");
    assert_eq!(sync(&one, false, &beside_one).await, 0);
    assert_eq!(read(ones.clone()), b"a new sky");

    // A forced sync is for when files are in doubt: it asks the server.
    assert_eq!(sync(&one, true, &beside_one).await, 9);

    // The second drops the mod, and the first still has it.
    std::fs::remove_dir_all(trial.hosts("two", "Weather")).unwrap();
    trial.publish("two");
    sync(&two, false, &beside_two).await;
    assert!(!twos.exists());
    assert_eq!(read(ones), b"a new sky");
}

/// The player may have changed the other server's file since it was synced, or
/// put a link to something else in its place.
#[tokio::test]
async fn a_changed_file_is_not_passed_on() {
    let trial = Trial::new("shared-files-changed");
    write(&trial.hosts("one", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("one", "Sea/sea.dds"), b"the sea");
    write(&trial.hosts("two", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("two", "Sea/sea.dds"), b"the sea");
    let one = trial.join("one").await;
    let two = trial.join("two").await;
    sync(&one, false, &[]).await;

    let changed = vec![b'x'; SHARED.len()];
    let ones = trial.players("one", "Sky/sky.dds");
    std::fs::write(&ones, &changed).unwrap();
    #[cfg(unix)]
    {
        let elsewhere = trial.0.join("elsewhere");
        write(&elsewhere, b"the sea");
        let sea = trial.players("one", "Sea/sea.dds");
        std::fs::remove_file(&sea).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &sea).unwrap();
    }

    sync(&two, false, &[trial.players("one", "")]).await;
    let twos = trial.players("two", "Sky/sky.dds");
    assert_eq!(std::fs::read(&twos).unwrap(), SHARED);
    assert_eq!(std::fs::read(&ones).unwrap(), changed, "it is the player's");
    let sea = std::fs::symlink_metadata(trial.players("two", "Sea/sea.dds")).unwrap();
    assert!(sea.is_file(), "a link to somewhere else was passed on");
}

/// A mod folder of a joined server may be a link to that of a server the
/// player hosts, whose files may change in place.
#[cfg(unix)]
#[tokio::test]
async fn files_behind_a_linked_folder_are_not_passed_on() {
    use std::os::unix::fs::MetadataExt;
    let trial = Trial::new("shared-files-folder");
    write(&trial.hosts("one", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("two", "Sky/sky.dds"), SHARED);
    let one = trial.join("one").await;
    let two = trial.join("two").await;
    std::os::unix::fs::symlink(trial.hosts("one", "Sky"), trial.players("one", "Sky")).unwrap();
    sync(&one, false, &[]).await;

    let all = SHARED.len() as u64;
    assert_eq!(sync(&two, false, &[trial.players("one", "")]).await, all);
    let theirs = std::fs::metadata(trial.hosts("one", "Sky/sky.dds")).unwrap();
    assert_eq!(theirs.nlink(), 1);
}

/// A sync that was broken off has files on record that it does not look at
/// again. One of them, missing by now, must not come back unchecked.
#[tokio::test]
async fn nothing_is_put_where_a_file_counts_as_checked() {
    let trial = Trial::new("shared-files-resumed");
    write(&trial.hosts("one", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("two", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("two", "Own/two.dds"), b"only two has it");
    let one = trial.join("one").await;
    let two = trial.join("two").await;
    sync(&one, false, &[]).await;
    sync(&two, false, &[]).await;

    let changed = vec![b'x'; SHARED.len()];
    std::fs::write(trial.players("one", "Sky/sky.dds"), &changed).unwrap();
    let twos = trial.players("two", "Sky/sky.dds");
    std::fs::remove_file(&twos).unwrap();
    let state = trial.players("two", ".lerevar/sync-state.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    let files = record["completed"].as_object_mut().unwrap();
    files.retain(|file, _| file.contains("sky.dds"));
    assert_eq!(files.len(), 1);
    std::fs::write(&state, record.to_string()).unwrap();

    sync(&two, false, &[trial.players("one", "")]).await;
    assert_ne!(std::fs::read(&twos).ok(), Some(changed));
}

/// Two servers share a file, and one of them moves to a version that a third
/// has. The other's file must not be written over through the link.
#[tokio::test]
async fn a_new_version_leaves_the_file_of_the_other_server_alone() {
    let trial = Trial::new("shared-files-three");
    write(&trial.hosts("one", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("two", "Sky/sky.dds"), SHARED);
    write(&trial.hosts("three", "Sky/sky.dds"), b"a new sky");
    let one = trial.join("one").await;
    let two = trial.join("two").await;
    let three = trial.join("three").await;
    let folders = ["one", "three"].map(|name| trial.players(name, ""));
    sync(&one, false, &[]).await;
    sync(&three, false, &[]).await;
    assert_eq!(sync(&two, false, &folders).await, 0);

    write(&trial.hosts("two", "Sky/sky.dds"), b"a new sky");
    trial.publish("two");
    assert_eq!(sync(&two, false, &folders).await, 0);
    let read = |name: &str| std::fs::read(trial.players(name, "Sky/sky.dds")).unwrap();
    assert_eq!(read("two"), b"a new sky");
    assert_eq!(read("one"), SHARED);
}

/// What is downloaded is written into a part beside the file. A host that lists another
/// server's file under the name of a part must not get to write into that server's file.
#[tokio::test]
async fn a_file_that_could_be_taken_for_a_part_is_not_shared() {
    let trial = Trial::new("shared-parts");
    write(&trial.hosts("one", "Sky/sky.dds"), SHARED);
    write(
        &trial.hosts("one", "Sky/other.LEREVAR-part"),
        b"another file",
    );
    write(&trial.hosts("two", "Weather/0123.lerevar-part"), SHARED);
    write(&trial.hosts("two", "Weather/other.dds"), b"another file");
    let one = trial.join("one").await;
    let two = trial.join("two").await;
    sync(&one, false, &[]).await;
    let beside_two = [trial.0.join("joined-one/data")];
    let all = (SHARED.len() + b"another file".len()) as u64;
    assert_eq!(sync(&two, false, &beside_two).await, all);
}
