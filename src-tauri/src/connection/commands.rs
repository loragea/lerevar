use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, State};

use crate::config::update_synced_instance;
use crate::data::NewConnectionConfig;
use crate::instance_data::ensure_instance_data_layout;
use crate::instance_data::find_instance_by_id;
use crate::instance_data::{load_manifest, resolve_package_data_dir};
use crate::instance_setup::{
    create_instance_data_dir, ensure_instance_path_available, instance_paths, instance_tes3mp_dir,
    write_owned_client_connection, write_tes3mp_client_connection,
};
use crate::process_manager::{
    launch_tes3mp_client, launch_tes3mp_server_as_published, stop_tes3mp_process,
    GlobalProcessStatus, ProcessManager, ProcessRole,
};
use crate::reporter::{emit_event, EventSink, TauriEventSink};
use crate::sync_client::{
    check_game_files_for_host, game_host, mismatch_before_first_sync, other_joined_servers,
    player_game_folder, record_sync, refresh_instance_host, resolve_reachable_address,
    run_instance_sync, sync_if_needed, write_synced_client_connection, GameFilesProblem,
    ResolvedAddress, SyncCoordinator, SyncOutcome,
};
use crate::sync_host::commands::password_to_host;
use crate::sync_host::{host_with_game_server, SharedHostingManifestCache, SharedSyncHost};
use crate::AppState;
use lerevar_core::config::lerevar_config::{
    build_synced_instance_config, persist_synced_instance_to_config,
};
use lerevar_core::connection::runtime_switch::{switch_instance_runtime, RuntimeChoice};
use lerevar_core::runtime::{
    self, check_runtime_health, RuntimeHealth, RuntimeMismatch, RuntimeSource, TargetPlatform,
    TrustedRuntimeRepos,
};

/// The first contact the New Connection page and the join flow make: finds
/// the address the host answers on — retrying a bare host over HTTPS when
/// nothing listens on its sync port — and reads its manifest summary there.
/// The returned `host` is what the form should show and submit.
#[tauri::command]
pub async fn resolve_remote_lerevar_address(
    remote_host: String,
    remote_sync_port: u16,
    sync_password: Option<String>,
) -> Result<ResolvedAddress, String> {
    resolve_reachable_address(&remote_host, remote_sync_port, sync_password.as_deref()).await
}

/// Whether this player's own Morrowind files are the ones the host needs, for
/// the join flow to ask before it downloads anything. `None` means they are.
///
/// `remote_host` is the address `resolve_remote_lerevar_address` settled on.
#[tauri::command]
pub async fn check_game_files(
    remote_host: String,
    remote_sync_port: u16,
    sync_password: Option<String>,
) -> Result<Option<GameFilesProblem>, String> {
    check_game_files_for_host(
        &remote_host,
        remote_sync_port,
        sync_password.as_deref(),
        player_game_folder().as_deref(),
    )
    .await
}

/// The instance directory a connection with this name would get, for the
/// page to show before the user submits.
///
/// The same `instance_paths` call the create itself makes, so the preview
/// cannot drift from the path that ends up on disk.
#[tauri::command]
pub fn preview_connection_instance_path(
    root_path: String,
    connection_name: String,
) -> Result<String, String> {
    Ok(instance_paths(Path::new(&root_path), &connection_name)?
        .root
        .display()
        .to_string())
}

/// Creates a synced instance for a remote host: instance tree, TES3MP
/// runtime, client cfg pointed at the host, then the config entry.
///
/// `operation_id` is the frontend's background-operation id when the create
/// was started from the app, so the runtime install's progress lands on the
/// banner the user is already looking at; `None` lets core mint one.
#[tauri::command]
pub async fn add_synced_connection(
    state: State<'_, Mutex<AppState>>,
    mut new_connection: NewConnectionConfig,
    operation_id: Option<String>,
) -> Result<String, String> {
    let paths = instance_paths(
        Path::new(&new_connection.root_path),
        &new_connection.connection_name,
    )?;
    let instance_root = paths.root.as_path();
    ensure_instance_path_available(instance_root)?;

    // A bare host that only answered over HTTPS is stored as `https://{host}`,
    // so every later sync goes straight there.
    let resolved = resolve_reachable_address(
        &new_connection.remote_host,
        new_connection.remote_sync_port,
        Some(new_connection.sync_password.as_str()),
    )
    .await?;
    new_connection.remote_host = resolved.host;
    let summary = resolved.summary;

    // Before the runtime download, which is wasted on a player the server is
    // going to turn away. The page asks too; this is what holds.
    if let Some(problem) = check_game_files_for_host(
        &new_connection.remote_host,
        new_connection.remote_sync_port,
        Some(new_connection.sync_password.as_str()),
        player_game_folder().as_deref(),
    )
    .await?
    {
        return Err(problem.message);
    }

    // Resolved up front rather than after the download: the runtime install
    // reports its progress through it, and the trust list decides whether the
    // download is allowed at all. The check happens here as well as inside
    // `runtime::acquire` so a repository the player has not trusted is refused
    // before the instance tree is created, not after.
    let (runtime_sink, trusted) = {
        let guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        let sink = guard
            .event_sink
            .clone()
            .ok_or_else(|| "Event sink not initialized".to_string())?;
        (
            sink,
            TrustedRuntimeRepos::from_config(&guard.lerevar_config),
        )
    };
    trusted.require_trusted_source(&new_connection.runtime)?;

    if let Err(err) = (async {
        std::fs::create_dir_all(instance_root).map_err(|e| e.to_string())?;
        let instance_data_dir = paths.data_dir.as_path();
        create_instance_data_dir(instance_data_dir)?;
        ensure_instance_data_layout(instance_data_dir)?;

        let tes3mp_dir = instance_tes3mp_dir(instance_root);
        std::fs::create_dir_all(&tes3mp_dir).map_err(|e| e.to_string())?;

        let installed = runtime::acquire(
            &new_connection.runtime,
            &tes3mp_dir,
            TargetPlatform::current(),
            runtime_sink.clone(),
            operation_id.clone(),
            &trusted,
        )
        .await?;
        installed.require_complete()?;

        // The game connection is UDP straight to TES3MP: a URL host names the
        // operator's HTTPS proxy, which only the sync traffic goes through, so
        // the client cfg gets its hostname alone.
        write_tes3mp_client_connection(
            &tes3mp_dir,
            &game_host(&new_connection.remote_host)?,
            summary.tes3mp_server_port,
            &new_connection.sync_password,
        )?;

        Ok::<(), String>(())
    })
    .await
    {
        if instance_root.exists() {
            let _ = std::fs::remove_dir_all(instance_root);
        }
        return Err(err);
    }

    let mut instance = build_synced_instance_config(&new_connection, &paths);
    instance.tes3mp_server_port = Some(summary.tes3mp_server_port);
    let instance_id = instance.id.clone();
    let (config, sink) = persist_synced_instance_to_config(state.inner(), instance)?;

    emit_event(&*sink, "on_config_added_connection", &config);
    emit_event(&*sink, "on_config_change", &config);

    Ok(instance_id)
}

/// How the host's TES3MP differs from the one a player has just joined with, for the page
/// to say before the mods are downloaded. See `mismatch_before_first_sync`.
#[tauri::command]
pub async fn runtime_mismatch_before_first_sync(
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
) -> Result<Option<RuntimeMismatch>, String> {
    let (instance, trusted, _) = resolve_instance_for_sync(&state, &instance_id)?;
    Ok(mismatch_before_first_sync(&instance, &trusted).await)
}

#[tauri::command]
pub async fn sync_instance_from_remote(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    coordinator: State<'_, Arc<SyncCoordinator>>,
    instance_id: String,
) -> Result<SyncOutcome, String> {
    let (mut instance, trusted, other_servers) = resolve_instance_for_sync(&state, &instance_id)?;

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app));
    refresh_stored_host(&state, &coordinator, &*sink, &mut instance).await?;
    let outcome = run_instance_sync(
        sink.clone(),
        coordinator.inner().clone(),
        &instance,
        &trusted,
        player_game_folder().as_deref(),
        &other_servers,
    )
    .await?;

    if outcome.validation.valid {
        let manifest = load_manifest(&resolve_package_data_dir(&instance))?;
        let (_, config) = record_sync(state.inner(), &instance_id, &manifest)?;
        emit_event(&*sink, "on_config_change", &config);
    }

    Ok(outcome)
}

/// Resolves a synced instance's stored host the way the join flow resolves a
/// typed one (see `refresh_instance_host`) and saves the new address when it
/// changed, so a bare host that moved behind an HTTPS proxy keeps syncing.
async fn refresh_stored_host(
    state: &State<'_, Mutex<AppState>>,
    coordinator: &SyncCoordinator,
    sink: &dyn EventSink,
    instance: &mut crate::data::InstanceConfig,
) -> Result<(), String> {
    if refresh_instance_host(coordinator, instance).await? {
        let config = update_synced_instance(state.inner(), instance.clone())?;
        emit_event(sink, "on_config_change", &config);
    }
    Ok(())
}

/// What a sync needs from the config, read under one lock: the instance, the
/// trust list that decides where its runtime may come from, and the folders of
/// the other servers it may share files with.
fn resolve_instance_for_sync(
    state: &State<'_, Mutex<AppState>>,
    instance_id: &str,
) -> Result<
    (
        crate::data::InstanceConfig,
        TrustedRuntimeRepos,
        Vec<PathBuf>,
    ),
    String,
> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    let instance = find_instance_by_id(&guard.lerevar_config, instance_id)
        .ok_or_else(|| format!("Instance not found: {instance_id}"))?
        .clone();
    Ok((
        instance,
        TrustedRuntimeRepos::from_config(&guard.lerevar_config),
        other_joined_servers(&guard.lerevar_config, instance_id),
    ))
}

/// Installs the TES3MP version this instance's host requires, replacing the
/// one it has. See `lerevar_core::connection::runtime_switch`.
#[tauri::command]
pub async fn update_instance_runtime(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    process_manager: State<'_, Arc<ProcessManager>>,
    instance_id: String,
    required_tag: String,
    operation_id: Option<String>,
) -> Result<Option<RuntimeMismatch>, String> {
    switch_instance_runtime(
        state.inner(),
        process_manager.inner(),
        Arc::new(TauriEventSink::new(app)),
        &instance_id,
        RuntimeChoice::HostsTag(required_tag),
        TargetPlatform::current(),
        operation_id,
    )
    .await
}

/// Replaces a joined server's TES3MP with one the player chose, and keeps the
/// server's mods.
#[tauri::command]
pub async fn choose_instance_runtime(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    process_manager: State<'_, Arc<ProcessManager>>,
    instance_id: String,
    runtime: RuntimeSource,
    operation_id: Option<String>,
) -> Result<Option<RuntimeMismatch>, String> {
    switch_instance_runtime(
        state.inner(),
        process_manager.inner(),
        Arc::new(TauriEventSink::new(app)),
        &instance_id,
        RuntimeChoice::Player(runtime),
        TargetPlatform::current(),
        operation_id,
    )
    .await
}

/// Whether this instance's TES3MP can start on this machine.
///
/// It is found out anew each time, since what is missing is not part of the instance: a
/// library may have been installed since, or removed with a system update.
#[tauri::command]
pub async fn check_instance_runtime(
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
) -> Result<RuntimeHealth, String> {
    let (instance, _, _) = resolve_instance_for_sync(&state, &instance_id)?;
    let installed = instance_tes3mp_dir(Path::new(&instance.path));
    tokio::task::spawn_blocking(move || check_runtime_health(&installed, TargetPlatform::current()))
        .await
        .map_err(|error| format!("TES3MP could not be checked: {error}"))
}

#[tauri::command]
pub fn cancel_instance_sync(
    coordinator: State<'_, Arc<SyncCoordinator>>,
    instance_id: String,
) -> Result<bool, String> {
    Ok(coordinator.cancel(&instance_id))
}

/// Launches an instance's TES3MP client, syncing a synced instance first.
///
/// `allow_runtime_mismatch` is the advanced escape hatch: a synced instance
/// whose host runs another TES3MP than the installed one does not launch,
/// because the client would be turned away by a server on a different build. A player who knows better can pass it and go
/// anyway.
#[tauri::command]
pub async fn launch_instance_client(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    process_manager: State<'_, Arc<ProcessManager>>,
    coordinator: State<'_, Arc<SyncCoordinator>>,
    instance_id: String,
    allow_runtime_mismatch: Option<bool>,
) -> Result<(), String> {
    let (mut instance, trusted, other_servers) = resolve_instance_for_sync(&state, &instance_id)?;

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app));

    if instance.remote_host.is_some() {
        refresh_stored_host(&state, &coordinator, &*sink, &mut instance).await?;
        let outcome = sync_if_needed(
            sink.clone(),
            coordinator.inner().clone(),
            &instance,
            false,
            &trusted,
            player_game_folder().as_deref(),
            &other_servers,
        )
        .await?;

        if let Some(problem) = outcome.game_files_problem {
            return Err(problem.message);
        }

        if !outcome.validation.valid {
            return Err(format!(
                "Cannot launch: file validation failed ({} issue(s))",
                outcome.validation.issues.len()
            ));
        }

        if outcome.blocks_launch() && !allow_runtime_mismatch.unwrap_or(false) {
            let mismatch = outcome
                .runtime_mismatch
                .as_ref()
                .expect("blocks_launch implies a mismatch");
            return Err(mismatch.message.clone());
        }

        let manifest = load_manifest(&resolve_package_data_dir(&instance))?;
        let (synced, config) = record_sync(state.inner(), &instance_id, &manifest)?;
        instance = synced;
        write_synced_client_connection(&instance, &manifest)?;
        emit_event(&*sink, "on_config_change", &config);
    } else {
        let tes3mp_dir = instance_tes3mp_dir(Path::new(&instance.path));
        write_owned_client_connection(&tes3mp_dir)?;
    }

    process_manager
        .inner()
        .ensure_can_launch(&instance_id, ProcessRole::Client)?;

    let data_dir = resolve_package_data_dir(&instance);
    launch_tes3mp_client(
        sink,
        process_manager.inner().clone(),
        &instance_id,
        Path::new(&instance.path),
        &data_dir,
    )
}

/// Starts the game server of an instance, and hosts its last manifest if nothing is hosted.
/// `async`, since a large manifest takes a while to read.
#[tauri::command(async)]
pub fn launch_instance_server(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    sync_host: State<'_, SharedSyncHost>,
    manifest_cache: State<'_, SharedHostingManifestCache>,
    process_manager: State<'_, Arc<ProcessManager>>,
    instance_id: String,
) -> Result<(), String> {
    let instance = {
        let guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        find_instance_by_id(&guard.lerevar_config, &instance_id)
            .ok_or_else(|| format!("Instance not found: {instance_id}"))?
            .clone()
    };

    process_manager
        .inner()
        .ensure_can_launch(&instance_id, ProcessRole::Server)?;
    let password = password_to_host(&state, Path::new(&instance.path))?;

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app));
    let data_dir = resolve_package_data_dir(&instance);
    let published = load_manifest(&data_dir).ok();
    launch_tes3mp_server_as_published(
        sink.clone(),
        process_manager.inner().clone(),
        &instance_id,
        Path::new(&instance.path),
        &data_dir,
        published.as_ref(),
        None,
    )?;
    host_with_game_server(
        &sync_host,
        &manifest_cache,
        &instance_id,
        data_dir,
        PathBuf::from(&instance.path),
        published.is_some(),
        password,
        instance.runtime_hint.clone(),
        sink,
    )
}

/// Answers when a server is gone, which can take a few seconds.
#[tauri::command]
pub async fn stop_instance_process(
    app: AppHandle,
    process_manager: State<'_, Arc<ProcessManager>>,
    instance_id: String,
    role: String,
) -> Result<bool, String> {
    let role =
        ProcessRole::from_str(&role).ok_or_else(|| format!("Invalid process role: {role}"))?;
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app));
    let manager = process_manager.inner().clone();
    let stopped = tauri::async_runtime::spawn_blocking(move || {
        stop_tes3mp_process(sink, &manager, &instance_id, role)
    });
    stopped
        .await
        .map_err(|error| format!("Stopping it failed: {error}"))?
}

#[tauri::command]
pub fn is_instance_process_running(
    process_manager: State<'_, Arc<ProcessManager>>,
    instance_id: String,
    role: String,
) -> Result<bool, String> {
    let role =
        ProcessRole::from_str(&role).ok_or_else(|| format!("Invalid process role: {role}"))?;
    process_manager.is_running(&instance_id, role)
}

#[tauri::command]
pub fn get_global_process_status(
    process_manager: State<'_, Arc<ProcessManager>>,
) -> Result<GlobalProcessStatus, String> {
    process_manager.global_status()
}
