mod manifest_cache;
mod status;

pub use manifest_cache::{
    get_package_file_path, new_shared_hosting_manifest_cache, SharedHostingManifestCache,
};
pub use status::SyncHostStatus;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::reporter::{emit_event, EventSink};
use crate::runtime::RuntimeHint;

/// What a host answers while it serves no server at the address, with a 503.
/// Apps know it by these words, released ones too.
pub const NOT_HOSTING: &str = "No instance is hosting sync";

#[derive(Default, Clone)]
pub struct SyncHostState {
    pub hosting_instance_id: Option<String>,
    pub hosting_data_dir: Option<PathBuf>,
    pub hosting_instance_root: Option<PathBuf>,
    /// Cached TES3MP sync password so file requests do not re-read server cfg every time.
    pub hosting_sync_password: Option<String>,
    /// What players are told that the server is called. Without it, what the manifest
    /// says.
    pub hosting_name: Option<String>,
    /// The hosted instance's `runtime_hint`, served in the manifest summary
    /// so a connecting client's runtime picker can preselect it. Snapshotted
    /// at activation (the config is not readable from the request path) and
    /// refreshed by `set_hosting_runtime_hint` when the operator changes it.
    pub hosting_runtime_hint: Option<RuntimeHint>,
}

pub type SharedSyncHost = Arc<Mutex<SyncHostState>>;

pub fn new_shared_sync_host() -> SharedSyncHost {
    Arc::new(Mutex::new(SyncHostState::default()))
}

/// Points the shared sync host at `instance_id`'s data, clears the hosting
/// manifest cache, and emits `hosting-changed`. Shared by any command that
/// starts or updates hosting for an instance (Tauri-free below the command
/// boundary; the caller constructs `sink` from an `AppHandle`).
// Eight parameters, one per thing "what is being hosted" consists of;
// bundling them into a struct would only move the same list one level out.
#[allow(clippy::too_many_arguments)]
pub fn activate_hosting(
    sync_host: &SharedSyncHost,
    manifest_cache: &SharedHostingManifestCache,
    instance_id: String,
    data_dir: PathBuf,
    instance_root: PathBuf,
    sync_password: String,
    runtime_hint: Option<RuntimeHint>,
    sink: Arc<dyn EventSink>,
) -> Result<(), String> {
    {
        let mut host = sync_host
            .lock()
            .map_err(|_| "Sync host lock poisoned".to_string())?;
        host.hosting_instance_id = Some(instance_id);
        host.hosting_data_dir = Some(data_dir);
        host.hosting_instance_root = Some(instance_root);
        host.hosting_sync_password = Some(sync_password);
        host.hosting_runtime_hint = runtime_hint;
    }

    if let Ok(mut cache) = manifest_cache.write() {
        cache.clear();
    }

    emit_event(&*sink, "hosting-changed", &());
    Ok(())
}

/// Clears hosting state, clears the hosting manifest cache, and emits
/// `hosting-changed`. Mirror of `activate_hosting` for the stop-hosting path.
pub fn deactivate_hosting(
    sync_host: &SharedSyncHost,
    manifest_cache: &SharedHostingManifestCache,
    sink: Arc<dyn EventSink>,
) -> Result<(), String> {
    {
        let mut host = sync_host
            .lock()
            .map_err(|_| "Sync host lock poisoned".to_string())?;
        host.hosting_instance_id = None;
        host.hosting_data_dir = None;
        host.hosting_instance_root = None;
        host.hosting_sync_password = None;
        host.hosting_name = None;
        host.hosting_runtime_hint = None;
    }

    if let Ok(mut cache) = manifest_cache.write() {
        cache.clear();
    }

    emit_event(&*sink, "hosting-changed", &());
    Ok(())
}

/// Makes the sync port ask for the password that the game server of `instance_id`
/// was just started with, if that is the instance being hosted. Without this it
/// would keep the one from when hosting began, or none.
fn set_hosting_sync_password(
    sync_host: &SharedSyncHost,
    instance_id: &str,
    password: String,
) -> Result<(), String> {
    let mut host = sync_host
        .lock()
        .map_err(|_| "Sync host lock poisoned".to_string())?;
    if host.hosting_instance_id.as_deref() == Some(instance_id) {
        host.hosting_sync_password = Some(password);
    }
    Ok(())
}

/// What the sync port does when the game server of an instance has been started. The
/// instance that is hosted gets the password that the server now has. While nothing is
/// hosted, players would find a server that offers no mods, so the last manifest of the
/// instance is hosted, if it is `published`. Another instance that is hosted stays so.
#[allow(clippy::too_many_arguments)]
pub fn host_with_game_server(
    sync_host: &SharedSyncHost,
    manifest_cache: &SharedHostingManifestCache,
    instance_id: &str,
    data_dir: PathBuf,
    instance_root: PathBuf,
    published: bool,
    password: String,
    runtime_hint: Option<RuntimeHint>,
    sink: Arc<dyn EventSink>,
) -> Result<(), String> {
    let nothing_hosted = sync_host
        .lock()
        .map_err(|_| "Sync host lock poisoned".to_string())?
        .hosting_instance_id
        .is_none();
    if !nothing_hosted || !published {
        return set_hosting_sync_password(sync_host, instance_id, password);
    }
    activate_hosting(
        sync_host,
        manifest_cache,
        instance_id.to_string(),
        data_dir,
        instance_root,
        password,
        runtime_hint,
        sink,
    )
}

/// The same as [`set_hosting_sync_password`], and players are told this name from the same
/// moment on.
pub(crate) fn set_hosting_password_and_name(
    sync_host: &SharedSyncHost,
    instance_id: &str,
    password: String,
    name: Option<String>,
) -> Result<(), String> {
    let mut host = sync_host
        .lock()
        .map_err(|_| "Sync host lock poisoned".to_string())?;
    if host.hosting_instance_id.as_deref() == Some(instance_id) {
        host.hosting_sync_password = Some(password);
        host.hosting_name = name;
    }
    Ok(())
}

/// Refreshes the advertised runtime hint if `instance_id` is the instance
/// currently hosting.
///
/// The hint is snapshotted into the hosting state at activation, so an
/// operator who changes it while hosting would otherwise keep serving the
/// old one until the next activation. Returns whether the live state was
/// touched; a change to an instance that is not hosting is not an error.
pub fn set_hosting_runtime_hint(
    sync_host: &SharedSyncHost,
    instance_id: &str,
    runtime_hint: Option<RuntimeHint>,
) -> Result<bool, String> {
    let mut host = sync_host
        .lock()
        .map_err(|_| "Sync host lock poisoned".to_string())?;

    if host.hosting_instance_id.as_deref() != Some(instance_id) {
        return Ok(false);
    }
    host.hosting_runtime_hint = runtime_hint;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reporter::NullEventSink;

    #[test]
    fn only_the_hosted_servers_password_reaches_the_sync_port() {
        let sync_host = new_shared_sync_host();
        sync_host.lock().unwrap().hosting_instance_id = Some("hosted".to_string());
        let password = || sync_host.lock().unwrap().hosting_sync_password.clone();

        set_hosting_sync_password(&sync_host, "another", "theirs".to_string()).unwrap();
        assert_eq!(password(), None);
        set_hosting_sync_password(&sync_host, "hosted", "ours".to_string()).unwrap();
        assert_eq!(password().as_deref(), Some("ours"));
    }

    #[test]
    fn a_started_server_has_its_mods_hosted_unless_another_is() {
        let hosted = |before: Option<&str>, published: bool| {
            let sync_host = new_shared_sync_host();
            sync_host.lock().unwrap().hosting_instance_id = before.map(str::to_string);
            host_with_game_server(
                &sync_host,
                &new_shared_hosting_manifest_cache(),
                "started",
                PathBuf::from("/started/data"),
                PathBuf::from("/started"),
                published,
                "ours".to_string(),
                None,
                Arc::new(NullEventSink),
            )
            .unwrap();
            let host = sync_host.lock().unwrap().clone();
            (host.hosting_instance_id, host.hosting_sync_password)
        };
        let text = |text: &str| Some(text.to_string());
        assert_eq!(hosted(None, true), (text("started"), text("ours")));
        assert_eq!(hosted(None, false), (None, None));
        assert_eq!(hosted(Some("another"), true), (text("another"), None));
        assert_eq!(
            hosted(Some("started"), true),
            (text("started"), text("ours"))
        );
    }
}
