mod admin;
mod check;
mod cli;
mod config;
mod instance;
mod manifest;
mod scripts;
mod servers;
mod signal;
mod sink;
mod tls;

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use clap::Parser;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

use lerevar_core::admin::{admins_file_path, UploadLimits};
use lerevar_core::hosted_servers::parse_game_ports;
use lerevar_core::instance_data::resolve_package_data_dir;
use lerevar_core::instance_setup::{clear_beside_server_cfg, instance_tes3mp_dir};
use lerevar_core::lerevar_server::state::ServerContext;
use lerevar_core::lerevar_server::{try_bind, PlainHttp, Transport};
use lerevar_core::port_conflict::{find_listening_process, is_addr_in_use_error};
use lerevar_core::process_manager::{find_tes3mp_server_exe, Fence, ProcessManager};
use lerevar_core::reporter::EventSink;
use lerevar_core::runtime::normalize_runtime_hint;
use lerevar_core::server_scripts::sources::ScriptSources;
use lerevar_core::sync_host::{
    activate_hosting, new_shared_hosting_manifest_cache, new_shared_sync_host,
};

use cli::{Cli, Command};
use servers::{fence_settings, host_others, read_others, Host, Running, Wishes};
use sink::LogEventSink;

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    // Default `info`; `RUST_LOG` overrides. Log level is set by the
    // environment on purpose: no --verbose/-q flag to keep the CLI small and
    // the systemd unit unchanged when an operator wants more detail.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    match run(cli).await {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            log::error!("{err}");
            std::process::exit(1);
        }
    }
}

async fn run(cli: Cli) -> Result<i32, String> {
    // Management subcommands resolve the same config and instance a daemon run
    // does, then exit — they never bind a port or launch anything.
    if let Some(Command::Admin { action }) = &cli.command {
        return admin::run(&cli, action);
    }
    if let Some(Command::Scripts { action }) = &cli.command {
        return scripts::run(&cli, action);
    }

    // Half a --tls-cert/--tls-key pair is a config error, and the config
    // lives on the command line (or in LEREVAR_TLS_CERT/LEREVAR_TLS_KEY):
    // config.json is the GUI's file, shared with desktop users, so host-only
    // TLS paths do not belong in it.
    let tls = tls::TlsSettings::from_flags(cli.tls_cert.as_deref(), cli.tls_key.as_deref())?;

    let resolved = config::resolve_and_load_config(cli.config.as_deref())?;
    let instance = instance::select_owned_instance(&resolved.config, cli.instance.as_deref())?;
    let sync_port = cli.port.unwrap_or(resolved.config.sync_port);

    let instance_id = instance.id.clone();
    let instance_name = instance.name.clone();
    let instance_root = Path::new(&instance.path).to_path_buf();
    let data_dir = resolve_package_data_dir(instance);

    // Before --check, so `--scan --check` previews the scanned result.
    if cli.scan {
        manifest::scan_data_dir(&data_dir)?;
    }

    if cli.check {
        let ok = check::run_check(&resolved, instance, sync_port, tls.as_ref(), cli.sync_only);
        return Ok(if ok { 0 } else { 1 });
    }

    if let Some(ports) = &resolved.config.game_ports {
        parse_game_ports(ports)?;
    }
    let tls_files = tls
        .as_ref()
        .map(tls::TlsSettings::files)
        .unwrap_or_default();
    let fence = fence_settings(&resolved, &data_dir, tls_files.clone())?;
    let sync_password = check::server_password(&resolved, &instance_root)?;

    // A game server that does not start is tried again, but a program that is
    // not there or may not be run is a mistake in the setup. Trying on would
    // leave the unit looking healthy with nothing to play on.
    let fence = if cli.sync_only {
        Fence::default()
    } else {
        find_tes3mp_server_exe(&instance_tes3mp_dir(&instance_root))
            .map_err(|error| format!("{error} To host the mods alone, use --sync-only."))?;
        let fence = Fence::try_out(fence);
        log_fence(&fence);
        fence
    };

    // Looked at before the mods are hashed, which can take minutes: a service
    // manager starts a daemon that ended like this again every few seconds.
    drop(bind_sync_port(sync_port).await?);
    clear_beside_server_cfg(&instance_tes3mp_dir(&instance_root));

    // Rebuild the manifest before hosting, exactly like the GUI's
    // set_hosting_instance: activating hosting without this served whatever
    // manifest happened to be on disk — and 404s when nothing ever built one,
    // which on a GUI-less host is the normal case.
    let hosted = manifest::prepare(
        &instance_id,
        &instance_name,
        &instance_root,
        &data_dir,
        !cli.no_manifest_rebuild,
        "",
    )?;

    // Clients dial the game port the manifest carries (read from the
    // instance's tes3mp-server-default.cfg). config.json's copy is the GUI's
    // cache of it; when they disagree the cfg wins, so say so rather than let
    // an admin trust the wrong number.
    if let Some(configured) = instance.tes3mp_server_port {
        if configured != hosted.tes3mp_server_port {
            log::warn!(
                "config.json records TES3MP game port {configured} for this instance, but its \
                 tes3mp-server-default.cfg says {port} — clients follow the cfg ({port})",
                port = hosted.tes3mp_server_port
            );
        }
    }

    // Loaded before anything is bound or launched: a certificate the daemon
    // cannot serve is a config failure (exit 1), not a half-started host.
    let transport: Arc<dyn Transport> = match &tls {
        Some(settings) => {
            let loaded = settings.load()?;
            log::info!(
                "TLS certificate {}: {}",
                loaded.cert_path.display(),
                loaded.leaf.describe()
            );
            loaded.warn_if_expiring_soon();
            Arc::new(loaded.into_transport())
        }
        None => Arc::new(PlainHttp),
    };

    let sync_host = new_shared_sync_host();
    let manifest_cache = new_shared_hosting_manifest_cache();

    let sink: Arc<dyn EventSink> = Arc::new(LogEventSink::default());
    let process_manager = Arc::new(ProcessManager::ending_whole_groups().fenced(fence.clone()));

    // Every server of the host chooses its scripts from the same copies.
    let script_sources = Arc::new(ScriptSources::of_host(&data_dir));

    // The HTTP server's `/admin` routes need both: the sink so every
    // authenticated admin request lands in the journal, and the process
    // manager so `GET /admin/status` can say whether TES3MP is up.
    let server_ctx = ServerContext::builder(sync_host.clone(), manifest_cache.clone())
        .with_sink(sink.clone())
        .with_process_manager(process_manager.clone())
        .with_open_servers_allowed(resolved.config.allow_servers_without_password)
        .with_upload_limits(UploadLimits::with_not_applied_gib(
            resolved.config.upload_limit_gib,
        ))
        .with_admins_file(admins_file_path(&data_dir))
        .with_script_sources(script_sources.clone())
        .shared();

    // The hint is advertised, not applied: a malformed one costs players a
    // preselected runtime, which is no reason to refuse to host. `--check`
    // prints the same verdict before a run.
    let runtime_hint = match instance.runtime_hint.clone().map(normalize_runtime_hint) {
        Some(Ok(hint)) => Some(hint),
        Some(Err(err)) => {
            log::warn!("Ignoring this instance's runtimeHint: {err}");
            None
        }
        None => None,
    };

    activate_hosting(
        &sync_host,
        &manifest_cache,
        instance_id.clone(),
        data_dir.clone(),
        instance_root.clone(),
        sync_password,
        runtime_hint.clone(),
        sink.clone(),
    )?;
    log::info!(
        "Sync hosting active for instance \"{instance_name}\" ({instance_id}) on port {sync_port} \
         ({scheme})",
        scheme = if tls.is_some() { "https" } else { "http" }
    );

    // Before the game server is started: a signal that ended the process by
    // itself from here on would leave the game server behind.
    let mut shutdown = signal::ShutdownSignal::install()?;

    log::info!("LEREVAR SERVER: starting on port {sync_port}");
    let listener = bind_sync_port(sync_port).await?;
    let (running, mut faults) = Running::new();
    let wishes = Wishes {
        sync_only: cli.sync_only,
        rebuild_manifest: !cli.no_manifest_rebuild,
        first_hint: runtime_hint,
        first_root: instance_root,
        first_data_dir: data_dir,
        fence,
        script_sources,
    };
    let host = Arc::new(Host::new(resolved.clone(), wishes, running.clone()));
    let management = host.management(&instance_id, tls_files);
    let others = read_others(&resolved, &instance_id, management.as_ref().ok());
    others.log_faults();
    let registry = others.registry(server_ctx.clone());
    let registry = Arc::new(registry.with_management(management));
    let mut web_server = tokio::spawn(transport.serve(listener, registry.router()));

    if cli.sync_only {
        log::info!("--sync-only: not launching the TES3MP dedicated server");
    }
    running.add(server_ctx, cli.sync_only);
    let more = tokio::spawn(host_others(others, registry, host));

    let exit_code = until_it_ends(shutdown.received(), &mut faults, &mut web_server).await;
    running.stop().await;

    more.abort();
    web_server.abort();
    log::info!("lerevar-host exiting with code {exit_code}");
    Ok(exit_code)
}

/// Where no fence can be had, game servers run without, and their owner has to know.
fn log_fence(fence: &Fence) {
    match (fence.why_not(), fence.openings()) {
        (None, None) => log::info!("Game servers run in a fence, away from the rest of this host."),
        (None, Some(open)) => log::info!(
            "Game servers run in a fence, away from the rest of this host. Its owner has opened \
             it for: {open}."
        ),
        (Some(why), _) if fence.is_unwanted() => {
            log::info!("Game servers run without a fence. {why}")
        }
        (Some(why), _) => log::warn!(
            "Game servers run WITHOUT a fence: a server script can do on this host whatever \
             lerevar-host can. {why}"
        ),
    }
}

/// Without its sync port the daemon serves nobody, and a service that goes on
/// without it looks healthy. So a port that cannot be had ends it.
async fn bind_sync_port(port: i32) -> Result<tokio::net::TcpListener, String> {
    try_bind(port).await.map_err(|error| {
        let holder = u16::try_from(port)
            .ok()
            .filter(|_| is_addr_in_use_error(&error))
            .and_then(|port| find_listening_process(port).ok().flatten())
            .map(|(pid, name, _)| format!(" It is used by {name} (process {pid})."))
            .unwrap_or_default();
        format!("Cannot open the sync port {port}: {error}.{holder}")
    })
}

/// Waits for whatever ends the daemon, and returns its exit code: being asked to,
/// a game server that is no longer looked after, or a sync port that is no longer
/// served.
async fn until_it_ends(
    asked_to: impl Future<Output = ()>,
    faults: &mut UnboundedReceiver<String>,
    web_server: &mut JoinHandle<Result<(), String>>,
) -> i32 {
    let fault = tokio::select! {
        () = asked_to => {
            log::info!("Shutting down...");
            return 0;
        }
        Some(fault) = faults.recv() => fault,
        ended = web_server => {
            let error = match ended {
                Ok(Ok(())) => "it ended unasked".to_string(),
                Ok(Err(error)) => error,
                Err(error) => error.to_string(),
            };
            format!("The sync port is no longer served: {error}")
        }
    };
    log::error!("{fault}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;
    use std::time::Duration;

    async fn exit_code(
        asked_to: impl Future<Output = ()>,
        faults: &mut UnboundedReceiver<String>,
        web_server: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> Option<i32> {
        let mut web_server = tokio::spawn(web_server);
        let ends = until_it_ends(asked_to, faults, &mut web_server);
        // For one that would wait for ever.
        tokio::time::timeout(Duration::from_secs(30), ends)
            .await
            .ok()
    }

    /// Nobody can sync with a daemon like that, and its service would look healthy.
    #[tokio::test]
    async fn the_daemon_ends_when_its_sync_port_is_no_longer_served() {
        let (_running, mut faults) = Running::new();
        for ended in [Ok(()), Err("the listener is gone".to_string())] {
            let code = exit_code(pending(), &mut faults, async { ended }).await;
            assert_eq!(code, Some(1));
        }
        let lost = async { panic!("the web server is lost") };
        assert_eq!(exit_code(pending(), &mut faults, lost).await, Some(1));
        assert_eq!(exit_code(async {}, &mut faults, pending()).await, Some(0));
    }
}
