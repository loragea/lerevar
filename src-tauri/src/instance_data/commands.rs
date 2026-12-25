use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tauri::{AppHandle, State};

use lerevar_core::admin_client::load_order::LoadOrderEdit;

use crate::instance_data::{
    build_manifest, delete_package, edit_own_mods, find_instance_by_id,
    import_mo2_modlist_from_csv, load_load_order, load_manifest, own_mods, put_the_game_first,
    resolve_load_order, resolve_package_data_dir, save_load_order, scan_own_mods,
    validate_manifest_against_disk, write_ephemeral_openmw_cfg, BackgroundOperationPhase,
    LerevarManifest, ManifestValidationResult, Mo2ModlistImportReport, OwnMods, ProgressEmitter,
    ResolvedOpenMwConfig,
};
use crate::reporter::{EventSink, TauriEventSink};
use crate::sync_host::commands::password_to_host;
use crate::sync_host::{activate_hosting, SharedHostingManifestCache, SharedSyncHost};
use crate::AppState;

/// Held while a mod list is read, changed and written, so that a scan does not write over
/// what was changed while it ran.
#[derive(Default)]
pub struct ModListTurn(Arc<Mutex<()>>);

impl ModListTurn {
    /// Runs `task` when it is its turn, and not on the thread of the window.
    async fn take<T: Send + 'static>(
        &self,
        task: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let turn = self.0.clone();
        tauri::async_runtime::spawn_blocking(move || {
            // Whoever panicked with it left the list as it was or as it is meant to be.
            let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
            task()
        })
        .await
        .map_err(|error| format!("Task failed: {error}"))?
    }
}

fn resolve_instance(
    state: &State<'_, Mutex<AppState>>,
    instance_id: &str,
) -> Result<crate::data::InstanceConfig, String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    find_instance_by_id(&guard.lerevar_config, instance_id)
        .ok_or_else(|| format!("Instance not found: {instance_id}"))
        .cloned()
}

/// Returns `(instance_id, name, instance_root, package_data_dir)`.
fn resolve_instance_data_dir(
    state: &State<'_, Mutex<AppState>>,
    instance_id: &str,
) -> Result<(String, String, std::path::PathBuf, std::path::PathBuf), String> {
    let instance = resolve_instance(state, instance_id)?;
    Ok((
        instance.id.clone(),
        instance.name.clone(),
        Path::new(&instance.path).to_path_buf(),
        resolve_package_data_dir(&instance),
    ))
}

fn progress_emitter(
    app: AppHandle,
    instance_id: &str,
    operation_id: Option<String>,
) -> Option<ProgressEmitter> {
    operation_id.map(|id| {
        ProgressEmitter::new(
            std::sync::Arc::new(crate::reporter::TauriEventSink::new(app)),
            instance_id.to_string(),
            id,
        )
    })
}

/// What the page with an instance's mods shows, after a look at the mod folders.
#[tauri::command]
pub async fn scan_instance_data(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
    operation_id: Option<String>,
) -> Result<OwnMods, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    turn.take(move || {
        let mut progress = progress_emitter(app, &instance_id, operation_id);
        scan_own_mods(&data_dir, &mut progress)?;
        own_mods(&data_dir)
    })
    .await
}

/// The same without the look.
#[tauri::command]
pub async fn get_instance_mods(
    state: State<'_, Mutex<AppState>>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
) -> Result<OwnMods, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    turn.take(move || own_mods(&data_dir)).await
}

/// Makes one change to the mod list, and answers when it is on disk.
#[tauri::command]
pub async fn edit_instance_mods(
    state: State<'_, Mutex<AppState>>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
    edit: LoadOrderEdit,
) -> Result<OwnMods, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    turn.take(move || edit_own_mods(&data_dir, &edit)).await
}

#[tauri::command]
pub async fn import_mo2_modlist_csv(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
    csv_path: String,
    operation_id: Option<String>,
) -> Result<Mo2ModlistImportReport, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    turn.take(move || {
        let mut progress = progress_emitter(app, &instance_id, operation_id);
        let load_order = scan_own_mods(&data_dir, &mut progress)?;
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::ParsingCsv,
                "Parsing MO2 modlist CSV",
                0,
                1,
                None,
                true,
            );
        }
        let contents = std::fs::read_to_string(&csv_path)
            .map_err(|error| format!("Failed to read {}: {error}", csv_path))?;
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::ApplyingLoadOrder,
                "Applying MO2 priorities and plugin order",
                0,
                1,
                None,
                true,
            );
        }
        let (mut load_order, report) = import_mo2_modlist_from_csv(&load_order, &contents)?;
        put_the_game_first(&mut load_order);
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::SavingLoadOrder,
                "Saving load-order.json",
                0,
                1,
                None,
                true,
            );
        }
        save_load_order(&data_dir, &load_order)?;
        Ok(report)
    })
    .await
}

#[tauri::command]
pub async fn delete_instance_package(
    state: State<'_, Mutex<AppState>>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
    entry_id: String,
) -> Result<OwnMods, String> {
    let (_, _, instance_root, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    turn.take(move || {
        delete_package(&instance_root, &data_dir, &entry_id)?;
        own_mods(&data_dir)
    })
    .await
}

#[tauri::command]
pub fn resolve_instance_openmw(
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
) -> Result<ResolvedOpenMwConfig, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    let load_order = load_load_order(&data_dir)?;
    resolve_load_order(&data_dir, &load_order)
}

#[tauri::command]
pub async fn write_instance_launch_cfg(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
    operation_id: Option<String>,
) -> Result<String, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    let progress_instance_id = instance_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut progress = progress_emitter(app, &progress_instance_id, operation_id);
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::LoadingLoadOrder,
                "Loading load-order.json",
                0,
                1,
                None,
                true,
            );
        }
        let load_order = load_load_order(&data_dir)?;
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::ResolvingLoadOrder,
                "Resolving load order and plugin paths",
                0,
                1,
                None,
                true,
            );
        }
        let resolved = resolve_load_order(&data_dir, &load_order)?;
        if let Some(emitter) = progress.as_mut() {
            emitter.emit(
                BackgroundOperationPhase::WritingLaunchCfg,
                "Writing lerevar-launch.cfg",
                0,
                1,
                None,
                true,
            );
        }
        let settings = crate::instance_settings::load_instance_settings(&data_dir)?;
        write_ephemeral_openmw_cfg(&data_dir, &resolved, &settings.openmw_cfg_overrides)
    })
    .await
    .map_err(|error| format!("Launch cfg task failed: {error}"))?
}

#[tauri::command]
pub fn build_instance_manifest(
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
) -> Result<LerevarManifest, String> {
    let (id, name, instance_root, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    let load_order = load_load_order(&data_dir)?;
    let mut no_progress = None;
    build_manifest(
        &id,
        &name,
        &instance_root,
        &data_dir,
        &load_order,
        &mut no_progress,
    )
}

#[tauri::command]
pub fn validate_instance_manifest(
    state: State<'_, Mutex<AppState>>,
    instance_id: String,
) -> Result<ManifestValidationResult, String> {
    let (_, _, _, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    let manifest = load_manifest(&data_dir)?;
    Ok(validate_manifest_against_disk(&data_dir, &manifest))
}

/// Publishes the mod list as it is on disk, and hosts it.
#[tauri::command]
pub async fn set_hosting_instance(
    app: AppHandle,
    state: State<'_, Mutex<AppState>>,
    sync_host: State<'_, SharedSyncHost>,
    manifest_cache: State<'_, SharedHostingManifestCache>,
    turn: State<'_, ModListTurn>,
    instance_id: String,
    operation_id: Option<String>,
) -> Result<LerevarManifest, String> {
    let (id, name, instance_root, data_dir) = resolve_instance_data_dir(&state, &instance_id)?;
    let data_dir_for_host = data_dir.clone();
    let instance_root_for_host = instance_root.clone();
    // Before the rebuild, which can take minutes.
    password_to_host(&state, &instance_root)?;
    let progress_instance_id = instance_id.clone();
    let app_for_host = app.clone();
    let manifest = turn
        .take(move || {
            let mut progress = progress_emitter(app, &progress_instance_id, operation_id);
            build_manifest(
                &id,
                &name,
                &instance_root,
                &data_dir,
                &load_load_order(&data_dir)?,
                &mut progress,
            )
        })
        .await?;

    let sync_password = password_to_host(&state, &instance_root_for_host)?;

    // Re-read rather than captured before the rebuild: the operator may have
    // changed the suggestion while the manifest was being built.
    let runtime_hint = resolve_instance(&state, &instance_id)?.runtime_hint;

    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app_for_host));
    activate_hosting(
        sync_host.inner(),
        manifest_cache.inner(),
        instance_id,
        data_dir_for_host,
        instance_root_for_host,
        sync_password,
        runtime_hint,
        sink,
    )?;
    Ok(manifest)
}
