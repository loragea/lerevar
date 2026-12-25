//! The TES3MP dedicated server that a headless host keeps running.
//!
//! A game server that dies is started again, after a short pause and then at
//! longer ones for as long as it takes, while the host goes on serving mods and
//! its co-admins. [`keep_running`] does that for one server, the one of its
//! [`ServerContext`]; a host with several runs one loop for each.
//!
//! **There is one way to start it,** `start`, for the first start, the one after
//! a death and the one a co-admin asks for ([`restart`]). It reads the server's
//! cfg anew, so a change by its owner or a co-admin is in force from then on, for
//! the game and for the sync port alike, and a server whose
//! password was taken out of it does not come up open. The plugins it requires
//! are those of the manifest that players are served, whatever is on disk by
//! then, or a mod updated since would lock every player out.
//!
//! **Starting and stopping are done under one lock,** and whoever gets it looks
//! again. A server found not running with the lock in hand has died: a restart
//! holds it from the stop to the launch. The lock is not
//! [`ServerContext::admin_write_lock`], which is held for as long as mods are
//! being hashed. Whoever needs both takes that one first.
//!
//! **A server runs only while it is wanted.** [`stop_for_good`] takes that back
//! before it waits for the lock, so that nothing is started again behind it.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::admin::AdminGameServerDown;
use crate::instance_data::load_manifest;
use crate::instance_setup::{
    instance_tes3mp_dir, read_tes3mp_server_settings, require_server_password, Tes3mpServerSettings,
};
use crate::lerevar_server::state::ServerContext;
use crate::process_manager::{
    launch_tes3mp_server, launch_tes3mp_server_requiring, ChosenScripts, ProcessManager,
    ProcessRole,
};
use crate::server_scripts::problem::{keep_problem, GameOutput};
use crate::server_scripts::sets::{Sets, StartWith};
use crate::server_scripts::Recipe;
use crate::sync_host::{set_hosting_password_and_name, SyncHostState};

/// How long the loop waits for what.
#[derive(Debug, Clone, Copy)]
pub struct Pauses {
    /// Between two looks at whether the server still runs.
    pub look: Duration,
    /// Between a death and the first start after it.
    pub first: Duration,
    /// Between a start that failed and the next one. A server that stops again
    /// within this time of its launch has not come up either.
    pub again: Duration,
    /// How long a start waits for the game port. A server that was just killed
    /// may hold it for a moment longer.
    pub port: Duration,
}

impl Default for Pauses {
    fn default() -> Self {
        Self {
            look: Duration::from_secs(1),
            first: Duration::from_secs(5),
            again: Duration::from_secs(30),
            port: Duration::from_secs(5),
        }
    }
}

/// What a host knows about its game server beyond the process itself.
#[derive(Debug, Default)]
pub struct GameServer {
    pauses: Pauses,
    /// False on the desktop app and on a `--sync-only` daemon, where nobody
    /// asked for a game server and `POST /admin/restart` must not start one.
    supervising: AtomicBool,
    should_run: AtomicBool,
    starting_or_stopping: Mutex<()>,
    /// While a start copies the world, which can take long.
    is_preparing: AtomicBool,
    /// How many times it was launched.
    launches: AtomicU64,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// When the process was launched whose end nobody has noticed yet.
    launched: Option<Instant>,
    /// What the cfg said when it was launched the last time.
    started_with: Option<Tes3mpServerSettings>,
    scripts: StartedWithScripts,
    /// Since the server went down, until it has stayed up again.
    down: Option<Down>,
}

/// The server scripts that the game was launched with the last time.
#[derive(Default)]
struct StartedWithScripts {
    /// The number of the set, 0 for none.
    set: u32,
    recipes: Vec<Recipe>,
    /// `None` for a set without scripts.
    output: Option<Arc<GameOutput>>,
}

impl std::fmt::Debug for StartedWithScripts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The output is that of the game, and has its password.
        write!(f, "StartedWithScripts({})", self.set)
    }
}

#[derive(Debug)]
struct Down {
    since: DateTime<Utc>,
    last_start_error: Option<String>,
    next_try: Instant,
}

impl GameServer {
    pub fn with_pauses(pauses: Pauses) -> Self {
        Self {
            pauses,
            ..Self::default()
        }
    }

    /// Declares that this host has a game server and wants it to run. Comes
    /// before the first start, so that a co-admin can restart one that has
    /// never come up.
    pub fn mark_supervising(&self) {
        self.should_run.store(true, Ordering::SeqCst);
        self.supervising.store(true, Ordering::SeqCst);
    }

    /// Whether `POST /admin/restart` has a game server to restart at all.
    pub fn is_supervising(&self) -> bool {
        self.supervising.load(Ordering::SeqCst)
    }

    /// Nobody starts or stops the server while this is held. It can take as long to get as
    /// a server takes to end and the next one to find its port free.
    pub(crate) fn hold(&self) -> MutexGuard<'_, ()> {
        // It guards no data that a panic could have left half done.
        self.starting_or_stopping
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Since when the server is down and why it could not be started, for one
    /// that is not running.
    pub fn down(&self) -> Option<AdminGameServerDown> {
        self.state().down.as_ref().map(|down| AdminGameServerDown {
            since: down.since.to_rfc3339(),
            last_start_error: down.last_start_error.clone(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn should_run(&self) -> bool {
        self.should_run.load(Ordering::SeqCst)
    }

    /// Whether a start of the game is taking longer than one does, because the world is copied
    /// before other scripts run in it. Whoever keeps others from something does not wait.
    pub(crate) fn is_preparing(&self) -> bool {
        self.is_preparing.load(Ordering::SeqCst)
    }

    fn still_wanted(&self) -> Result<(), StartError> {
        if self.should_run() {
            Ok(())
        } else {
            Err(StartError::ShuttingDown)
        }
    }

    fn note_launch(&self) {
        self.launches.fetch_add(1, Ordering::SeqCst);
        self.state().launched = Some(Instant::now());
    }

    fn note_death(&self, label: &str, how: &str) {
        let first = self.pauses.first;
        self.state().down = Some(Down {
            since: Utc::now(),
            last_start_error: None,
            next_try: Instant::now() + first,
        });
        log::error!(
            "{label}The TES3MP server stopped on its own{how}. Starting it again in {first:?}; players can \
             sync meanwhile"
        );
    }

    fn note_failed_start(&self, label: &str, error: String) {
        let mut state = self.state();
        let (since, pause) = match &state.down {
            Some(down) => (down.since, self.pauses.again),
            None => (Utc::now(), self.pauses.first),
        };
        log::error!("{label}The TES3MP server did not start, next try in {pause:?}: {error}");
        state.down = Some(Down {
            since,
            last_start_error: Some(error),
            next_try: Instant::now() + pause,
        });
    }
}

/// Why the game server was not started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The owner's settings forbid it. A server that was running still is.
    Refused(String),
    /// The host is being stopped.
    ShuttingDown,
    Failed(String),
}

impl From<String> for StartError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

/// What a restart did, as `POST /admin/restart` reports it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartOutcome {
    /// Always true on the success path; the field exists so the body reads as
    /// an answer rather than as bare metadata.
    pub restarted: bool,
    /// The new child's pid, or `None` if the process manager cannot say. On
    /// Linux this is the pid of TES3MP's wrapper script, which is also the
    /// process group the daemon kills if it has to.
    pub pid: Option<u32>,
    /// RFC 3339 instant the new child was launched.
    pub started_at: Option<String>,
    /// Whether a server was actually running to stop. `false` means the
    /// restart started one that was already gone, which is worth seeing.
    pub was_running: bool,
}

/// The hosted instance and the process manager that runs its game server.
struct Supervised {
    manager: Arc<ProcessManager>,
    id: String,
    root: PathBuf,
    data_dir: PathBuf,
}

impl Supervised {
    fn of(ctx: &ServerContext) -> Result<Self, String> {
        let host = ctx.sync_host.lock();
        Self::hosted(ctx, &*host.map_err(|_| "Sync host lock poisoned")?)
    }

    fn hosted(ctx: &ServerContext, host: &SyncHostState) -> Result<Self, String> {
        let manager = ctx
            .process_manager
            .clone()
            .ok_or("This host does not supervise a TES3MP server")?;
        let missing = || "No instance is being hosted".to_string();
        Ok(Self {
            manager,
            id: host.hosting_instance_id.clone().ok_or_else(missing)?,
            root: host.hosting_instance_root.clone().ok_or_else(missing)?,
            data_dir: host.hosting_data_dir.clone().ok_or_else(missing)?,
        })
    }

    fn is_running(&self) -> Result<bool, String> {
        self.manager.is_running(&self.id, ProcessRole::Server)
    }
}

/// Whether the game server of `ctx` runs, or `None` where nobody can tell.
pub fn is_running(ctx: &ServerContext) -> Option<bool> {
    Supervised::of(ctx).ok()?.is_running().ok()
}

/// What the cfg said when the game server that runs now was started, and `None` when
/// none runs.
pub(crate) fn started_with(ctx: &ServerContext) -> Option<Tes3mpServerSettings> {
    let settings = ctx.game_server.state().started_with.clone();
    settings.filter(|_| is_running(ctx) == Some(true))
}

/// The number of the set of server scripts that the game which runs now was started with, and
/// `None` when none runs.
pub(crate) fn started_with_scripts(ctx: &ServerContext) -> Option<u32> {
    let set = ctx.game_server.state().scripts.set;
    (is_running(ctx) == Some(true)).then_some(set)
}

/// For whoever is to write the server's cfg: [`GameServer::hold`], once a game that was
/// just launched has read the cfg that the sync port goes by. TES3MP does that before
/// it opens its game port. One that has not within the time that a start waits for the
/// port has read it long ago, or never will.
///
/// Blocking, for as long as a start takes.
pub(crate) fn hold_to_write_cfg(ctx: &ServerContext) -> MutexGuard<'_, ()> {
    let server = &ctx.game_server;
    let held = server.hold();
    while let Some(started_with) = started_with(ctx) {
        let launched = server.state().launched;
        let is_new = launched.is_some_and(|at| at.elapsed() < server.pauses.port);
        let is_ending = server.still_wanted().is_err();
        if !is_new || is_ending || game_port_is_taken(&started_with) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    held
}

/// Waits until the game server has been launched once, or could not be, or its world is being
/// copied. Blocking, for a few seconds at most: that is how long a start waits for the game
/// port.
pub fn wait_for_first_start(ctx: &ServerContext) {
    let server = &ctx.game_server;
    let tried = || server.launches.load(Ordering::SeqCst) > 0 || server.state().down.is_some();
    while server.is_supervising() && server.should_run() && !tried() && !server.is_preparing() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Starts the game server of `ctx` and starts it again whenever it is down,
/// until [`stop_for_good`]. Call [`GameServer::mark_supervising`] first.
///
/// An error is one of the host itself, after which it could no longer tell
/// whether its game server runs. Why a server does not start is none: that is
/// in the log and in [`GameServer::down`].
pub async fn keep_running(ctx: Arc<ServerContext>) -> Result<(), String> {
    loop {
        let looking = Arc::clone(&ctx);
        let go_on = tokio::task::spawn_blocking(move || look(&looking))
            .await
            .map_err(|error| format!("Watching the TES3MP server failed: {error}"))??;
        if !go_on {
            return Ok(());
        }
        tokio::time::sleep(ctx.game_server.pauses.look).await;
    }
}

/// One look at the game server, which starts it when that is due. Returns
/// whether to look again.
fn look(ctx: &ServerContext) -> Result<bool, String> {
    let server = &ctx.game_server;
    if !server.should_run() {
        return Ok(false);
    }
    let supervised = Supervised::of(ctx)?;
    if supervised.is_running()? {
        let mut state = server.state();
        let stays_up = state
            .launched
            .is_some_and(|launched| launched.elapsed() >= server.pauses.again);
        if stays_up && state.down.take().is_some() {
            log::info!("{}The TES3MP server stays up again", ctx.log_label);
        }
        return Ok(true);
    }

    let held = server.hold();
    if !server.should_run() {
        return Ok(false);
    }
    if supervised.is_running()? {
        return Ok(true);
    }

    let ended = server.state().launched.take();
    if let Some(launched) = ended {
        keep_the_problem(ctx, &supervised.data_dir);
        let how = supervised
            .manager
            .last_exit(&supervised.id, ProcessRole::Server)
            .map(|status| format!(" ({status})"))
            .unwrap_or_default();
        let ran = launched.elapsed();
        if ran >= server.pauses.again {
            server.note_death(&ctx.log_label, &how);
        } else {
            let error = format!(
                "It stopped again {} s after its launch{how}.",
                ran.as_secs()
            );
            server.note_failed_start(&ctx.log_label, error);
        }
        return Ok(true);
    }

    let next_try = server.state().down.as_ref().map(|down| down.next_try);
    if next_try.is_some_and(|at| Instant::now() < at) {
        return Ok(true);
    }
    match start(ctx, &supervised, &held) {
        Ok(()) => Ok(true),
        Err(StartError::ShuttingDown) => Ok(false),
        Err(StartError::Refused(error) | StartError::Failed(error)) => {
            server.note_failed_start(&ctx.log_label, error);
            Ok(true)
        }
    }
}

/// Stops the game server and starts it again at a co-admin's word, or starts
/// one that is down without waiting for the next try.
///
/// Blocking: the old server has time to end in order, and a start that has begun ends
/// first. The app waits 45 seconds for the answer, and this takes 30 at most. With the copy of
/// a large world before it, it can take longer, and goes on when nobody waits any more.
pub fn restart(ctx: &ServerContext) -> Result<RestartOutcome, StartError> {
    let server = &ctx.game_server;
    let launches = server.launches.load(Ordering::SeqCst);
    let supervised = Supervised::of(ctx)?;
    let held = server.hold();

    let mut was_running = supervised.is_running()?;
    if was_running && server.launches.load(Ordering::SeqCst) != launches {
        // The loop has started it since this was asked for.
        was_running = false;
    } else if let Err(error) = start(ctx, &supervised, &held) {
        if let StartError::Refused(reason) | StartError::Failed(reason) = &error {
            if !supervised.is_running()? {
                server.note_failed_start(&ctx.log_label, reason.clone());
            }
        }
        return Err(error);
    }

    let Supervised { manager, id, .. } = &supervised;
    Ok(RestartOutcome {
        restarted: true,
        pid: manager.pid(id, ProcessRole::Server).ok().flatten(),
        started_at: manager
            .started_at(id, ProcessRole::Server)
            .ok()
            .flatten()
            .map(|started| started.to_rfc3339()),
        was_running,
    })
}

/// Stops the game server, and nothing starts it again. Returns whether there
/// was one to stop.
///
/// Blocking, for as long as the server takes to end by itself, up to a limit
/// ([`ProcessManager::stop_blocking`]): a start that has begun gives up or ends first, and
/// the whole process group has ended or been killed when this returns.
pub fn stop_for_good(ctx: &ServerContext) -> Result<bool, String> {
    ctx.game_server.should_run.store(false, Ordering::SeqCst);
    // A poisoned lock is one of the faults after which the host stops its
    // server, so it must not be what leaves it running.
    let host = ctx.sync_host.lock();
    let supervised = Supervised::hosted(ctx, &host.unwrap_or_else(PoisonError::into_inner))?;
    let _held = ctx.game_server.hold();
    supervised
        .manager
        .stop_blocking(Some(ctx.sink.clone()), &supervised.id, ProcessRole::Server)
}

/// [`stop_for_good`] for every server of a host, all at the same time, so that the
/// slowest one alone decides how long the host takes to end. None of them is
/// started again from the first moment on.
///
/// Blocking. The outcomes are in the order of `servers`.
pub fn stop_all_for_good(servers: &[Arc<ServerContext>]) -> Vec<Result<bool, String>> {
    for ctx in servers {
        ctx.game_server.should_run.store(false, Ordering::SeqCst);
    }
    std::thread::scope(|scope| {
        let stopping: Vec<_> = servers
            .iter()
            .map(|ctx| scope.spawn(|| stop_for_good(ctx)))
            .collect();
        let outcomes = stopping.into_iter().map(|stopped| {
            let stopped = stopped.join();
            stopped.unwrap_or_else(|_| Err("Stopping it failed".to_string()))
        });
        outcomes.collect()
    })
}

/// Everything that starting the daemon does for its game server. `_held` shows
/// that the caller has the lock.
fn start(
    ctx: &ServerContext,
    supervised: &Supervised,
    _held: &MutexGuard<'_, ()>,
) -> Result<(), StartError> {
    let Supervised {
        manager,
        id,
        root,
        data_dir,
    } = supervised;
    let server = &ctx.game_server;
    let label = &ctx.log_label;
    server.still_wanted()?;

    // One that has just ended by itself, which the loop has not seen yet.
    if server.state().launched.is_some() && !supervised.is_running()? {
        keep_the_problem(ctx, data_dir);
    }

    // Before the stop, so that a refusal leaves a running server up.
    let settings = settings_to_start_with(ctx, root)?;
    scripts_to_start_with(manager, data_dir)?;
    let manifest = load_manifest(data_dir)?;

    manager.stop_blocking(Some(ctx.sink.clone()), id, ProcessRole::Server)?;
    server.state().launched = None;
    wait_for_game_port(server, &settings)?;
    server.still_wanted()?;
    // Once more, as the owner may have changed it during the wait: TES3MP reads
    // the cfg when it is launched, and the sync port has to ask for the same.
    let settings = settings_to_start_with(ctx, root)?;
    // As a co-admin may have chosen others.
    let mut scripts = scripts_to_start_with(manager, data_dir)?;
    let (told, port) = (manifest.tes3mp_server_port, settings.port);
    if told != port {
        log::warn!(
            "{label}tes3mp-server-default.cfg now says game port {port}, but players are told {told} \
             until the daemon is restarted or a co-admin applies"
        );
    }

    scripts.clear_left_behind(&ctx.admin_write_lock);
    server.is_preparing.store(true, Ordering::SeqCst);
    scripts.prepare(data_dir, root, || !server.should_run());
    server.is_preparing.store(false, Ordering::SeqCst);
    server.still_wanted()?;

    // An apply that ends after this finds the server up and sets it again.
    ctx.tes3mp_plugin_list_stale.store(false, Ordering::Relaxed);
    let (password, name) = (settings.password.clone(), ctx.display_name());
    let chosen = scripts.lua_folder().map(|folder| ChosenScripts {
        folder,
        output: GameOutput::new(Some(&password)),
    });
    set_hosting_password_and_name(&ctx.sync_host, id, password, name)?;
    server.state().started_with = Some(settings);
    let (sink, manager) = (ctx.sink.clone(), Arc::clone(manager));
    let required = &manifest.required_data_files;
    server.state().scripts = StartedWithScripts {
        set: scripts.number(),
        recipes: scripts.recipes(),
        output: chosen.as_ref().map(|chosen| chosen.output.clone()),
    };
    if required.is_empty() {
        // One from before manifests carried the list.
        launch_tes3mp_server(sink, manager, id, root, data_dir, chosen.as_ref())?;
    } else {
        launch_tes3mp_server_requiring(sink, manager, id, root, required, chosen.as_ref())?;
    }
    server.note_launch();
    scripts.note();
    log::info!("{label}TES3MP dedicated server launched for instance \"{id}\" on port {port}");
    Ok(())
}

/// What the server's cfg says now, if a server may be started with it.
fn settings_to_start_with(
    ctx: &ServerContext,
    root: &Path,
) -> Result<Tes3mpServerSettings, StartError> {
    let settings = read_tes3mp_server_settings(&instance_tes3mp_dir(root)).map_err(|error| {
        StartError::Refused(format!("{error} Only the host's owner can change this."))
    })?;
    require_server_password(ctx.open_servers_allowed, &settings.password)
        .map_err(|error| StartError::Refused(format!("{error} Set one in its settings.")))?;
    Ok(settings)
}

/// Keeps for co-admins which script stopped the game, which has ended without being asked to.
fn keep_the_problem(ctx: &ServerContext, data_dir: &Path) {
    /// How long the last lines of a game that is gone may take to arrive.
    const PATIENCE: Duration = Duration::from_secs(2);

    // Each game has one end.
    let StartedWithScripts {
        set,
        recipes,
        output,
    } = std::mem::take(&mut ctx.game_server.state().scripts);
    let recipes: Vec<_> = recipes.iter().collect();
    let problem = output.and_then(|output| output.what_stopped_it(&recipes, PATIENCE));
    let Some(problem) = problem else {
        return;
    };
    let label = &ctx.log_label;
    log::error!(
        "{label}The server script {} stopped the game",
        problem.script
    );
    if let Err(error) = keep_problem(data_dir, set, problem) {
        log::error!("{label}{error}");
    }
    if let Err(error) = Sets::of(data_dir).note_that_it_stopped_the_game(set) {
        log::error!("{label}Cannot note that these scripts stopped the game: {error}");
    }
}

/// The server scripts that co-admins have chosen, if a server may be started with them.
fn scripts_to_start_with(
    manager: &ProcessManager,
    data_dir: &Path,
) -> Result<StartWith, StartError> {
    let scripts = StartWith::the_current_set(data_dir).map_err(StartError::Refused)?;
    match manager.fence().why_not() {
        Some(why) if scripts.lua_folder().is_some() => Err(StartError::Refused(format!(
            "It has server scripts, which run only in a fence. {why} Without its scripts it can \
             start."
        ))),
        _ => Ok(scripts),
    }
}

/// TES3MP itself only exits when its port is taken, and says why in its own log.
fn wait_for_game_port(
    server: &GameServer,
    settings: &Tes3mpServerSettings,
) -> Result<(), StartError> {
    let port = settings.port;
    let deadline = Instant::now() + server.pauses.port;
    loop {
        if !game_port_is_taken(settings) {
            return Ok(());
        }
        server.still_wanted()?;
        if Instant::now() >= deadline {
            return Err(StartError::Failed(format!(
                "Another program on the host uses its game port, UDP {port}."
            )));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Any other error than that it is taken is left for TES3MP to run into.
fn game_port_is_taken(settings: &Tes3mpServerSettings) -> bool {
    let address: IpAddr = settings
        .local_address
        .parse()
        .unwrap_or(Ipv4Addr::UNSPECIFIED.into());
    UdpSocket::bind((address, settings.port))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::AddrInUse)
}
