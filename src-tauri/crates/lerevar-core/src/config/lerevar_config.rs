use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::data::{InstanceConfig, LerevarConfig, NewConnectionConfig, NewInstanceConfig};
use crate::instance_data::{ensure_instance_data_layout, replace_private_file};
use crate::instance_setup::{
    apply_server_defaults, create_instance_data_dir, instance_tes3mp_dir, require_server_password,
    unique_instance_name, InstancePaths,
};
use crate::port_conflict;
use crate::reporter::{emit_event, EventSink};
use crate::runtime::{
    self, add_trusted_repo, remove_trusted_repo, trusted_repos, RuntimeSource, TargetPlatform,
    TrustedRepo, TrustedRuntimeRepos,
};
use crate::AppState;
use log::info;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

const CONFIG_FILE_NAME: &str = "config.json";

/// Same path as `app.path().app_data_dir()` / `config.json` (see Tauri
/// `PathResolver::app_data_dir`). After the Tauri/core split (see AGENTS.md,
/// "Architecture") this used to call `tauri::generate_context!()`
/// itself to get the app identifier; now it takes the identifier as a plain
/// parameter so core stays Tauri-free. The app-side wrapper
/// (`src-tauri/src/config/mod.rs`) resolves `context.config().identifier` via
/// `tauri::generate_context!()` and passes it in here — no duplicated
/// identifier constant on either side.
pub fn lerevar_config_file_path(identifier: &str) -> PathBuf {
    let app_data_dir = dirs::data_dir()
        .expect("Failed to resolve app data directory")
        .join(identifier);
    app_data_dir.join(CONFIG_FILE_NAME)
}

/// Non-panicking counterpart to `lerevar_config_file_path`: `None` when
/// `dirs::data_dir()` doesn't resolve (e.g. a service account with no home),
/// instead of panicking. The GUI treats a resolvable user data dir as a
/// startup invariant and keeps using the panicking form; the headless
/// `lerevar-host` daemon's config-resolution fallback (see
/// `docs/headless-hosting.md`, "The Lerevar config file") needs to handle the "doesn't resolve" case
/// gracefully, so it uses this instead.
pub fn lerevar_config_file_path_opt(identifier: &str) -> Option<PathBuf> {
    Some(dirs::data_dir()?.join(identifier).join(CONFIG_FILE_NAME))
}

/// The directory the player's Lerevar data lands in when nobody chooses one:
/// `<user data dir>/Lerevar/instances`.
///
/// The joining path in onboarding defaults to it instead of opening a picker
/// (`notes` ruling: a player should not have to answer where a program keeps
/// its files), and an "advanced" disclosure still offers the picker.
pub const DEFAULT_DATA_DIR_NAME: &str = "Lerevar";
/// The `instances` directory under [`DEFAULT_DATA_DIR_NAME`].
pub const DEFAULT_INSTANCES_DIR_NAME: &str = "instances";

/// The default Lerevar data directory under a given user data directory.
/// Pure, so a test can pin the layout without a real home directory.
pub fn default_instances_dir_under(user_data_dir: &Path) -> PathBuf {
    user_data_dir
        .join(DEFAULT_DATA_DIR_NAME)
        .join(DEFAULT_INSTANCES_DIR_NAME)
}

/// `<user data dir>/Lerevar`, for what belongs to this user and to no one instance.
pub fn lerevar_user_data_dir() -> Result<PathBuf, String> {
    let user_data_dir =
        dirs::data_dir().ok_or_else(|| "Failed to resolve the user data directory".to_string())?;
    Ok(user_data_dir.join(DEFAULT_DATA_DIR_NAME))
}

/// [`default_instances_dir_under`] applied to this user's data directory.
pub fn default_instances_dir() -> Result<PathBuf, String> {
    let user_data_dir =
        dirs::data_dir().ok_or_else(|| "Failed to resolve the user data directory".to_string())?;
    Ok(default_instances_dir_under(&user_data_dir))
}

/// The default data directory, created if it is not there yet, as a string for
/// the frontend to show and hand back on submit.
pub fn ensure_default_instances_dir() -> Result<String, String> {
    let dir = default_instances_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    Ok(dir.display().to_string())
}

/// Writes the config in one step, so that a full disk or a crash leaves the one before.
/// It holds the passwords of servers, so only its owner can read it.
pub fn save_lerevar_config_at(config_path: &Path, config: &LerevarConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    replace_private_file(config_path, json.as_bytes())
        .map_err(|e| format!("Failed to write {}: {e}", config_path.display()))
}

/// [`save_lerevar_config_at`] for the config of the app.
pub(crate) fn save_config_of(state: &AppState) -> Result<(), String> {
    save_lerevar_config_at(Path::new(&state.lerevar_config_path), &state.lerevar_config)
}

/// A config that the app could not read when it started, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UnreadableConfig {
    /// Where it is now.
    pub kept_at: String,
    pub reason: String,
}

/// The config the app starts with. One that cannot be read is kept under another name, so
/// that nothing writes over it, and the app starts as if it were new.
pub fn open_lerevar_config_at(
    config_path: &Path,
) -> Result<(LerevarConfig, Option<UnreadableConfig>), String> {
    let reason = match load_or_create_lerevar_config_at(config_path) {
        Ok(config) => {
            keep_private(config_path);
            return Ok((config, None));
        }
        Err(reason) => reason,
    };
    // One that is not there could not be made, which starting afresh does not change.
    if !config_path.is_file() {
        return Err(reason);
    }
    let kept_at = set_aside(config_path).map_err(|error| {
        format!("{reason}. The file cannot be kept under another name either: {error}")
    })?;
    log::error!(
        "The config cannot be read: {reason}. It is kept as {}, and Lerevar starts afresh",
        kept_at.display()
    );
    let config = load_or_create_lerevar_config_at(config_path)?;
    let kept_at = kept_at.display().to_string();
    Ok((config, Some(UnreadableConfig { kept_at, reason })))
}

/// Gives the file at `path` the first free name of `config.unreadable-1.json`, `-2` and so
/// on.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut free = (1..)
        .map(|number| path.with_file_name(format!("{name}.unreadable-{number}.json")))
        .filter(|path| path.symlink_metadata().is_err());
    let aside = free.next().expect("there are enough numbers");
    std::fs::rename(path, &aside)?;
    keep_private(&aside);
    Ok(aside)
}

/// A config from before it was written privately can be read by other users until it is
/// written again.
fn keep_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let private = std::fs::Permissions::from_mode(0o600);
        if let Err(error) = std::fs::set_permissions(path, private) {
            log::warn!("Other users may read {}: {error}", path.display());
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn load_or_create_lerevar_config_at(config_path: &Path) -> Result<LerevarConfig, String> {
    if !config_path.exists() {
        info!("Creating default config file at {}", config_path.display());
        if let Some(parent) = config_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let default_config = LerevarConfig {
            onboarding_complete: false,
            owned_instances: None,
            synced_instances: None,
            root_path: None,
            sync_port: 25567,
            morrowind_data_files: None,
            trusted_runtime_repos: Vec::new(),
            allow_servers_without_password: false,
            game_ports: None,
            game_server_fence: None,
            upload_limit_gib: None,
        };
        save_lerevar_config_at(config_path, &default_config)?;
        info!("Default config file created at {}", config_path.display());
        return Ok(default_config);
    }

    let contents = std::fs::read_to_string(config_path).map_err(|e| e.to_string())?;
    info!("Loading config file from {}", config_path.display());
    let mut config: LerevarConfig = serde_json::from_str(&contents).map_err(|e| e.to_string())?;
    migrate_runtime_sources(&mut config);
    Ok(config)
}

/// Fills in `InstanceConfig::runtime` for instances written before the field
/// existed. Everything such an instance recorded is a `tes3mp/tes3mp`
/// release id — the tag and asset it was installed from were never stored,
/// so they migrate as empty. Nothing is written back: the migration is
/// applied on every load, and the field only lands on disk the next time
/// something saves the config.
fn migrate_runtime_sources(config: &mut LerevarConfig) {
    let instances = config
        .owned_instances
        .iter_mut()
        .chain(config.synced_instances.iter_mut())
        .flat_map(|list| list.iter_mut());

    for instance in instances {
        if instance.runtime.is_some() {
            continue;
        }
        let Some(release_id) = instance.release_id.as_deref() else {
            continue;
        };
        instance.runtime = Some(RuntimeSource::from_legacy_release_id(release_id));
    }
}

/// Read-only counterpart to `load_or_create_lerevar_config_at`: parses an
/// existing config file and errors if it is missing, instead of writing a
/// default one. For callers that must never create config as a side effect
/// of reading it (the headless `lerevar-host` daemon — see
/// `docs/headless-hosting.md`, "The Lerevar config file"; the GUI's onboarding flow
/// is the only place auto-creation is desired).
pub fn load_lerevar_config_at(config_path: &Path) -> Result<LerevarConfig, String> {
    if !config_path.exists() {
        return Err(format!(
            "Config file not found at {}",
            config_path.display()
        ));
    }
    let contents = std::fs::read_to_string(config_path).map_err(|e| e.to_string())?;
    info!("Loading config file from {}", config_path.display());
    let mut config: LerevarConfig = serde_json::from_str(&contents).map_err(|e| e.to_string())?;
    migrate_runtime_sources(&mut config);
    Ok(config)
}

pub fn load_or_create_lerevar_config(state: &Mutex<AppState>) -> Result<LerevarConfig, String> {
    let config_path = state.lock().unwrap().lerevar_config_path.clone();
    load_or_create_lerevar_config_at(Path::new(&config_path))
}

pub async fn complete_onboarding(state: &Mutex<AppState>) -> Result<(), String> {
    let (sink, config, newly_complete) = {
        let mut state = state.lock().unwrap();
        let was_complete = state.lerevar_config.onboarding_complete;
        state.lerevar_config.onboarding_complete = true;
        save_config_of(&state)?;
        log::info!("Onboarding marked as complete in config and app state");

        state.update_sync_server();

        (
            state
                .event_sink
                .clone()
                .ok_or_else(|| "Event sink not initialized".to_string())?,
            state.lerevar_config.clone(),
            !was_complete,
        )
    };

    emit_event(&*sink, "on_config_change", &config);

    if newly_complete {
        let sink = sink.clone();
        // `tokio::spawn`, not `tauri::async_runtime::spawn` (the Tauri/core
        // split; see AGENTS.md, "Architecture"): this fn now lives in core,
        // which has no Tauri runtime to reach for. Same underlying Tokio
        // runtime either way — the app's Tauri build already runs on one, and
        // this spawn only needs to outlive the calling command, not the
        // process, so the swap is behavior-preserving.
        tokio::spawn(async move {
            if let Ok(conflicts) = port_conflict::check_startup_conflicts(&config) {
                port_conflict::emit_port_conflicts(&*sink, conflicts);
            }
        });
    }

    Ok(())
}

pub async fn set_root_path(state: &Mutex<AppState>, path: String) -> Result<(), String> {
    let mut state = state.lock().unwrap();
    state.lerevar_config.root_path = Some(path);
    save_config_of(&state)?;
    Ok(())
}

/// Generates the OpenMW scaffold from a Morrowind `Data Files`
/// directory and records the directory in `config.json`.
///
/// Both halves of what onboarding's Morrowind step means, in the order that
/// keeps the config honest: the scaffold is written first, so a path that
/// turns out not to be a Morrowind installation errors before anything is
/// stored. Both onboarding paths — hosting and joining — go through here.
pub async fn set_morrowind_data_files(
    state: &Mutex<AppState>,
    morrowind_data_files: String,
) -> Result<(), String> {
    crate::openmw_ini_importer::setup_lerevar_openmw_scaffold(Path::new(&morrowind_data_files))?;

    let mut state = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    state.lerevar_config.morrowind_data_files = Some(morrowind_data_files);
    save_config_of(&state)?;
    Ok(())
}

pub async fn set_sync_port(state: &Mutex<AppState>, port: i32) -> Result<(), String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("Sync port must be between 1 and 65535, got {port}"));
    }

    let (config_snapshot, tx, sink) = {
        let mut guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        guard.lerevar_config.sync_port = port;
        save_config_of(&guard)?;
        (
            guard.lerevar_config.clone(),
            guard.server_port_tx.clone(),
            guard.event_sink.clone(),
        )
    };

    // The supervisor takes note of the port even while it runs no server.
    if let Some(tx) = tx {
        let _ = tx.send(port);
    }

    if let Some(sink) = sink {
        emit_event(&*sink, "on_config_change", &config_snapshot);
    }

    Ok(())
}

/// Sets whether servers without a password may be created and hosted here. One
/// that is already running is left alone.
pub fn set_allow_servers_without_password(
    state: &Mutex<AppState>,
    allow: bool,
) -> Result<(), String> {
    change_config(state, |config| {
        config.allow_servers_without_password = allow;
        Ok(())
    })
    .map(|_| ())
}

/// The repositories this player trusts for TES3MP runtimes.
pub fn list_trusted_runtime_repos(state: &Mutex<AppState>) -> Result<Vec<TrustedRepo>, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    Ok(trusted_repos(&guard.lerevar_config))
}

/// Adds a repository to the player's trusted runtime sources and saves the
/// config, returning the list as it now stands.
///
/// Deliberate and player-initiated by construction: nothing else in Lerevar
/// calls this, so no host, manifest, or hint can widen the list.
pub fn trust_runtime_repo(
    state: &Mutex<AppState>,
    repo: String,
) -> Result<Vec<TrustedRepo>, String> {
    mutate_trusted_repos(state, |config| add_trusted_repo(config, &repo).map(|_| ()))
}

/// Removes a player-added repository from the trusted runtime sources.
pub fn untrust_runtime_repo(
    state: &Mutex<AppState>,
    repo: String,
) -> Result<Vec<TrustedRepo>, String> {
    mutate_trusted_repos(state, |config| remove_trusted_repo(config, &repo))
}

/// Applies a change to the trust list and returns the list as it now stands.
fn mutate_trusted_repos(
    state: &Mutex<AppState>,
    change: impl FnOnce(&mut LerevarConfig) -> Result<(), String>,
) -> Result<Vec<TrustedRepo>, String> {
    change_config(state, change).map(|config| trusted_repos(&config))
}

/// Applies a change to the config, saves it and tells the frontend.
fn change_config(
    state: &Mutex<AppState>,
    change: impl FnOnce(&mut LerevarConfig) -> Result<(), String>,
) -> Result<LerevarConfig, String> {
    let (config_snapshot, sink) = {
        let mut guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        change(&mut guard.lerevar_config)?;
        save_config_of(&guard)?;
        (guard.lerevar_config.clone(), guard.event_sink.clone())
    };

    if let Some(sink) = sink {
        emit_event(&*sink, "on_config_change", &config_snapshot);
    }

    Ok(config_snapshot)
}

fn new_instance_id() -> String {
    Uuid::new_v4().to_string()
}

fn build_instance_config(new_instance: &NewInstanceConfig) -> InstanceConfig {
    InstanceConfig {
        id: new_instance_id(),
        name: new_instance.instance_name.clone(),
        description: new_instance.instance_description.clone(),
        path: new_instance.instance_root_path.clone(),
        data_dir: new_instance.instance_data_dir.clone(),
        release_id: new_instance.runtime.legacy_release_id(),
        runtime: Some(new_instance.runtime.clone()),
        runtime_hint: None,
        remote_host: None,
        remote_sync_port: None,
        last_synced_at: None,
        tes3mp_server_port: None,
        sync_password: None,
    }
}

/// `paths` comes from `instance_setup::instance_paths`, which derives it from
/// the connection's `root_path` and name with the running platform's
/// separator — the payload carries no path of its own to copy here.
pub fn build_synced_instance_config(
    new_connection: &NewConnectionConfig,
    paths: &InstancePaths,
) -> InstanceConfig {
    InstanceConfig {
        id: new_instance_id(),
        name: new_connection.connection_name.clone(),
        description: new_connection.connection_description.clone(),
        path: paths.root.display().to_string(),
        data_dir: paths.data_dir.display().to_string(),
        release_id: new_connection.runtime.legacy_release_id(),
        runtime: Some(new_connection.runtime.clone()),
        runtime_hint: None,
        remote_host: Some(new_connection.remote_host.clone()),
        remote_sync_port: Some(new_connection.remote_sync_port),
        last_synced_at: None,
        tes3mp_server_port: None,
        sync_password: Some(new_connection.sync_password.clone()),
    }
}

/// The name to create a synced instance under when the host's own instance
/// name is the starting point: free as it stands, or numbered.
///
/// Owned instances count as taken too, not just synced ones: every instance
/// lives under the same Lerevar data directory, so a name shared with an owned
/// instance collides on exactly the same folder.
pub fn unique_synced_instance_name(config: &LerevarConfig, desired: &str) -> String {
    let taken: Vec<String> = config
        .owned_instances
        .iter()
        .chain(config.synced_instances.iter())
        .flat_map(|list| list.iter())
        .map(|instance| instance.name.clone())
        .collect();

    unique_instance_name(desired, &taken)
}

pub(crate) fn persist_owned_instance_to_config(
    state: &Mutex<AppState>,
    instance: InstanceConfig,
) -> Result<(LerevarConfig, Arc<dyn EventSink>), String> {
    let mut guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;

    match guard.lerevar_config.owned_instances {
        Some(ref mut owned_instances) => owned_instances.push(instance),
        None => guard.lerevar_config.owned_instances = Some(vec![instance]),
    }

    save_config_of(&guard)?;
    guard.update_sync_server();

    let config = guard.lerevar_config.clone();
    let sink = guard
        .event_sink
        .clone()
        .ok_or_else(|| "Event sink not initialized".to_string())?;

    Ok((config, sink))
}

pub fn persist_synced_instance_to_config(
    state: &Mutex<AppState>,
    instance: InstanceConfig,
) -> Result<(LerevarConfig, Arc<dyn EventSink>), String> {
    let mut guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;

    match guard.lerevar_config.synced_instances {
        Some(ref mut synced_instances) => synced_instances.push(instance),
        None => guard.lerevar_config.synced_instances = Some(vec![instance]),
    }

    save_config_of(&guard)?;

    let config = guard.lerevar_config.clone();
    let sink = guard
        .event_sink
        .clone()
        .ok_or_else(|| "Event sink not initialized".to_string())?;

    Ok((config, sink))
}

pub fn update_synced_instance(
    state: &Mutex<AppState>,
    instance: InstanceConfig,
) -> Result<LerevarConfig, String> {
    let mut guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;

    let synced = guard
        .lerevar_config
        .synced_instances
        .as_mut()
        .ok_or_else(|| "No synced instances configured".to_string())?;

    let entry = synced
        .iter_mut()
        .find(|i| i.id == instance.id)
        .ok_or_else(|| format!("Synced instance not found: {}", instance.id))?;
    *entry = instance;

    save_config_of(&guard)?;

    Ok(guard.lerevar_config.clone())
}

pub fn update_owned_instance(
    state: &Mutex<AppState>,
    instance: InstanceConfig,
) -> Result<LerevarConfig, String> {
    let mut guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;

    let owned = guard
        .lerevar_config
        .owned_instances
        .as_mut()
        .ok_or_else(|| "No owned instances configured".to_string())?;

    let entry = owned
        .iter_mut()
        .find(|i| i.id == instance.id)
        .ok_or_else(|| format!("Owned instance not found: {}", instance.id))?;
    *entry = instance;

    save_config_of(&guard)?;

    Ok(guard.lerevar_config.clone())
}

fn cleanup_failed_instance_root(path: &Path) {
    if path.exists() {
        if let Err(err) = std::fs::remove_dir_all(path) {
            info!(
                "Failed to clean up instance directory at {}: {err}",
                path.display()
            );
        }
    }
}

/// Creates an owned instance: instance tree, TES3MP runtime, server defaults,
/// then the config entry.
///
/// `operation_id` is the frontend's background-operation id when the create
/// was started from the app, so the runtime install's progress lands on the
/// banner the user is already looking at; `None` lets core mint one.
pub async fn add_instance(
    state: &Mutex<AppState>,
    new_instance: NewInstanceConfig,
    operation_id: Option<String>,
) -> Result<(), String> {
    let instance_root = Path::new(&new_instance.instance_root_path);
    if instance_root.exists() {
        return Err(format!(
            "Instance path already exists: {}",
            instance_root.display()
        ));
    }

    // Resolved up front rather than after the download: the runtime install
    // reports its progress through it, and the trust list decides whether the
    // download may happen at all.
    let (sink, trusted) = {
        let guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        let sink = guard
            .event_sink
            .clone()
            .ok_or_else(|| "Event sink not initialized".to_string())?;
        require_server_password(
            guard.lerevar_config.allow_servers_without_password,
            &new_instance.password,
        )?;
        (
            sink,
            TrustedRuntimeRepos::from_config(&guard.lerevar_config),
        )
    };

    // Filesystem setup first; only persist config after success.
    if let Err(err) = (async {
        std::fs::create_dir_all(instance_root).map_err(|e| e.to_string())?;
        let instance_data_dir = Path::new(&new_instance.instance_data_dir);
        create_instance_data_dir(instance_data_dir)?;
        ensure_instance_data_layout(instance_data_dir)?;

        let tes3mp_dir = instance_tes3mp_dir(instance_root);
        std::fs::create_dir_all(&tes3mp_dir).map_err(|e| e.to_string())?;

        let installed = runtime::acquire(
            &new_instance.runtime,
            &tes3mp_dir,
            TargetPlatform::current(),
            sink.clone(),
            operation_id.clone(),
            &trusted,
        )
        .await?;
        installed.require_complete()?;

        apply_server_defaults(&tes3mp_dir, &new_instance)?;

        Ok::<(), String>(())
    })
    .await
    {
        cleanup_failed_instance_root(instance_root);
        return Err(err);
    }

    let instance = build_instance_config(&new_instance);
    let (config, sink) = persist_owned_instance_to_config(state, instance)?;

    emit_event(&*sink, "on_config_added_instance", &config);
    emit_event(&*sink, "on_config_change", &config);

    info!(
        "Instance '{}' created at {}",
        new_instance.instance_name, new_instance.instance_root_path
    );

    Ok(())
}

pub async fn validate_global_openmw_config() -> Result<bool, String> {
    crate::openmw_ini_importer::validate_lerevar_openmw_scaffold()
}

/// Writes the OpenMW scaffold from a Morrowind installation the user
/// pointed at during onboarding. (Idea never built: fetch a TES3MP release and
/// run its bundled `openmw-wizard` to derive this instead of asking for a path.)
pub async fn generate_default_global_openmw_config(
    morrowind_installation_path: String,
) -> Result<(), String> {
    crate::openmw_ini_importer::setup_lerevar_openmw_scaffold(Path::new(
        &morrowind_installation_path,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RuntimeHint, DEFAULT_TES3MP_REPO};

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("lerevar-config-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// A config.json exactly as builds before `runtime` wrote it.
    const LEGACY_CONFIG: &str = r#"{
      "onboardingComplete": true,
      "ownedInstances": [
        {
          "id": "owned-1",
          "name": "Owned",
          "description": "",
          "path": "/instances/owned",
          "dataDir": "/instances/owned/data",
          "releaseId": "65767406"
        }
      ],
      "syncedInstances": [
        {
          "id": "synced-1",
          "name": "Synced",
          "description": "",
          "path": "/instances/synced",
          "dataDir": "/instances/synced/data",
          "releaseId": "65767406",
          "remoteHost": "example.invalid",
          "remoteSyncPort": 25567
        }
      ],
      "rootPath": "/instances",
      "syncPort": 25567
    }"#;

    fn legacy_source() -> RuntimeSource {
        RuntimeSource::GithubRelease {
            repo: DEFAULT_TES3MP_REPO.to_string(),
            release_id: "65767406".to_string(),
            tag: String::new(),
            asset_name: String::new(),
        }
    }

    #[test]
    fn legacy_release_id_becomes_a_runtime_source_on_load() {
        let scratch = scratch("legacy");
        let path = scratch.0.join("config.json");
        std::fs::write(&path, LEGACY_CONFIG).unwrap();

        let config = load_lerevar_config_at(&path).expect("legacy config should load");

        let owned = &config.owned_instances.as_ref().unwrap()[0];
        assert_eq!(owned.release_id.as_deref(), Some("65767406"));
        assert_eq!(owned.runtime.as_ref(), Some(&legacy_source()));

        let synced = &config.synced_instances.as_ref().unwrap()[0];
        assert_eq!(synced.runtime.as_ref(), Some(&legacy_source()));

        // The same migration on the create-if-missing path.
        let created = load_or_create_lerevar_config_at(&path).expect("load");
        assert_eq!(
            created.owned_instances.as_ref().unwrap()[0]
                .runtime
                .as_ref(),
            Some(&legacy_source())
        );
    }

    #[test]
    fn an_explicit_runtime_survives_a_load_untouched() {
        let scratch = scratch("explicit");
        let path = scratch.0.join("config.json");
        std::fs::write(
            &path,
            r#"{
              "onboardingComplete": true,
              "ownedInstances": [
                {
                  "id": "owned-1",
                  "name": "Owned",
                  "description": "",
                  "path": "/instances/owned",
                  "dataDir": "/instances/owned/data",
                  "releaseId": "1",
                  "runtime": {
                    "kind": "githubRelease",
                    "repo": "someone/tes3mp",
                    "releaseId": "999",
                    "tag": "v1.2.3",
                    "assetName": "tes3mp.Win64.zip"
                  }
                }
              ],
              "syncedInstances": null,
              "rootPath": "/instances",
              "syncPort": 25567
            }"#,
        )
        .unwrap();

        let config = load_lerevar_config_at(&path).expect("config should load");
        let owned = &config.owned_instances.as_ref().unwrap()[0];
        assert_eq!(
            owned.runtime,
            Some(RuntimeSource::GithubRelease {
                repo: "someone/tes3mp".to_string(),
                release_id: "999".to_string(),
                tag: "v1.2.3".to_string(),
                asset_name: "tes3mp.Win64.zip".to_string(),
            })
        );
    }

    /// An instance that never had a release id (host-side configs written by
    /// hand, see docs/headless-hosting.md) stays runtime-less rather than
    /// gaining an invented one.
    #[test]
    fn an_instance_with_no_release_id_gets_no_runtime() {
        let scratch = scratch("no-release-id");
        let path = scratch.0.join("config.json");
        std::fs::write(
            &path,
            r#"{
              "onboardingComplete": true,
              "ownedInstances": [
                {
                  "id": "owned-1",
                  "name": "Owned",
                  "description": "",
                  "path": "/instances/owned",
                  "dataDir": "/instances/owned/data"
                }
              ],
              "syncedInstances": null,
              "rootPath": "/instances",
              "syncPort": 25567
            }"#,
        )
        .unwrap();

        let config = load_lerevar_config_at(&path).expect("config should load");
        assert!(config.owned_instances.as_ref().unwrap()[0]
            .runtime
            .is_none());
    }

    /// A host operator's suggestion survives a load, and an instance without
    /// one comes back with `None` — the shape of every config written before
    /// the field existed.
    #[test]
    fn a_runtime_hint_round_trips_through_the_config_file() {
        let scratch = scratch("hint");
        let path = scratch.0.join("config.json");
        std::fs::write(&path, LEGACY_CONFIG).unwrap();

        let mut config = load_lerevar_config_at(&path).expect("config should load");
        assert!(
            config.owned_instances.as_ref().unwrap()[0]
                .runtime_hint
                .is_none(),
            "a config written before the field must load as no suggestion"
        );

        let hint = RuntimeHint::from_source(RuntimeSource::GithubRelease {
            repo: "owner/name".to_string(),
            release_id: "999".to_string(),
            tag: "v1.2.3".to_string(),
            asset_name: String::new(),
        });
        config.owned_instances.as_mut().unwrap()[0].runtime_hint = Some(hint.clone());
        std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();

        // Written under the camelCase name the daemon's operator docs name.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            raw.contains("\"runtimeHint\""),
            "not written as runtimeHint: {raw}"
        );

        let reloaded = load_lerevar_config_at(&path).expect("config should reload");
        assert_eq!(
            reloaded.owned_instances.as_ref().unwrap()[0].runtime_hint,
            Some(hint)
        );
        // An instance with no suggestion writes no key at all, so an older
        // build reading this file sees exactly what it saw before.
        assert!(
            !serde_json::to_string(&reloaded.synced_instances.as_ref().unwrap()[0])
                .unwrap()
                .contains("runtimeHint")
        );
    }

    /// A config this build writes keeps the legacy `releaseId` alongside the
    /// new `runtime`, so an older Lerevar still finds what it looks for.
    #[test]
    fn a_new_instance_records_both_the_runtime_and_the_legacy_release_id() {
        let new_instance = NewInstanceConfig {
            runtime: legacy_source(),
            instance_name: "Owned".to_string(),
            instance_description: String::new(),
            instance_root_path: "/instances/owned".to_string(),
            instance_data_dir: "/instances/owned/data".to_string(),
            server_host_name: "A Lerevar Server".to_string(),
            max_players: 64,
            server_port: 25565,
            password: String::new(),
            master_server_enabled: true,
        };

        let instance = build_instance_config(&new_instance);
        assert_eq!(instance.release_id.as_deref(), Some("65767406"));
        assert_eq!(instance.runtime.as_ref(), Some(&legacy_source()));

        let json = serde_json::to_value(&instance).unwrap();
        assert_eq!(json["releaseId"], "65767406");
        assert_eq!(json["runtime"]["kind"], "githubRelease");
    }

    /// The default player data directory: layout pinned against a base a test
    /// controls, since the real one depends on the machine's home directory.
    #[test]
    fn the_default_data_directory_is_lerevar_instances_under_the_user_data_dir() {
        assert_eq!(
            default_instances_dir_under(Path::new("/home/player/.local/share")),
            Path::new("/home/player/.local/share")
                .join("Lerevar")
                .join("instances")
        );
    }

    /// `morrowindDataFiles` survives a save and a load, and an older config
    /// that never had it still parses.
    #[test]
    fn the_morrowind_data_files_path_round_trips_and_is_optional() {
        let scratch = scratch("morrowind-path");
        let path = scratch.0.join("config.json");

        let mut config = LerevarConfig {
            onboarding_complete: true,
            owned_instances: None,
            synced_instances: None,
            root_path: Some("/instances".to_string()),
            sync_port: 25567,
            morrowind_data_files: Some("/games/Morrowind/Data Files".to_string()),
            trusted_runtime_repos: Vec::new(),
            allow_servers_without_password: false,
            game_ports: None,
            game_server_fence: None,
            upload_limit_gib: None,
        };
        std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();

        let loaded = load_lerevar_config_at(&path).expect("config should load");
        assert_eq!(
            loaded.morrowind_data_files.as_deref(),
            Some("/games/Morrowind/Data Files")
        );

        // Unset, the key is not written at all, so a build older than the
        // field reads a config this one wrote unchanged.
        config.morrowind_data_files = None;
        let json = serde_json::to_string_pretty(&config).unwrap();
        assert!(!json.contains("morrowindDataFiles"), "{json}");

        // And a config from such a build loads with the field absent.
        let legacy = load_lerevar_config_at(&{
            let legacy_path = scratch.0.join("legacy.json");
            std::fs::write(&legacy_path, LEGACY_CONFIG).unwrap();
            legacy_path
        })
        .expect("legacy config should load");
        assert!(legacy.morrowind_data_files.is_none());
    }

    /// The owner of a headless host writes it by hand, and may open the same
    /// config in the app.
    #[test]
    fn the_app_keeps_what_only_a_headless_host_uses() {
        let scratch = scratch("game-ports");
        let path = scratch.0.join("config.json");
        let only_a_host = r#"{"gamePorts": "25566-25570", "gameServerFence": {"tcp": true},
            "uploadLimitGib": 40,"#;
        std::fs::write(&path, LEGACY_CONFIG.replacen('{', only_a_host, 1)).unwrap();
        let state = Mutex::new(AppState {
            lerevar_config: load_lerevar_config_at(&path).unwrap(),
            lerevar_config_path: path.display().to_string(),
            event_sink: Some(Arc::new(crate::reporter::NullEventSink)),
            ..Default::default()
        });
        set_allow_servers_without_password(&state, true).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(r#""gamePorts": "25566-25570""#),
            "{written}"
        );
        assert!(written.contains("allowServersWithoutPassword"), "{written}");
        let written: LerevarConfig = serde_json::from_str(&written).unwrap();
        let fence = serde_json::json!({"tcp": true});
        assert_eq!(written.game_server_fence, Some(fence));
        assert_eq!(written.upload_limit_gib, Some(40));
        let default = serde_json::to_string(&LerevarConfig::default()).unwrap();
        assert!(!default.contains("gamePorts") && !default.contains("gameServerFence"));
        assert!(!default.contains("uploadLimitGib"));
    }

    /// The join path names an instance after the host's; two hosts using the
    /// same name must still land in two folders.
    #[test]
    fn a_synced_instance_name_is_deduplicated_against_every_instance() {
        let instance = |name: &str| InstanceConfig {
            id: name.to_string(),
            name: name.to_string(),
            description: String::new(),
            path: String::new(),
            data_dir: String::new(),
            release_id: None,
            runtime: None,
            runtime_hint: None,
            remote_host: None,
            remote_sync_port: None,
            last_synced_at: None,
            tes3mp_server_port: None,
            sync_password: None,
        };

        let config = LerevarConfig {
            onboarding_complete: true,
            owned_instances: Some(vec![instance("Vvardenfell")]),
            synced_instances: Some(vec![instance("Vvardenfell (2)")]),
            root_path: None,
            sync_port: 25567,
            morrowind_data_files: None,
            trusted_runtime_repos: Vec::new(),
            allow_servers_without_password: false,
            game_ports: None,
            game_server_fence: None,
            upload_limit_gib: None,
        };

        assert_eq!(
            unique_synced_instance_name(&config, "Vvardenfell"),
            "Vvardenfell (3)"
        );
        assert_eq!(unique_synced_instance_name(&config, "Balmora"), "Balmora");
    }

    #[test]
    fn a_config_that_cannot_be_read_is_kept_and_the_app_starts() {
        let scratch = scratch("unreadable");
        let path = scratch.0.join("config.json");
        let cut_short = [&LEGACY_CONFIG.as_bytes()[..200], b"", b"\xff\xfe"];
        for (broken, number) in cut_short.iter().zip(1..) {
            std::fs::write(&path, broken).unwrap();
            let (config, unreadable) = open_lerevar_config_at(&path).unwrap();
            assert!(!config.onboarding_complete);

            let kept_at = scratch.0.join(format!("config.unreadable-{number}.json"));
            let unreadable = unreadable.unwrap();
            assert_eq!(unreadable.kept_at, kept_at.display().to_string());
            assert!(!unreadable.reason.is_empty());
            // What the app saves from now on leaves it alone.
            save_lerevar_config_at(&path, &config).unwrap();
            assert_eq!(std::fs::read(&kept_at).unwrap(), *broken);
        }
        let (_, unreadable) = open_lerevar_config_at(&path).unwrap();
        assert_eq!(unreadable, None);
    }

    /// Each change of the app, through a file that keeps the old one by another name.
    #[test]
    fn the_config_is_replaced_and_not_overwritten() {
        let scratch = scratch("replaced");
        let path = scratch.0.join("config.json");
        std::fs::write(&path, LEGACY_CONFIG).unwrap();
        let old = scratch.0.join("old.json");
        std::fs::hard_link(&path, &old).unwrap();
        let state = Mutex::new(AppState {
            lerevar_config: load_lerevar_config_at(&path).unwrap(),
            lerevar_config_path: path.display().to_string(),
            ..Default::default()
        });
        set_allow_servers_without_password(&state, true).unwrap();

        assert_eq!(std::fs::read_to_string(&old).unwrap(), LEGACY_CONFIG);
        let written = load_lerevar_config_at(&path).unwrap();
        assert!(written.allow_servers_without_password);
    }

    #[cfg(unix)]
    #[test]
    fn only_its_owner_can_read_the_config() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = scratch("private");
        let path = scratch.0.join("config.json");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        open_lerevar_config_at(&path).unwrap();
        assert_eq!(mode(&path), 0o600);

        // As an older Lerevar left it.
        for contents in [LEGACY_CONFIG, "cut short"] {
            std::fs::write(&path, contents).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
            let (_, unreadable) = open_lerevar_config_at(&path).unwrap();
            assert_eq!(mode(&path), 0o600);
            if let Some(unreadable) = unreadable {
                assert_eq!(mode(Path::new(&unreadable.kept_at)), 0o600);
            }
        }
    }
}
