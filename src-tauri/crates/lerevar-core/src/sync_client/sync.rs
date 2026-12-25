use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;

use crate::config::lerevar_config::update_synced_instance;
use crate::data::{InstanceConfig, LerevarConfig};
use crate::instance_data::{
    find_instance_by_id, load_load_order, load_manifest, manifest_path, manifests_differ,
    resolve_package_data_dir, resolve_synced_load_order, validate_manifest_against_disk,
    write_instance_launch_cfg, LerevarManifest, ManifestValidationResult, ResolvedOpenMwConfig,
};
use crate::instance_setup::instance_tes3mp_dir;
use crate::reporter::{emit_event, EventSink};
use crate::runtime::{
    client_build, runtime_mismatch, Builds, RuntimeMismatch, TrustedRuntimeRepos,
};
use crate::sync_paths::refuse_lerevars_own_folders;
use crate::AppState;

use super::apply::apply_manifest_to_load_order;
use super::coordinator::SyncCoordinator;
use super::download::{
    download_manifest_files, persist_manifest, unless_cancelled, DownloadOutcome, CANCELLED,
};
use super::fetch::{fetch_full_manifest, fetch_manifest_summary};
use super::game_files::{check_instance_game_files, instance_game_folder, GameFilesProblemEvent};
use super::metadata::{apply_manifest_metadata, write_synced_client_connection};
use super::progress::emit_sync_progress;
use super::shared_files::take_from_other_servers;
use super::sync_state::{instance_sync_status, load_sync_state, sync_is_complete};
use super::types::{InstanceSyncStatus, SyncOutcome, SyncPhase, SyncProgressEvent};

pub async fn run_instance_sync(
    sink: Arc<dyn EventSink>,
    coordinator: Arc<SyncCoordinator>,
    instance: &InstanceConfig,
    trusted: &TrustedRuntimeRepos,
    game_folder: Option<&Path>,
    other_servers: &[PathBuf],
) -> Result<SyncOutcome, String> {
    sync_if_needed(
        sink,
        coordinator,
        instance,
        false,
        trusted,
        game_folder,
        other_servers,
    )
    .await
}

/// When `force` is true, re-downloads every file. Otherwise resumes using sync-state checksums.
///
/// `trusted` is the player's trusted-repository list, which the version-lock
/// check reads: a player needs the TES3MP build the host runs, so every sync
/// compares the host's against the instance's installed runtime and reports the
/// difference — as a `runtime-mismatch` event and in the returned
/// [`SyncOutcome`] — without ever downloading anything on the host's say-so.
///
/// `game_folder` is where the player keeps Morrowind (`player_game_folder`).
/// When the files in it are not the ones the host's list needs, the sync stops
/// before it downloads anything and says so, as a `game-files-problem` event
/// and in the outcome.
///
/// `other_servers` are the data folders to take files from that they already
/// have (`other_joined_servers`). `force` takes none and downloads everything.
pub async fn sync_if_needed(
    sink: Arc<dyn EventSink>,
    coordinator: Arc<SyncCoordinator>,
    instance: &InstanceConfig,
    force: bool,
    trusted: &TrustedRuntimeRepos,
    game_folder: Option<&Path>,
    other_servers: &[PathBuf],
) -> Result<SyncOutcome, String> {
    let host = instance
        .remote_host
        .as_deref()
        .ok_or_else(|| "Instance has no remote host configured".to_string())?;
    let port = instance
        .remote_sync_port
        .ok_or_else(|| "Instance has no remote sync port configured".to_string())?;
    let sync_password = instance.sync_password.as_deref();

    let instance_id = instance.id.clone();
    let data_dir = resolve_package_data_dir(instance);
    let cancel = coordinator.begin(&instance_id)?;

    let result = sync_if_needed_inner(
        sink.clone(),
        instance,
        &instance_id,
        host,
        port,
        sync_password,
        &data_dir,
        cancel.clone(),
        force,
        trusted,
        instance_game_folder(game_folder, &data_dir).as_deref(),
        other_servers,
    )
    .await;

    coordinator.finish(&cancel);
    result.map_err(|stop| match stop {
        Stop::Told(error) => error,
        Stop::For(error) => {
            let (phase, message) = match error.as_str() {
                CANCELLED => (SyncPhase::Cancelled, SYNC_PAUSED),
                error => (SyncPhase::Failed, error),
            };
            emit_sync_progress(&*sink, &instance.id, phase, message, 0, 0, 0, 0, None);
            error
        }
    })
}

const SYNC_PAUSED: &str = "Sync paused — run Sync again to resume";

/// Why a sync ended early. Every sync ends with an event, or the app shows it as running.
enum Stop {
    For(String),
    /// The event is out already.
    Told(String),
}

impl From<String> for Stop {
    fn from(error: String) -> Self {
        Stop::For(error)
    }
}

/// Lets `work` read many or large files, and stops waiting for it when the sync is
/// cancelled. It then goes on by itself, so it must be work that harms no later sync.
async fn reading_unless_cancelled<T: Send + 'static>(
    cancel: &AtomicBool,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    unless_cancelled(cancel, tokio::task::spawn_blocking(work))
        .await?
        .map_err(|e| format!("Reading the files failed: {e}"))
}

async fn sync_if_needed_inner(
    sink: Arc<dyn EventSink>,
    instance: &InstanceConfig,
    instance_id: &str,
    host: &str,
    port: u16,
    sync_password: Option<&str>,
    data_dir: &Path,
    cancel: Arc<AtomicBool>,
    force: bool,
    trusted: &TrustedRuntimeRepos,
    game_folder: Option<&Path>,
    other_servers: &[PathBuf],
) -> Result<SyncOutcome, Stop> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string().into());
    }

    emit_sync_progress(
        &*sink,
        instance_id,
        SyncPhase::CheckingUpdates,
        "Checking host manifest for updates",
        0,
        1,
        0,
        0,
        None,
    );

    // The version lock, before anything is downloaded: the summary is where
    // the host states which TES3MP build it runs and wants its players on.
    let check = check_instance_runtime(&*sink, instance, trusted);
    let mismatch = unless_cancelled(&cancel, check).await?;

    let fetch = fetch_full_manifest(host, port, sync_password);
    let remote = unless_cancelled(&cancel, fetch).await??;
    refuse_lerevars_own_folders(&remote, data_dir)?;

    // At every sync, even one with nothing to download: the host's list and
    // the player's own files may both have changed since the last.
    let (manifest, folder, dir) = (
        remote.clone(),
        game_folder.map(Path::to_path_buf),
        data_dir.to_path_buf(),
    );
    let check = move || check_instance_game_files(&manifest, folder.as_deref(), &dir);
    if let Some(problem) = reading_unless_cancelled(&cancel, check).await?? {
        log::warn!("{}", problem.message);
        emit_event(
            &*sink,
            "game-files-problem",
            &GameFilesProblemEvent {
                instance_id: instance_id.to_string(),
                problem: problem.clone(),
            },
        );
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::Failed,
            "Nothing was downloaded: a game file is missing or does not match",
            0,
            0,
            0,
            0,
            None,
        );
        return Ok(SyncOutcome {
            validation: ManifestValidationResult {
                valid: false,
                issues: Vec::new(),
            },
            runtime_mismatch: mismatch,
            game_files_problem: Some(problem),
        });
    }

    // Read the local manifest once and pass it around: the deltas below, the
    // already-up-to-date early return, and `finalize_after_sync` all want the
    // same bytes, and it can be large.
    let local_manifest = if manifest_path(data_dir).exists() {
        Some(load_manifest(data_dir)?)
    } else {
        None
    };

    let needs_download = match (force, local_manifest.as_ref()) {
        (true, _) => true,
        (false, None) => true,
        (false, Some(local)) => {
            if manifests_differ(local, &remote) {
                true
            } else {
                let state = load_sync_state(data_dir, &remote)?;
                !sync_is_complete(&state, &remote)
            }
        }
    };

    if let (false, Some(local)) = (needs_download, local_manifest.as_ref()) {
        // `needs_download == false` implies a local manifest exists (see the
        // match above), so this arm is the only reachable "nothing to do" path.
        // Nothing was transferred and nothing needed to be: the terminal event
        // reports this sync's transfer, not the size of the manifest.
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::Complete,
            "Already up to date",
            0,
            0,
            0,
            0,
            None,
        );
        finalize_after_sync(instance, data_dir, local, game_folder)?;
        return Ok(SyncOutcome {
            validation: ManifestValidationResult {
                valid: true,
                issues: Vec::new(),
            },
            runtime_mismatch: mismatch,
            game_files_problem: None,
        });
    }

    if !force {
        if let Ok(status) = instance_sync_status(data_dir, &remote) {
            if status.can_resume {
                emit_sync_progress(
                    &*sink,
                    instance_id,
                    SyncPhase::CheckingUpdates,
                    format!(
                        "Resuming previous sync ({}% complete)",
                        status.percent_complete
                    ),
                    status.bytes_verified,
                    status.bytes_total.max(1),
                    status.files_verified as u64,
                    status.files_total as u64,
                    None,
                );
            }
        }
    }

    emit_sync_progress(
        &*sink,
        instance_id,
        SyncPhase::FetchingManifest,
        "Fetching manifest from host",
        0,
        1,
        0,
        0,
        None,
    );

    persist_manifest(data_dir, &remote)?;

    if !force && !other_servers.is_empty() {
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::VerifyingExisting,
            "Looking for files your other servers have",
            0,
            remote.total_download_bytes.max(1),
            0,
            0,
            None,
        );
        let (others, data_dir, manifest, cancel) = (
            other_servers.to_vec(),
            data_dir.to_path_buf(),
            remote.clone(),
            cancel.clone(),
        );
        let taken = tokio::task::spawn_blocking(move || {
            take_from_other_servers(&others, &data_dir, &manifest, &cancel)
        })
        .await
        .map_err(|e| format!("Looking through the other servers failed: {e}"))??;
        log::info!("{taken} files are shared with other servers");
    }

    let download_result = download_manifest_files(
        sink.clone(),
        instance_id,
        host,
        port,
        sync_password,
        data_dir,
        &remote,
        force,
        cancel.clone(),
    )
    .await?;

    let bytes_transferred = match download_result {
        DownloadOutcome::Complete {
            bytes_done,
            bytes_transferred,
        } => {
            emit_sync_progress(
                &*sink,
                instance_id,
                SyncPhase::ApplyingLoadOrder,
                "Removing deleted mods and files",
                bytes_done,
                remote.total_download_bytes.max(1),
                0,
                0,
                None,
            );
            bytes_transferred
        }
        DownloadOutcome::Cancelled {
            bytes_done,
            bytes_total,
        } => {
            let status =
                instance_sync_status(data_dir, &remote).unwrap_or_else(|_| InstanceSyncStatus {
                    has_manifest: true,
                    can_resume: true,
                    is_complete: false,
                    bytes_verified: bytes_done,
                    bytes_total,
                    files_verified: 0,
                    files_total: 0,
                    percent_complete: if bytes_total > 0 {
                        ((bytes_done * 100) / bytes_total).min(100) as u8
                    } else {
                        0
                    },
                });
            let percent = ((bytes_done.min(bytes_total) * 100) / bytes_total.max(1)) as u8;
            emit_event(
                &*sink,
                "sync-progress",
                &SyncProgressEvent {
                    instance_id: instance_id.to_string(),
                    phase: SyncPhase::Cancelled,
                    message: format!("Sync paused at {percent}% — run Sync again to resume"),
                    bytes_done,
                    bytes_total,
                    files_done: status.files_verified as u64,
                    files_total: status.files_total as u64,
                    overall_percent: percent,
                    current_file: None,
                },
            );
            return Err(Stop::Told(CANCELLED.to_string()));
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string().into());
    }

    crate::instance_data::prune_local_against_manifest(data_dir, &remote)?;

    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string().into());
    }

    let post_download_state = load_sync_state(data_dir, &remote)?;
    let validation = if sync_is_complete(&post_download_state, &remote) {
        ManifestValidationResult {
            valid: true,
            issues: Vec::new(),
        }
    } else {
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::Validating,
            "Verifying downloaded files",
            0,
            1,
            0,
            0,
            None,
        );
        let (manifest, dir) = (remote.clone(), data_dir.to_path_buf());
        let validate = move || validate_manifest_against_disk(&dir, &manifest);
        reading_unless_cancelled(&cancel, validate).await?
    };

    if !validation.valid {
        let message = format!("Validation failed ({} issues)", validation.issues.len());
        emit_sync_progress(
            &*sink,
            instance_id,
            SyncPhase::Failed,
            message,
            0,
            1,
            0,
            0,
            None,
        );
        return Ok(SyncOutcome {
            validation,
            runtime_mismatch: mismatch,
            game_files_problem: None,
        });
    }

    finalize_after_sync(instance, data_dir, &remote, game_folder)?;
    // The terminal event answers "what did this sync move?", so it reports the
    // bytes transferred rather than the manifest total — a run that downloaded
    // one 362-byte file reports 362/362, not the whole modlist's size. A
    // `Complete` download outcome moved every byte it planned to, so the
    // transferred count is both the done and the total here.
    emit_sync_progress(
        &*sink,
        instance_id,
        SyncPhase::Complete,
        "Sync complete",
        bytes_transferred,
        bytes_transferred,
        0,
        0,
        None,
    );
    Ok(SyncOutcome {
        validation,
        runtime_mismatch: mismatch,
        game_files_problem: None,
    })
}

/// Compares the TES3MP the host runs and asks for against the one this
/// instance has installed, emitting `runtime-mismatch` when they differ. Every
/// sync does this, and so does whoever has just installed another runtime: the
/// tag the host asked for may hold another build than the one it runs.
///
/// A host that cannot be asked (its summary endpoint failed while the
/// manifest still loads) pins nothing: the sync goes ahead and reports no
/// requirement, rather than refusing to run because a check could not be made.
pub async fn check_instance_runtime(
    sink: &dyn EventSink,
    instance: &InstanceConfig,
    trusted: &TrustedRuntimeRepos,
) -> Option<RuntimeMismatch> {
    let mismatch = ask_for_mismatch(instance, trusted).await?;
    log::warn!("{}", mismatch.message);
    emit_event(sink, "runtime-mismatch", &mismatch);
    Some(mismatch)
}

/// What a player who has just joined is told before the server's mods, which can be
/// gigabytes, are downloaded: that its TES3MP would turn theirs away. It keeps nobody from
/// downloading them. Where one of the builds is not known there is nothing to tell yet, and
/// nor is there once the mods are here, since every sync and every launch looks at this too.
pub async fn mismatch_before_first_sync(
    instance: &InstanceConfig,
    trusted: &TrustedRuntimeRepos,
) -> Option<RuntimeMismatch> {
    if instance.last_synced_at.is_some() {
        return None;
    }
    let mismatch = ask_for_mismatch(instance, trusted).await?;
    mismatch.enforced.then_some(mismatch)
}

async fn ask_for_mismatch(
    instance: &InstanceConfig,
    trusted: &TrustedRuntimeRepos,
) -> Option<RuntimeMismatch> {
    let host = instance.remote_host.as_deref()?;
    let port = instance.remote_sync_port?;
    let summary = match fetch_manifest_summary(host, port, instance.sync_password.as_deref()).await
    {
        Ok(summary) => summary,
        Err(err) => {
            log::warn!("Could not read {host}'s runtime requirement: {err}");
            return None;
        }
    };

    let builds = Builds {
        host: summary.tes3mp_build,
        installed: client_build(&instance_tes3mp_dir(Path::new(&instance.path))),
        download_page: summary.tes3mp_download_page,
    };
    runtime_mismatch(
        &instance.id,
        summary.runtime_hint.as_ref().map(|hint| &hint.source),
        instance.runtime.as_ref(),
        &builds,
        trusted,
    )
}

fn finalize_after_sync(
    instance: &InstanceConfig,
    data_dir: &Path,
    manifest: &LerevarManifest,
    game_folder: Option<&Path>,
) -> Result<(), String> {
    apply_manifest_to_load_order(data_dir, manifest, game_folder)?;
    let load_order = load_load_order(data_dir)?;
    let resolved: ResolvedOpenMwConfig =
        resolve_synced_load_order(data_dir, &load_order, manifest)?;
    write_instance_launch_cfg(
        data_dir,
        &resolved,
        &manifest.instance_settings.openmw_cfg_overrides,
    )?;
    write_synced_client_connection(instance, manifest)?;
    crate::instance_settings::persist_settings_from_manifest(
        data_dir,
        &manifest.instance_settings,
    )?;
    Ok(())
}

/// Puts a finished sync on record and returns the instance as it is now.
///
/// It is read again for that. A sync can take an hour, and saving what was read
/// before it would undo what the player has changed since, such as its TES3MP.
pub fn record_sync(
    state: &Mutex<AppState>,
    instance_id: &str,
    manifest: &LerevarManifest,
) -> Result<(InstanceConfig, LerevarConfig), String> {
    let mut instance = {
        let guard = state
            .lock()
            .map_err(|_| "App state lock poisoned".to_string())?;
        find_instance_by_id(&guard.lerevar_config, instance_id)
            .ok_or_else(|| format!("Instance not found: {instance_id}"))?
            .clone()
    };
    touch_last_synced(&mut instance, manifest);
    let config = update_synced_instance(state, instance.clone())?;
    Ok((instance, config))
}

pub fn touch_last_synced(instance: &mut InstanceConfig, manifest: &LerevarManifest) {
    instance.last_synced_at = Some(Utc::now().to_rfc3339());
    apply_manifest_metadata(instance, manifest);
}
