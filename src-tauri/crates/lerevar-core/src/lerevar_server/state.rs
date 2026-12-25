use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::admin::UploadLimits;
use crate::game_server::GameServer;
use crate::hosted_servers::read_server_list;
use crate::process_manager::ProcessManager;
use crate::reporter::{EventSink, NullEventSink};
use crate::server_scripts::sources::ScriptSources;
use crate::server_scripts::ApprovedScripts;
use crate::sync_host::{SharedHostingManifestCache, SharedSyncHost};

/// What the embedded HTTP server can reach.
///
/// The two sync fields are all the player-facing routes need. The two below
/// them are what `/admin` adds, and both are optional in practice: an
/// embedder that supplies neither (the desktop app) still serves `/admin`
/// correctly, it just logs audit lines nowhere and reports the TES3MP
/// server's state as unknown.
#[derive(Clone)]
pub struct ServerContext {
    pub sync_host: SharedSyncHost,
    pub manifest_cache: SharedHostingManifestCache,
    /// Where `/admin` audit lines go. `NullEventSink` unless the embedder
    /// supplies its own — the daemon passes the sink that reaches journald.
    pub sink: Arc<dyn EventSink>,
    /// The process manager supervising this host's TES3MP dedicated server,
    /// when the embedder has one. `GET /admin/status` reports
    /// `tes3mpServerRunning: null` without it.
    pub process_manager: Option<Arc<ProcessManager>>,
    /// Serializes every write under `/admin`. The staging routes wait for
    /// it (two uploads must not read and write `pending.json` over each
    /// other); apply takes it *without* waiting and answers 409 when it is
    /// held, because an apply rewrites `data/` and hashes the whole tree and
    /// a queued second one is never what the caller wanted.
    pub admin_write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Whether a running TES3MP server is enforcing a plugin list older than
    /// the served manifest. Set by an apply that finds the game server up
    /// (apply deliberately does not restart it), cleared by every start of the
    /// server. Read by `GET /admin/status`.
    pub tes3mp_plugin_list_stale: Arc<AtomicBool>,
    /// Whether the TES3MP dedicated server should run, and since when it does
    /// not. With an embedder that never calls [`GameServer::mark_supervising`],
    /// which is the desktop app and a `--sync-only` daemon, `POST
    /// /admin/restart` answers `409`.
    pub game_server: Arc<GameServer>,
    /// The owner's `allow_servers_without_password`. A start reads the server's
    /// cfg anew and must not start an open server that the owner did not allow.
    pub open_servers_allowed: bool,
    /// How much of the disk co-admins can fill.
    pub upload_limits: UploadLimits,
    /// The `admins.json` that says who the co-admins are. Without one it is the
    /// file of whatever instance is hosted, as in the desktop app, where that
    /// changes.
    pub admins_file: Option<PathBuf>,
    /// Its word in the address, and `None` for the first server of a host.
    pub name: Option<String>,
    /// The list that says what this server is called. `None` for one that is called what
    /// its manifest says, as the first server of a host.
    pub listed_in: Option<PathBuf>,
    /// Set once the server has been removed. Whoever waited for
    /// [`Self::admin_write_lock`] meanwhile must not write to its folder any more.
    pub gone: Arc<AtomicBool>,
    /// The host's copies of the script repositories that its owner has approved. `None` where
    /// no server takes scripts, as in the desktop app.
    pub approved_scripts: Option<Arc<dyn ApprovedScripts>>,
    /// The same copies, for the routes of the whole host. The first server alone has them.
    pub script_sources: Option<Arc<ScriptSources>>,
    /// What this server's lines in the log begin with: `[friday] `, and nothing
    /// for the first server of a host.
    pub log_label: String,
}

impl ServerContext {
    /// The player-facing context: no audit sink, no process manager.
    pub fn new(sync_host: SharedSyncHost, manifest_cache: SharedHostingManifestCache) -> Arc<Self> {
        Self::builder(sync_host, manifest_cache).shared()
    }

    /// Same defaults as [`ServerContext::new`], unwrapped so an embedder can
    /// add the `/admin` services before sharing it.
    pub fn builder(sync_host: SharedSyncHost, manifest_cache: SharedHostingManifestCache) -> Self {
        Self {
            sync_host,
            manifest_cache,
            sink: Arc::new(NullEventSink),
            process_manager: None,
            admin_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            tes3mp_plugin_list_stale: Arc::new(AtomicBool::new(false)),
            game_server: Arc::new(GameServer::default()),
            open_servers_allowed: false,
            upload_limits: UploadLimits::default(),
            admins_file: None,
            name: None,
            listed_in: None,
            gone: Arc::new(AtomicBool::new(false)),
            approved_scripts: None,
            script_sources: None,
            log_label: String::new(),
        }
    }

    pub fn with_open_servers_allowed(mut self, allowed: bool) -> Self {
        self.open_servers_allowed = allowed;
        self
    }

    pub fn with_upload_limits(mut self, limits: UploadLimits) -> Self {
        self.upload_limits = limits;
        self
    }

    pub fn with_admins_file(mut self, admins_file: PathBuf) -> Self {
        self.admins_file = Some(admins_file);
        self
    }

    /// Has the log name this server, which is not the only one of its host.
    pub fn with_name(mut self, name: &str) -> Self {
        self.log_label = log_label(name);
        self.name = Some(name.to_string());
        self
    }

    /// Has players told this name, whatever the manifest says, and from the next start of
    /// the game on what the list says then.
    pub fn with_display_name(mut self, display_name: &str, listed_in: PathBuf) -> Self {
        self.listed_in = Some(listed_in);
        if let Ok(mut host) = self.sync_host.lock() {
            host.hosting_name = Some(display_name.to_string());
        }
        self
    }

    /// What the server is called from the next start of its game on: what the list says
    /// now, or what players are told already where it says nothing.
    pub(crate) fn display_name(&self) -> Option<String> {
        let records = read_server_list(self.listed_in.as_ref()?).ok().flatten();
        let mut records = records.unwrap_or_default().into_iter();
        let listed = records.find(|record| Some(&record.name) == self.name.as_ref());
        listed.map(|record| record.display_name).or_else(|| {
            let host = self.sync_host.lock();
            host.ok().and_then(|host| host.hosting_name.clone())
        })
    }

    pub fn with_sink(mut self, sink: Arc<dyn EventSink>) -> Self {
        self.sink = sink;
        self
    }

    pub fn with_process_manager(mut self, process_manager: Arc<ProcessManager>) -> Self {
        self.process_manager = Some(process_manager);
        self
    }

    pub fn with_game_server(mut self, game_server: GameServer) -> Self {
        self.game_server = Arc::new(game_server);
        self
    }

    pub fn with_approved_scripts(mut self, scripts: Arc<dyn ApprovedScripts>) -> Self {
        self.approved_scripts = Some(scripts);
        self
    }

    /// For the first server of a host, whose address has the routes of the sources.
    pub fn with_script_sources(mut self, sources: Arc<ScriptSources>) -> Self {
        self.script_sources = Some(sources.clone());
        self.with_approved_scripts(sources)
    }

    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub fn shared(self) -> Arc<Self> {
        Arc::new(self)
    }
}

/// See [`ServerContext::log_label`].
pub fn log_label(name: &str) -> String {
    format!("[{name}] ")
}
