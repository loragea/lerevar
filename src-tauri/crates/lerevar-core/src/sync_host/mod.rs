mod manifest_cache;
mod status;

pub use manifest_cache::{
    get_package_file_path, new_shared_hosting_manifest_cache, SharedHostingManifestCache,
};
pub use status::SyncHostStatus;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::data::InstanceConfig;
use crate::reporter::{emit_event, EventSink};
use crate::runtime::{normalize_runtime_hint, DownloadPage, RuntimeHint};

/// What a host tells its players about getting the right TES3MP. The owner
/// sets both, and neither installs anything on its own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeAdvice {
    /// The release the client's runtime picker preselects, if the player
    /// trusts its repository.
    pub hint: Option<RuntimeHint>,
    /// The page a player who lacks the build is pointed to.
    pub download_page: Option<DownloadPage>,
}

impl RuntimeAdvice {
    /// The advice in an instance's config. One that cannot be used is left out
    /// with a warning: it costs players a pointer, which is no reason to
    /// refuse to host.
    pub fn of(instance: &InstanceConfig) -> Self {
        fn usable<T>(key: &str, advice: Option<Result<T, String>>) -> Option<T> {
            advice?
                .inspect_err(|err| log::warn!("Ignoring this instance's {key}: {err}"))
                .ok()
        }
        Self {
            hint: usable(
                "runtimeHint",
                instance.runtime_hint.clone().map(normalize_runtime_hint),
            ),
            download_page: usable(
                "tes3mpDownloadPage",
                instance
                    .tes3mp_download_page
                    .as_deref()
                    .map(DownloadPage::parse),
            ),
        }
    }
}

#[derive(Default, Clone)]
pub struct SyncHostState {
    pub hosting_instance_id: Option<String>,
    pub hosting_data_dir: Option<PathBuf>,
    pub hosting_instance_root: Option<PathBuf>,
    /// Cached TES3MP sync password so file requests do not re-read server cfg every time.
    pub hosting_sync_password: Option<String>,
    /// Served in the manifest summary. Snapshotted at activation (the config
    /// is not readable from the request path) and refreshed by
    /// `set_hosting_runtime_advice` when the operator changes it.
    pub hosting_runtime_advice: RuntimeAdvice,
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
    runtime_advice: RuntimeAdvice,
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
        host.hosting_runtime_advice = runtime_advice;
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
        host.hosting_runtime_advice = RuntimeAdvice::default();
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
pub fn set_hosting_sync_password(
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

/// Refreshes the advertised runtime advice if `instance_id` is the instance
/// currently hosting.
///
/// The advice is snapshotted into the hosting state at activation, so an
/// operator who changes it while hosting would otherwise keep serving the
/// old one until the next activation. Returns whether the live state was
/// touched; a change to an instance that is not hosting is not an error.
pub fn set_hosting_runtime_advice(
    sync_host: &SharedSyncHost,
    instance_id: &str,
    runtime_advice: RuntimeAdvice,
) -> Result<bool, String> {
    let mut host = sync_host
        .lock()
        .map_err(|_| "Sync host lock poisoned".to_string())?;

    if host.hosting_instance_id.as_deref() != Some(instance_id) {
        return Ok(false);
    }
    host.hosting_runtime_advice = runtime_advice;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
