//! Giving a server the player has joined another TES3MP, and keeping its mods.
//!
//! A host may move to another build at any time, and TES3MP turns away every
//! player whose build is not the same. Only the instance's `tes3mp/` folder is
//! replaced: the mods in `data/` and the settings in `profile/` stay.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::config::lerevar_config::update_synced_instance;
use crate::data::InstanceConfig;
use crate::instance_data::{find_instance_by_id, load_manifest, resolve_package_data_dir};
use crate::instance_setup::instance_tes3mp_dir;
use crate::process_manager::{ProcessManager, ProcessRole};
use crate::reporter::{emit_event, EventSink};
use crate::runtime::{
    find_required_release, stage_runtime, RuntimeMismatch, RuntimeSource, TargetPlatform,
    TrustedRuntimeRepos,
};
use crate::sync_client::{check_instance_runtime, write_synced_client_connection};
use crate::AppState;

/// Which TES3MP the instance gets.
pub enum RuntimeChoice {
    /// The release with this tag, from the repository the instance's present
    /// one came from. The host names the tag and never the repository.
    HostsTag(String),
    /// One the player chose.
    Player(RuntimeSource),
}

/// Replaces the instance's TES3MP and answers with what still stands between it
/// and its host: a tag, or a file the player chose, may hold another build than
/// the one the host runs.
///
/// Whatever goes wrong before the swap leaves the present TES3MP in place.
pub async fn switch_instance_runtime(
    state: &Mutex<AppState>,
    process_manager: &ProcessManager,
    sink: Arc<dyn EventSink>,
    instance_id: &str,
    choice: RuntimeChoice,
    platform: TargetPlatform,
    operation_id: Option<String>,
) -> Result<Option<RuntimeMismatch>, String> {
    let (instance, trusted) = joined_instance(state, instance_id)?;
    refuse_while_playing(process_manager, instance_id)?;

    let source = match choice {
        RuntimeChoice::Player(source) => source,
        RuntimeChoice::HostsTag(tag) => {
            find_required_release(instance.runtime.as_ref(), &tag, &trusted).await?
        }
    };
    let tes3mp_dir = instance_tes3mp_dir(Path::new(&instance.path));
    let staged = stage_runtime(
        &tes3mp_dir,
        &source,
        &trusted,
        platform,
        sink.clone(),
        operation_id,
    )
    .await?;
    // A download takes minutes. The player may have started the game since, or
    // removed the server, or changed its name or address, which saving what was
    // read at the start would undo.
    refuse_while_playing(process_manager, instance_id)?;
    let (mut instance, trusted) = joined_instance(state, instance_id)?;
    staged.replace(&tes3mp_dir)?;

    instance.release_id = source.legacy_release_id();
    instance.runtime = Some(source);
    let config = update_synced_instance(state, instance.clone())?;
    emit_event(&*sink, "on_config_change", &config);

    // The new install brings its own `tes3mp-client-default.cfg`, so the host's
    // address and password have to be written into it again.
    if let Ok(manifest) = load_manifest(&resolve_package_data_dir(&instance)) {
        write_synced_client_connection(&instance, &manifest)?;
    }
    Ok(check_instance_runtime(&*sink, &instance, &trusted).await)
}

fn joined_instance(
    state: &Mutex<AppState>,
    instance_id: &str,
) -> Result<(InstanceConfig, TrustedRuntimeRepos), String> {
    let guard = state
        .lock()
        .map_err(|_| "App state lock poisoned".to_string())?;
    let instance = find_instance_by_id(&guard.lerevar_config, instance_id)
        .ok_or_else(|| format!("Instance not found: {instance_id}"))?;
    if instance.remote_host.is_none() {
        return Err(
            "This is a server you host. Its TES3MP folder holds the world and the characters, so \
             Lerevar does not replace it."
                .to_string(),
        );
    }
    Ok((
        instance.clone(),
        TrustedRuntimeRepos::from_config(&guard.lerevar_config),
    ))
}

fn refuse_while_playing(process_manager: &ProcessManager, instance_id: &str) -> Result<(), String> {
    if process_manager.is_running(instance_id, ProcessRole::Client)? {
        return Err("Close the game first, then choose its TES3MP again.".to_string());
    }
    Ok(())
}
