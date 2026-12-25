//! The servers of this daemon: the first, which the config names, and those that
//! `servers.json` lists beside it.
//!
//! The first is made ready in `main`, and its faults end the daemon. The others
//! are made ready here, one after the other while the first is played on, and a
//! fault of one is its own: its address says that it could not be started, and the
//! log says why.
//!
//! Before the first is served only the list is read. A server's folder may be on a
//! disk that does not answer, and that holds up those after it and not the first.
//!
//! What co-admins do to the servers while the daemon runs is in
//! `lerevar_core::hosted_servers`, which has a server made ready, started and
//! forgotten here ([`Host`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use lerevar_core::admin::{admins_file_path, UploadLimits};
use lerevar_core::game_server::{keep_running, stop_all_for_good};
use lerevar_core::hosted_servers::{
    parse_game_ports, read_server_list, server_list_path, sort_out, Claim, Fate, FirstServer,
    HostedServers, ListedServer, Management, NoLock, NotHosted, Runner, Taken,
};
use lerevar_core::instance_data::{load_load_order, load_order_path};
use lerevar_core::instance_setup::{clear_beside_server_cfg, instance_tes3mp_dir};
use lerevar_core::lerevar_server::state::{log_label, ServerContext};
use lerevar_core::process_manager::{
    find_tes3mp_server_exe, parse_game_server_fence, Fence, FenceSettings, ProcessManager,
};
use lerevar_core::runtime::{server_build, RuntimeHint};
use lerevar_core::server_scripts::sources::ScriptSources;
use lerevar_core::sync_host::{
    activate_hosting, deactivate_hosting, new_shared_hosting_manifest_cache, new_shared_sync_host,
};
use tokio::sync::mpsc;

use crate::check::server_password;
use crate::config::ResolvedConfig;
use crate::manifest;
use crate::sink::LogEventSink;

/// What this host has beside its first server.
pub enum Others {
    /// No `servers.json`, as on every host that never had a second server.
    NoList,
    Unreadable(String),
    /// Another daemon has the list and hosts what is on it.
    ByAnother(String),
    Listed {
        path: PathBuf,
        servers: Vec<ListedServer>,
    },
}

impl Others {
    /// Reads the list and looks at none of the servers in it.
    pub fn read(resolved: &ResolvedConfig, first_id: &str) -> Self {
        let root_path = resolved.config.root_path.as_deref();
        let Some(root_path) = root_path.filter(|path| !path.is_empty()).map(Path::new) else {
            return Self::NoList;
        };
        let path = server_list_path(root_path);
        match read_server_list(&path) {
            Ok(None) => Self::NoList,
            Ok(Some(records)) => Self::Listed {
                path,
                servers: sort_out(records, root_path, first_id),
            },
            Err(error) => Self::Unreadable(error),
        }
    }

    /// Says in the log what is wrong with the list.
    pub fn log_faults(&self) {
        match self {
            Self::NoList => {}
            Self::Unreadable(error) => log::error!(
                "{error}. Only the first server runs, until the file is repaired and the daemon \
                 is started again."
            ),
            Self::ByAnother(why) => log::error!("{why} This daemon runs its first server alone."),
            Self::Listed { servers, .. } => {
                for ListedServer { name, fate, .. } in servers {
                    match fate {
                        Fate::Refused(why) => log_not_started(name, why),
                        Fate::NameTaken => log::warn!("{}", repeated(name)),
                        Fate::ToHost | Fate::Removed => {}
                    }
                }
            }
        }
    }

    /// What is answered below the address of `first`, before any other server is
    /// ready.
    pub fn registry(&self, first: Arc<ServerContext>) -> HostedServers {
        let servers = match self {
            Self::NoList => return HostedServers::new(first),
            Self::Unreadable(_) => {
                return HostedServers::without_the_others(first, NotHosted::ListUnreadable)
            }
            Self::ByAnother(_) => {
                return HostedServers::without_the_others(first, NotHosted::ByAnother)
            }
            Self::Listed { servers, .. } => servers,
        };
        let having_an_address = || {
            servers
                .iter()
                .filter(|server| !matches!(server.fate, Fate::Removed | Fate::NameTaken))
        };
        let names = having_an_address().map(|server| server.name.clone());
        let registry = HostedServers::with_others(first, names);
        for server in having_an_address() {
            if let Fate::Refused(why) = &server.fate {
                registry.give_up(&server.name, why);
            }
        }
        registry
    }
}

/// What there is to say about an entry whose name an earlier one has.
pub fn repeated(name: &str) -> String {
    format!(
        "\"{name}\" is on the list of servers more than once. Its first entry counts, and this one \
         is left out."
    )
}

fn log_not_started(name: &str, why: &str) {
    log::error!(
        "{}This server could not be started, and turns its players away until that is repaired and \
         the daemon is started again: {why}",
        log_label(name)
    );
}

/// What hosting another server needs and can be seen without hashing its mods.
/// Returns its game port and its password. `take` gives it what it claims.
pub fn look_over(
    resolved: &ResolvedConfig,
    server: &ListedServer,
    take: impl FnOnce(Claim) -> Result<u16, String>,
    sync_only: bool,
) -> Result<(u16, String), String> {
    let game_port = take(Claim::of(server)?)?;
    let password = server_password(resolved, &server.root)?;
    if !sync_only {
        find_tes3mp_server_exe(&instance_tes3mp_dir(&server.root))?;
    }
    let load_order = load_order_path(&server.data_dir());
    if !load_order.exists() {
        return Err(format!(
            "There is no load order at {}. Copy the one of another server, or write \
             {{\"version\": 1, \"entries\": []}} there and have a co-admin add the mods.",
            load_order.display()
        ));
    }
    load_load_order(&server.data_dir()).map_err(|error| {
        format!(
            "Its load order at {} cannot be used: {error}",
            load_order.display()
        )
    })?;
    Ok((game_port, password))
}

/// What the daemon was asked for that holds for every server.
pub struct Wishes {
    pub sync_only: bool,
    pub rebuild_manifest: bool,
    /// What the first server's players are told about their TES3MP.
    pub first_hint: Option<RuntimeHint>,
    pub first_root: PathBuf,
    pub first_data_dir: PathBuf,
    /// Tried out once, and round every game server.
    pub fence: Fence,
    /// The repositories that co-admins choose scripts from, for every server.
    pub script_sources: Arc<ScriptSources>,
}

/// What lies on this host that is not for any server to have. `others_files` are of the
/// host too, and known to the command line alone.
fn kept_by_the_host(
    resolved: &ResolvedConfig,
    first_data_dir: &Path,
    others_files: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let config = &resolved.config;
    let mut kept = others_files;
    kept.push(resolved.path.clone());
    kept.extend(std::env::current_exe().ok());
    kept.extend(config.morrowind_data_files.iter().map(PathBuf::from));
    let load_order = load_load_order(first_data_dir).ok();
    let base_game = load_order.and_then(|load_order| load_order.base_game_data);
    kept.extend(base_game.map(PathBuf::from));
    for instance in [&config.owned_instances, &config.synced_instances]
        .into_iter()
        .flatten()
        .flatten()
    {
        kept.extend([PathBuf::from(&instance.path), (&instance.data_dir).into()]);
    }
    kept
}

/// What the config says of the fence round the game servers. `None` when its owner wants
/// none.
pub fn fence_settings(
    resolved: &ResolvedConfig,
    first_data_dir: &Path,
    others_files: Vec<PathBuf>,
) -> Result<Option<FenceSettings>, String> {
    let mut kept = kept_by_the_host(resolved, first_data_dir, others_files);
    let root_path = resolved.config.root_path.iter();
    kept.extend(root_path.filter(|path| !path.is_empty()).map(PathBuf::from));
    parse_game_server_fence(resolved.config.game_server_fence.as_ref(), &kept)
}

/// The servers that are hosted, and the loop that keeps each game server running.
pub struct Running {
    state: Mutex<State>,
    /// Where a loop says why it ended.
    faults: mpsc::UnboundedSender<String>,
}

#[derive(Default)]
struct State {
    /// From then on no server is added, so that none is left behind.
    stopping: bool,
    hosted: Vec<Arc<ServerContext>>,
}

impl Running {
    /// And where the faults of the loops arrive. A game server that dies or does
    /// not start is none.
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<String>) {
        let (faults, arriving) = mpsc::unbounded_channel();
        let running = Self {
            state: Mutex::default(),
            faults,
        };
        (Arc::new(running), arriving)
    }

    /// Takes in a server that players can sync with, and starts its game server
    /// unless there is to be none. `false` when the daemon is ending.
    pub fn add(&self, ctx: Arc<ServerContext>, sync_only: bool) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.stopping {
            return false;
        }
        if !sync_only {
            ctx.game_server.mark_supervising();
            let watching = tokio::spawn(keep_running(ctx.clone()));
            let faults = self.faults.clone();
            let watched = ctx.clone();
            tokio::spawn(async move {
                let error = match watching.await {
                    // A co-admin removed it.
                    _ if watched.is_gone() => return,
                    Ok(Ok(())) => "it ended unasked".to_string(),
                    Ok(Err(error)) => error,
                    Err(error) => error.to_string(),
                };
                let label = &watched.log_label;
                let fault = format!("{label}Can no longer look after the TES3MP server: {error}");
                // Nobody listens any more once the daemon is ending.
                let _ = faults.send(fault);
            });
        }
        state.hosted.push(ctx);
        true
    }

    fn is_ending(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.stopping
    }

    /// The server `name` has been removed, and there is nothing left to stop.
    fn forget(&self, name: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.hosted.retain(|ctx| ctx.name.as_deref() != Some(name));
    }

    /// Stops every game server for good and hosts nothing any more. A server that
    /// is still being made ready is not started behind this.
    pub async fn stop(&self) {
        let hosted = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.stopping = true;
            state.hosted.clone()
        };
        let supervised = hosted.iter().filter(|ctx| ctx.game_server.is_supervising());
        let supervised: Vec<_> = supervised.cloned().collect();
        let stopping = supervised.clone();
        match tokio::task::spawn_blocking(move || stop_all_for_good(&stopping)).await {
            Ok(outcomes) => {
                for (ctx, outcome) in supervised.iter().zip(outcomes) {
                    let label = &ctx.log_label;
                    match outcome {
                        Ok(true) => log::info!("{label}TES3MP dedicated server stopped"),
                        Ok(false) => {
                            log::info!("{label}TES3MP dedicated server was not running at shutdown")
                        }
                        Err(error) => {
                            log::error!("{label}Failed to stop TES3MP dedicated server: {error}")
                        }
                    }
                }
            }
            Err(error) => log::error!("Failed to stop TES3MP dedicated server: {error}"),
        }
        for ctx in hosted {
            let ended = deactivate_hosting(&ctx.sync_host, &ctx.manifest_cache, ctx.sink.clone());
            if let Err(error) = ended {
                log::error!("{}Failed to deactivate hosting: {error}", ctx.log_label);
            }
        }
    }
}

/// How this daemon hosts a server beside the first, whether that was on the list at
/// the start or a co-admin asks for it later.
pub struct Host {
    resolved: ResolvedConfig,
    wishes: Wishes,
    running: Arc<Running>,
    /// Filled when the first of them is looked at.
    taken: Mutex<Option<Taken>>,
}

impl Host {
    pub fn new(resolved: ResolvedConfig, wishes: Wishes, running: Arc<Running>) -> Self {
        Self {
            resolved,
            wishes,
            running,
            taken: Mutex::default(),
        }
    }

    fn with_taken<T>(&self, change: impl FnOnce(&mut Taken) -> T) -> T {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        change(taken.get_or_insert_with(|| {
            Taken::by_the_first(&self.wishes.first_root, &self.wishes.first_data_dir)
        }))
    }

    /// What it takes for co-admins to change which servers there are, or why they
    /// cannot. `others_files` are of the host and of no server.
    pub fn management(
        self: &Arc<Self>,
        first_id: &str,
        others_files: Vec<PathBuf>,
    ) -> Result<Management, String> {
        if !cfg!(target_os = "linux") {
            return Err("Only a host on Linux can have servers made or removed.".to_string());
        }
        let config = &self.resolved.config;
        let root_path = config.root_path.as_deref().filter(|path| !path.is_empty());
        let root_path = root_path.ok_or(
            "This host has no folder for more servers. Its owner names one in config.json, as in \
             \"rootPath\": \"/srv/lerevar\", and starts the host again.",
        )?;
        let game_ports = config.game_ports.as_deref();
        let game_ports = game_ports.map(parse_game_ports).transpose()?;

        let kept = kept_by_the_host(&self.resolved, &self.wishes.first_data_dir, others_files);
        Ok(Management::new(
            root_path.into(),
            FirstServer {
                id: first_id.to_string(),
                root: self.wishes.first_root.clone(),
                data_dir: self.wishes.first_data_dir.clone(),
            },
            game_ports,
            kept,
            self.clone(),
        ))
    }
}

/// Reads which servers there are beside the first. The list of a host that has one is
/// this daemon's from then on, or else another's.
pub fn read_others(
    resolved: &ResolvedConfig,
    first_id: &str,
    management: Option<&Management>,
) -> Others {
    // Not on a host without a list, so that nothing is written there.
    let in_use = management.filter(|management| management.is_in_use());
    // Before it is read, since another daemon may be ending and still write it.
    match in_use.map_or(Ok(()), Management::lock_list) {
        Ok(()) => {}
        Err(NoLock::Another(why)) => return Others::ByAnother(why),
        Err(NoLock::Impossible(why)) => log::warn!(
            "{why}. Co-admins cannot change which servers there are. See that no other lerevar-host \
             runs with this rootPath: two would write the same worlds."
        ),
    }
    Others::read(resolved, first_id)
}

/// Makes the listed servers ready, one after the other, since each has the disk
/// and all processors busy with its mods. The log says which one it is at, so that
/// an owner sees which one the rest are waiting for.
pub async fn host_others(others: Others, registry: Arc<HostedServers>, host: Arc<Host>) {
    let Others::Listed { path, mut servers } = others else {
        return;
    };
    servers.retain(|server| server.fate == Fate::ToHost);
    if servers.is_empty() {
        return;
    }
    let names: Vec<_> = servers.iter().map(|server| server.name.as_str()).collect();
    log::info!(
        "Making the servers in {} ready, one after the other: {}",
        path.display(),
        names.join(", ")
    );
    for server in servers {
        let name = server.name.clone();
        let host = host.clone();
        let running = host.running.clone();
        let sync_only = host.wishes.sync_only;
        let servers = registry.clone();
        let made = tokio::task::spawn_blocking(move || {
            servers.finish_renaming(&server);
            host.make_ready(&server, false)
        });
        match made.await.unwrap_or_else(|error| Err(error.to_string())) {
            Ok(ctx) => {
                if !running.add(ctx.clone(), sync_only) {
                    return;
                }
                registry.host(&name, ctx);
            }
            Err(error) => {
                registry.give_up(&name, &error);
                log_not_started(&name, &error);
            }
        }
    }
}

impl Runner for Host {
    /// Everything short of answering for it and starting its game server.
    fn make_ready(
        &self,
        server: &ListedServer,
        just_made: bool,
    ) -> Result<Arc<ServerContext>, String> {
        let (resolved, wishes) = (&self.resolved, &self.wishes);
        let label = log_label(&server.name);
        log::info!("{label}Making this server ready");
        let data_dir = server.data_dir();
        let take = |claim| self.with_taken(|taken| taken.add(claim));
        let (_, password) = look_over(resolved, server, take, wishes.sync_only)?;
        clear_beside_server_cfg(&instance_tes3mp_dir(&server.root));
        manifest::prepare(
            &server.id,
            &server.display_name,
            &server.root,
            &data_dir,
            wishes.rebuild_manifest && !just_made,
            &label,
        )?;

        // What is advertised is where to get the build that the first server runs.
        let build = server_build(&instance_tes3mp_dir(&server.root));
        let same_build =
            build.is_some() && build == server_build(&instance_tes3mp_dir(&wishes.first_root));
        let runtime_hint = wishes.first_hint.clone().filter(|_| same_build);

        let sink = Arc::new(LogEventSink {
            label: label.clone(),
        });
        let process_manager = ProcessManager::ending_whole_groups().fenced(wishes.fence.clone());
        let ctx =
            ServerContext::builder(new_shared_sync_host(), new_shared_hosting_manifest_cache())
                .with_name(&server.name)
                .with_display_name(&server.display_name, server.listed_in())
                .with_sink(sink.clone())
                .with_process_manager(Arc::new(process_manager))
                .with_open_servers_allowed(resolved.config.allow_servers_without_password)
                .with_upload_limits(UploadLimits::with_not_applied_gib(
                    resolved.config.upload_limit_gib,
                ))
                // The co-admins of the first server are those of the whole host.
                .with_admins_file(admins_file_path(&wishes.first_data_dir))
                .with_approved_scripts(wishes.script_sources.clone())
                .shared();
        activate_hosting(
            &ctx.sync_host,
            &ctx.manifest_cache,
            server.id.clone(),
            data_dir,
            server.root.clone(),
            password,
            runtime_hint,
            sink,
        )?;
        log::info!(
            "{label}Sync hosting active for \"{}\" ({}) at /{}",
            server.display_name,
            server.id,
            server.name
        );
        Ok(ctx)
    }

    fn start(&self, ctx: Arc<ServerContext>) -> bool {
        self.running.add(ctx, self.wishes.sync_only)
    }

    fn forget(&self, name: &str) {
        self.running.forget(name);
        self.with_taken(|taken| taken.release(name));
    }

    fn is_ending(&self) -> bool {
        self.running.is_ending()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str) -> Arc<ServerContext> {
        ServerContext::builder(new_shared_sync_host(), new_shared_hosting_manifest_cache())
            .with_name(name)
            .shared()
    }

    /// Its mods were still being hashed when the daemon was asked to end.
    #[tokio::test]
    async fn no_server_is_started_behind_the_stop() {
        let (running, _faults) = Running::new();
        assert!(running.add(server("friday"), true));
        running.stop().await;
        let late = server("late");
        assert!(!running.add(late.clone(), false));
        assert!(!late.game_server.is_supervising());
    }

    /// Its loop ends then, and that is no fault of the daemon's.
    #[tokio::test]
    async fn a_server_that_was_removed_is_no_fault() {
        let (running, mut faults) = Running::new();
        let removed = server("friday");
        removed
            .gone
            .store(true, std::sync::atomic::Ordering::SeqCst);
        running.add(removed, false);
        running.add(server("sunday"), false);
        // Nothing is hosted in either, so the second is one.
        let fault = faults.recv().await.unwrap();
        assert!(fault.starts_with("[sunday]"), "{fault}");
    }

    /// Nothing is hosted in this one, so there is nothing to look after.
    #[tokio::test]
    async fn a_fault_in_watching_any_server_is_reported() {
        let (running, mut faults) = Running::new();
        assert!(running.add(server("friday"), false));
        let fault = faults.recv().await.unwrap();
        assert!(
            fault.starts_with("[friday] Can no longer look after"),
            "{fault}"
        );
    }
}
