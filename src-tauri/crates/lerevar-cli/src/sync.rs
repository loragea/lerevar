//! `lerevar-cli sync` — headless client-side sync driver.
//!
//! Syncs one *synced* Lerevar instance from its host and, optionally, launches
//! the TES3MP client for it, without the desktop app. Uses only
//! `lerevar-core`'s public API, the same functions the Tauri commands
//! `sync_instance_from_remote` / `launch_instance_client` call, so what it
//! proves about sync and launch holds for the app too.
//!
//! It is a developer/rig tool that also serves a Linux user without a desktop:
//! point it at the same `config.json` the app writes and the synced instance's
//! id, and it fetches the host manifest, downloads or resumes the packages,
//! writes the instance's launch cfg and patches its
//! `tes3mp-client-default.cfg` with the host's game port and password.
//!
//! ```text
//! lerevar-cli sync --config <lerevar config.json> --instance <id or name> \
//!     [--install-runtime] [--force] [--launch] \
//!     [--onboard <Morrowind Data Files dir>]
//!
//!   --install-runtime
//!               install the instance's configured TES3MP runtime into
//!               <instance>/tes3mp/ before syncing, if that directory is not
//!               already populated. This is what the desktop's create flow
//!               does; the driver does it separately because it is handed an
//!               instance that already exists in a config.json
//!   --force     re-download every file instead of resuming from sync-state
//!   --launch    after a valid sync, launch the instance's TES3MP client and
//!               block until it exits or this process gets SIGTERM/SIGINT
//!   --onboard   first write the OpenMW scaffold (openmw.lerevar.cfg) from that
//!               Data Files dir, exactly like the app's onboarding — needed
//!               once per user before --launch can work
//! ```
//!
//! Output: one JSON object per line on stdout, `{"event": <name>, "payload":
//! <value>}`, carrying every core event exactly as the app would receive it
//! (`sync-progress`, `runtime-mismatch`, `process-output`, `process-status`,
//! ...), plus two of its own: `sync-result` (the `SyncOutcome`) and
//! `sync-error`. Diagnostics go to stderr (`RUST_LOG=debug` for more).
//!
//! A server admits only the TES3MP build it runs itself. When the installed
//! runtime is not it, core emits `runtime-mismatch` and the outcome carries it:
//! `--install-runtime` then updates the runtime from the instance's own
//! repository before continuing, where the host names a version to update to.
//! Without the flag, without such a version, or when the update turns out to be
//! another build still, a requested `--launch` is refused (exit 1) rather than
//! starting a client the server will not have.
//!
//! A host sends its mods and never Morrowind's own files. When the player's
//! copy lacks one the host's list needs, or has another edition of it, the run
//! stops with exit 1 before it downloads anything, the runtime included. Core
//! emits `game-files-problem`, and stderr carries the message the app shows.
//!
//! `--launch` gives the client its config exactly like the app: it composes
//! `openmw.lerevar.cfg` with the instance launch cfg into the instance's own
//! folder, `<instance>/profile/config/openmw`, for the client's lifetime. Official
//! TES3MP 0.8.1 on Windows cannot be told to read that one, so there it is the
//! player's `Documents/My Games/OpenMW`, which is restored afterwards. Never run
//! two at once for one instance.
//!
//! Exit codes: 0 sync ok (and, with --launch, the client exited with 0 or was
//! stopped cleanly on a signal); 1 validation failed, the player's own
//! Morrowind files are not what the host needs, or --launch was asked for while
//! the host runs a TES3MP build this instance does not have; 2 error.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lerevar_core::config::{generate_default_global_openmw_config, load_lerevar_config_at};
use lerevar_core::data::{InstanceConfig, LerevarConfig};
use lerevar_core::instance_data::{load_manifest, resolve_package_data_dir};
use lerevar_core::instance_setup::instance_tes3mp_dir;
use lerevar_core::process_manager::{launch_tes3mp_client, ProcessManager, ProcessRole};
use lerevar_core::reporter::{emit_event, EventSink};
use lerevar_core::runtime::{self, RuntimeMismatch, TargetPlatform, TrustedRuntimeRepos};
use lerevar_core::sync_client::{
    check_game_files_for_host, check_instance_runtime, instance_game_folder, player_game_folder,
    refresh_instance_host, sync_if_needed, touch_last_synced, write_synced_client_connection,
    GameFilesProblem, GameFilesProblemEvent, SyncCoordinator,
};

use crate::cli::SyncArgs;

/// How long to wait for the exit watcher's `process-status` after the client
/// is gone before giving up on its exit code.
const EXIT_STATUS_GRACE: Duration = Duration::from_secs(3);

/// Prints every core event as one JSON line on stdout and forwards the
/// client's exit (its `process-status` with `running: false`) to [`run`].
struct JsonLinesSink {
    client_exit: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Option<i32>>>>,
}

impl JsonLinesSink {
    fn new(client_exit: tokio::sync::mpsc::UnboundedSender<Option<i32>>) -> Self {
        Self {
            client_exit: Mutex::new(Some(client_exit)),
        }
    }
}

fn print_event(event: &str, payload: serde_json::Value) {
    let line = serde_json::json!({ "event": event, "payload": payload });
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

impl EventSink for JsonLinesSink {
    fn emit(&self, event: &'static str, payload: serde_json::Value) {
        if event == "process-status"
            && payload.get("role").and_then(|v| v.as_str()) == Some("client")
            && payload.get("running").and_then(|v| v.as_bool()) == Some(false)
        {
            let code = payload
                .get("exitCode")
                .and_then(|v| v.as_i64())
                .map(|v| v as i32);
            if let Ok(guard) = self.client_exit.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(code);
                }
            }
        }
        print_event(event, payload);
    }
}

fn find_synced_instance(config: &LerevarConfig, key: &str) -> Option<InstanceConfig> {
    let synced = config.synced_instances.as_deref().unwrap_or(&[]);
    synced
        .iter()
        .find(|i| i.id == key)
        .or_else(|| synced.iter().find(|i| i.name == key))
        .cloned()
}

/// Same on-disk effect as the app's `update_synced_instance` after a sync:
/// the instance entry gains `lastSyncedAt` and the manifest's game port.
fn persist_synced_instance(
    config_path: &Path,
    config: &mut LerevarConfig,
    updated: InstanceConfig,
) -> Result<(), String> {
    let synced = config
        .synced_instances
        .as_mut()
        .ok_or_else(|| "No synced instances configured".to_string())?;
    let entry = synced
        .iter_mut()
        .find(|i| i.id == updated.id)
        .ok_or_else(|| format!("Synced instance not found: {}", updated.id))?;
    *entry = updated;
    std::fs::write(
        config_path,
        serde_json::to_string_pretty(config).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("Failed to write {}: {e}", config_path.display()))
}

/// Installs the instance's configured TES3MP runtime into `<instance>/tes3mp/`
/// through `runtime::acquire` — the same call the desktop's create flow makes.
///
/// Skipped when that directory already holds a complete runtime: this driver
/// is pointed at an instance that may already be installed, and re-installing
/// over a live tree would clobber the cfgs Lerevar has patched. "Complete"
/// rather than "non-empty" is the test because the wrapper's own profile
/// directory can exist beside a runtime that was never installed.
async fn install_runtime(
    instance: &InstanceConfig,
    trusted: &TrustedRuntimeRepos,
    sink: Arc<dyn EventSink>,
) -> Result<(), String> {
    let source = instance.runtime.as_ref().ok_or_else(|| {
        format!(
            "Instance {} records no runtime source, so there is nothing to install",
            instance.id
        )
    })?;

    let tes3mp_dir = instance_tes3mp_dir(Path::new(&instance.path));
    let installed = runtime::inspect(&tes3mp_dir)
        .map(|info| info.require_complete().is_ok())
        .unwrap_or(false);
    if installed {
        log::info!(
            "TES3MP runtime already installed at {} — skipping",
            tes3mp_dir.display()
        );
        return Ok(());
    }

    let info = runtime::acquire(
        source,
        &tes3mp_dir,
        TargetPlatform::current(),
        sink,
        None,
        trusted,
    )
    .await?;
    info.require_complete()?;

    // `acquire` already put this on the event stream, but stdout here is a
    // JSON-lines feed a rig parses — a player watching the terminal reads
    // stderr. The paragraph names the packages to install, which is the one
    // thing they cannot work out from "the client exits immediately".
    if let Some(health) = &info.health {
        eprintln!("{}", health.summary());
    }
    Ok(())
}

/// The check a sync starts with, made before `--install-runtime` downloads a
/// runtime this player could not use.
async fn game_files_problem(
    instance: &InstanceConfig,
    game_folder: Option<&Path>,
) -> Result<Option<GameFilesProblem>, String> {
    let (Some(host), Some(port)) = (&instance.remote_host, instance.remote_sync_port) else {
        return Ok(None);
    };
    let folder = instance_game_folder(game_folder, &resolve_package_data_dir(instance));
    check_game_files_for_host(
        host,
        port,
        instance.sync_password.as_deref(),
        folder.as_deref(),
    )
    .await
}

/// The message is the app's own, where a button sits below it. Here a flag
/// does what that button does.
fn print_game_files_problem(problem: &GameFilesProblem) {
    eprintln!(
        "lerevar-cli sync: {}\n\nTo choose another copy of Morrowind, re-run with --onboard \
         <its Data Files folder>.",
        problem.message
    );
}

/// What this run does about a host requiring a TES3MP version the instance
/// does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MismatchAction {
    /// Report it and carry on: either nothing is being launched, or the
    /// mismatch is only a suspicion (a runtime from the user's own folder or
    /// archive, compared with a host that does not say which build it runs).
    Report,
    /// Install the required version first — what `--install-runtime` asks for.
    Update,
    /// Refuse: `--launch` was requested, and no update was authorised or none
    /// is known, so starting the client would connect a wrong build to the
    /// server.
    RefuseLaunch,
}

/// Decides [`MismatchAction`] from the flags this run was given.
///
/// Split out from [`run`] so the decision is testable without a host, a
/// network, or a TES3MP install: it is the whole of the CLI's version-lock
/// policy.
pub fn mismatch_action(
    mismatch: &RuntimeMismatch,
    install_runtime: bool,
    launch: bool,
) -> MismatchAction {
    if !mismatch.enforced {
        return MismatchAction::Report;
    }
    if install_runtime && mismatch.offers_update {
        MismatchAction::Update
    } else if launch {
        MismatchAction::RefuseLaunch
    } else {
        MismatchAction::Report
    }
}

/// The mismatch in words, with the page the host's owner links to when there is
/// one: a terminal has no button to put it behind.
pub fn mismatch_text(mismatch: &RuntimeMismatch) -> String {
    match &mismatch.download_page {
        Some(page) => format!(
            "{} The owner's page, which Lerevar has not checked: {page}",
            mismatch.message
        ),
        None => mismatch.message.clone(),
    }
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};

    let mut sigterm = signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
    let mut sigint = signal(SignalKind::interrupt()).expect("failed to install SIGINT handler");

    tokio::select! {
        _ = sigterm.recv() => log::info!("Received SIGTERM"),
        _ = sigint.recv() => log::info!("Received SIGINT"),
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    log::info!("Received Ctrl-C");
}

/// Runs the sync, returning the process exit code: 0 ok, 1 the sync ended
/// without an instance that can be played (see the module docs). Every failure is an `Err`, which the caller reports as
/// a `sync-error` line and exit 2.
pub async fn run(args: SyncArgs) -> Result<i32, String> {
    if let Some(data_files) = &args.onboard {
        generate_default_global_openmw_config(data_files.to_string_lossy().into_owned()).await?;
        log::info!("Wrote the OpenMW scaffold from {}", data_files.display());
    }

    let mut config = load_lerevar_config_at(&args.config)?;
    let trusted = TrustedRuntimeRepos::from_config(&config);
    let mut instance = find_synced_instance(&config, &args.instance)
        .ok_or_else(|| format!("Synced instance not found: {}", args.instance))?;
    let instance_id = instance.id.clone();

    let (exit_tx, mut exit_rx) = tokio::sync::mpsc::unbounded_channel::<Option<i32>>();
    let sink: Arc<dyn EventSink> = Arc::new(JsonLinesSink::new(exit_tx));
    let coordinator = Arc::new(SyncCoordinator::new());

    // The rule the app's join flow applies to a typed address: a bare host
    // that only answers over HTTPS is stored as `https://{host}` from now on.
    if refresh_instance_host(&mut instance).await? {
        persist_synced_instance(&args.config, &mut config, instance.clone())?;
    }

    let game_folder = player_game_folder();
    if args.install_runtime {
        if let Some(problem) = game_files_problem(&instance, game_folder.as_deref()).await? {
            print_game_files_problem(&problem);
            emit_event(
                &*sink,
                "game-files-problem",
                &GameFilesProblemEvent {
                    instance_id,
                    problem,
                },
            );
            return Ok(1);
        }
        install_runtime(&instance, &trusted, sink.clone()).await?;
    }

    let outcome = sync_if_needed(
        sink.clone(),
        coordinator,
        &instance,
        args.force,
        &trusted,
        game_folder.as_deref(),
    )
    .await?;
    print_event(
        "sync-result",
        serde_json::to_value(&outcome).map_err(|e| e.to_string())?,
    );
    if let Some(problem) = &outcome.game_files_problem {
        print_game_files_problem(problem);
    }
    if !outcome.validation.valid {
        return Ok(1);
    }

    let mut mismatch = outcome.runtime_mismatch;
    if let Some(found) = mismatch.take_if(|found| {
        mismatch_action(found, args.install_runtime, args.launch) == MismatchAction::Update
    }) {
        log::info!("{} Installing {}.", found.message, found.required_tag);
        let source = instance
            .runtime
            .clone()
            .ok_or_else(|| format!("Instance {instance_id} records no runtime source to update"))?;
        let updated = runtime::update_instance_runtime(
            &instance_tes3mp_dir(Path::new(&instance.path)),
            &source,
            &found.required_tag,
            &trusted,
            TargetPlatform::current(),
            sink.clone(),
            None,
        )
        .await?;
        instance.release_id = updated.legacy_release_id();
        instance.runtime = Some(updated);
        persist_synced_instance(&args.config, &mut config, instance.clone())?;
        // The tag may hold another build than the one the host runs.
        mismatch = check_instance_runtime(&*sink, &instance, &trusted).await;
    }
    if let Some(mismatch) = &mismatch {
        if mismatch_action(mismatch, false, args.launch) == MismatchAction::RefuseLaunch {
            let remedy = if mismatch.offers_update {
                " Re-run with --install-runtime to install it."
            } else {
                ""
            };
            eprintln!("lerevar-cli sync: {}{remedy}", mismatch_text(mismatch));
            return Ok(1);
        }
        log::warn!("{}", mismatch_text(mismatch));
    }

    // What `launch_instance_client` does for a remote instance once the sync
    // is valid: point the client cfg at the host and record the sync.
    let data_dir = resolve_package_data_dir(&instance);
    let manifest = load_manifest(&data_dir)?;
    write_synced_client_connection(&instance, &manifest)?;
    let mut updated = instance.clone();
    touch_last_synced(&mut updated, &manifest);
    persist_synced_instance(&args.config, &mut config, updated)?;

    if !args.launch {
        return Ok(0);
    }

    let manager = Arc::new(ProcessManager::new());
    manager.ensure_can_launch(&instance_id, ProcessRole::Client)?;
    launch_tes3mp_client(
        sink.clone(),
        manager.clone(),
        &instance_id,
        Path::new(&instance.path),
        &data_dir,
    )?;

    // The exit watcher (not `is_running`) is the authority on "the client is
    // gone": it is the path that ends the settings session and emits the
    // final process-status, so waiting on its event never races it.
    let stopped_by_signal = tokio::select! {
        _ = wait_for_shutdown_signal() => true,
        code = exit_rx.recv() => {
            return Ok(match code.flatten() {
                Some(0) => 0,
                other => {
                    log::error!("TES3MP client exited with code {other:?}");
                    2
                }
            });
        }
    };

    if stopped_by_signal {
        log::info!("Stopping the TES3MP client");
        manager.stop_blocking(Some(sink.clone()), &instance_id, ProcessRole::Client)?;
        // Drain the status the stop emitted so the log line lands before exit.
        let _ = tokio::time::timeout(EXIT_STATUS_GRACE, exit_rx.recv()).await;
    }
    Ok(0)
}

/// [`run`], with the failure convention the rig depends on: a `sync-error`
/// event line on stdout, the message on stderr, exit 2.
pub async fn run_reporting_errors(args: SyncArgs) -> i32 {
    match run(args).await {
        Ok(code) => code,
        Err(err) => {
            print_event("sync-error", serde_json::Value::String(err.clone()));
            eprintln!("lerevar-cli sync: {err}");
            2
        }
    }
}
