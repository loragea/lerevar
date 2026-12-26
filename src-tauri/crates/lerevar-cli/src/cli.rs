//! The command line: `lerevar-cli sync …`, `lerevar-cli admin …`, and the
//! one-shot `lerevar-cli runtime-check …`.
//!
//! Two surfaces in one binary because they are the same person's two jobs on a
//! headless machine — pull the host's mod list as a player, push one as a
//! co-admin — and because the player-side driver was already a rig tool that
//! wanted a home (`docs/headless-hosting.md` covers the admin side).
//!
//! The `sync` flags are a contract: a test rig drives them, so they are the
//! flags the `lerevar-core` example this graduated from accepted, unchanged.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "lerevar-cli", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Sync one *synced* instance from its host, headless, and optionally
    /// launch its TES3MP client afterwards. Prints every core event as one
    /// JSON line on stdout.
    Sync(SyncArgs),

    /// Drive a headless host's `/admin` routes as a co-admin.
    Admin(AdminCommand),

    /// Report whether an installed TES3MP runtime can actually start on this
    /// machine, naming the packages to install when it cannot. Exits 1 when
    /// the runtime cannot start.
    RuntimeCheck(RuntimeCheckArgs),
}

#[derive(Args, Debug)]
pub struct RuntimeCheckArgs {
    /// The runtime directory to check — an instance's `tes3mp/`, or any
    /// unpacked TES3MP tarball.
    #[arg(value_name = "INSTALL-DIR")]
    pub install_dir: PathBuf,
}

/// Exactly the flags the `sync_client` example took, so a rig switching to
/// this binary changes only the program name and the `sync` word.
#[derive(Args, Debug)]
pub struct SyncArgs {
    /// The `config.json` the desktop app writes (or a hand-written one).
    #[arg(long, value_name = "PATH")]
    pub config: PathBuf,

    /// Which synced instance to sync, matched by id first then name.
    #[arg(long, value_name = "ID-OR-NAME")]
    pub instance: String,

    /// Install the instance's configured TES3MP runtime into
    /// `<instance>/tes3mp/` before syncing, when that directory does not
    /// already hold a complete one.
    #[arg(long)]
    pub install_runtime: bool,

    /// Re-download every file instead of resuming from the sync state.
    #[arg(long)]
    pub force: bool,

    /// After a valid sync, launch the instance's TES3MP client and block
    /// until it exits or this process gets SIGTERM/SIGINT.
    #[arg(long)]
    pub launch: bool,

    /// First write the OpenMW scaffold from this Morrowind `Data
    /// Files` directory, exactly like the app's onboarding.
    #[arg(long, value_name = "DATA FILES")]
    pub onboard: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct AdminCommand {
    #[command(flatten)]
    pub options: AdminOptions,

    #[command(subcommand)]
    pub action: AdminAction,
}

/// Where to send the request and who to send it as. Global, so they may be
/// written before or after the subcommand.
#[derive(Args, Debug, Default)]
pub struct AdminOptions {
    /// The host: a hostname or IP (combined with `--port`), or a full
    /// `http(s)://` URL, which then carries its own port. Resolved by the
    /// same rule the desktop app's connection form uses.
    #[arg(long, global = true, value_name = "ADDRESS")]
    pub host: Option<String>,

    /// Sync port, for a bare hostname or IP. Ignored for a URL host.
    #[arg(long, global = true, value_name = "PORT", default_value_t = 25567)]
    pub port: u16,

    /// The server that the command is for, on a host with more than one: the
    /// word it has in the address. Without it, the server at the address itself.
    #[arg(long, global = true, value_name = "NAME")]
    pub server: Option<String>,

    /// The co-admin token. Prefer `--token-file` or `LEREVAR_ADMIN_TOKEN`:
    /// an argument is visible in the process list.
    #[arg(long, global = true, value_name = "TOKEN")]
    pub token: Option<String>,

    /// A file holding the token, as `lerevar-host admin add ada > ada.token`
    /// writes it.
    #[arg(long, global = true, value_name = "PATH")]
    pub token_file: Option<PathBuf>,

    /// Print the server's response body verbatim instead of a summary.
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Subcommand, Debug)]
pub enum AdminAction {
    /// What the host is hosting, how old its manifest is, and what is staged.
    Status,

    /// Stage a package: upload an archive (`.zip`, `.7z`, `.rar` or `.tar.gz`),
    /// which apply then installs into `data/`.
    Upload {
        /// The archive to send. Streamed, never read into memory. Of a `.7z` or
        /// `.rar` a `.zip` is made first, which can need as much room on this
        /// disk as the unpacked mod, and 4 GiB at most.
        archive: PathBuf,

        /// Package directory name on the host. Defaults to the archive's
        /// file name without its extension.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },

    /// Drop a staged upload, or mark a package in `data/` for deletion at
    /// apply.
    Remove {
        /// Package name, as `status` lists it.
        name: String,
    },

    /// Read or stage the load-order document.
    LoadOrder {
        #[command(subcommand)]
        action: LoadOrderAction,
    },

    /// Enable a package in the staged load order.
    Enable {
        /// Package name, entry name, or entry id.
        name: String,
    },

    /// Disable a package in the staged load order.
    Disable {
        /// Package name, entry name, or entry id.
        name: String,
    },

    /// Move the named packages to the front of the load order, in the order
    /// given. Everything else keeps its relative order behind them.
    Order {
        /// Package names, highest priority first.
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
    },

    /// Publish the staged changes: install, remove, save the load order,
    /// rebuild the manifest. Players pick it up on their next sync.
    Apply,

    /// Throw the staged changes away.
    Discard,

    /// Link to the web page where players can download this server's TES3MP.
    /// `status` shows the link that is set.
    DownloadPage {
        #[command(subcommand)]
        action: DownloadPageAction,
    },

    /// Show a server's display name, player limit, whether it has a password and whether it
    /// is listed publicly.
    ///
    /// `set` changes them. --server says which server, on a host with more than one.
    Settings {
        #[command(subcommand)]
        action: Option<SettingsAction>,
    },

    /// Show a server's scripts, which change how the game plays.
    ///
    /// The owner of the host decides where scripts may come from. `available` lists what
    /// there is, `add` adds one with all that it needs. The host tries every change in a
    /// server of its own first, so nothing that fails there reaches the players. It counts
    /// from the next start of the game on, which `lerevar-cli admin restart` brings about.
    ///
    /// If the game stops because of a script, this says which one it was. --server says which
    /// server, on a host with more than one.
    Scripts {
        #[command(subcommand)]
        action: Option<ScriptsAction>,
    },

    /// List, make, remove, restore and delete the servers of the host.
    Server {
        #[command(subcommand)]
        action: ServerAction,
    },

    /// Restart the host's TES3MP dedicated server so an applied plugin list
    /// takes effect. Kicks everyone connected.
    Restart {
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SettingsAction {
    /// Change one or more of them. What is not named stays as it is.
    ///
    /// It is in force from the next start of the game on. Until then players need the old
    /// password, and `lerevar-cli admin restart` starts it anew.
    Set {
        /// What players see the server called. The name of the first server is its
        /// owner's to change.
        #[arg(long, value_name = "TEXT")]
        display_name: Option<String>,

        /// How many can play at once.
        #[arg(long, value_name = "N")]
        max_players: Option<u32>,

        /// The file with the new password in it, and nothing else.
        #[arg(long, value_name = "PATH", conflicts_with = "password_from_env")]
        password_file: Option<PathBuf>,

        /// Take the new password from LEREVAR_SERVER_PASSWORD, which is not looked at
        /// without this.
        #[arg(long)]
        password_from_env: bool,

        /// Whether TES3MP's server browser shows the server, where strangers see it.
        #[arg(long, value_name = "true|false")]
        listed: Option<bool>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ScriptsAction {
    /// The scripts that can be added, what they do and what they bring along.
    Available {
        /// Have the host look at one address for scripts that Lerevar does not know. This
        /// takes it some seconds.
        #[arg(long, value_name = "ADDRESS")]
        source: Option<String>,
    },

    /// Add a script and what it needs, or change to another version of it.
    ///
    /// The game goes on with the scripts that it was started with until it is restarted.
    Add {
        /// Its name, as `scripts available` shows it.
        name: String,

        /// Another version than the one that `scripts available` shows: a tag, or the first
        /// letters of a commit.
        #[arg(long, value_name = "TAG OR COMMIT")]
        version: Option<String>,

        /// The address that it comes from, if two have a script of this name or Lerevar does
        /// not know it.
        #[arg(long, value_name = "ADDRESS")]
        source: Option<String>,

        /// The file that is the script, as `scripts available --source` shows it.
        #[arg(long, value_name = "FILE", requires = "source")]
        file: Option<String>,

        /// The line with `require` from its description, if the host asks which one loads it.
        #[arg(long, value_name = "LINE", requires = "source")]
        line: Option<String>,

        /// The other scripts that it needs, with commas between them, if the host asks for
        /// them. "" is none.
        #[arg(long, value_name = "NAMES", requires = "source")]
        needs: Option<String>,
    },

    /// Take a script out, with all that does not work without it.
    ///
    /// What it has done to the world stays, and so do the files that it has written.
    Remove {
        /// Its name, as `scripts` shows it.
        #[arg(required_unless_present = "all")]
        name: Option<String>,

        /// Take out all of them. This works on a host that runs no scripts any more too,
        /// where the server does not start as long as it has any.
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },

    /// Go back to an earlier choice of scripts, with the settings from then.
    ///
    /// What scripts have done to the world stays.
    Back {
        /// The number of the choice, as `scripts` shows it. Without a number it is the
        /// last one before this with which no script stopped the game.
        set: Option<u32>,
    },

    /// Show what can be set in a script. `set` changes it.
    Settings {
        /// Its name, as `scripts` shows it.
        name: String,

        #[command(subcommand)]
        action: Option<ScriptSettingsAction>,
    },

    /// Put the message away that says which script stopped the game.
    Dismiss,
}

#[derive(Subcommand, Debug)]
pub enum ScriptSettingsAction {
    /// Change one or more settings. What is not named stays as it is.
    Set {
        /// The key as `scripts settings <name>` shows it, "=" and the new value. Put it in
        /// quotes if there is a blank in it.
        #[arg(required = true, num_args = 1.., value_name = "KEY=VALUE")]
        values: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ServerAction {
    /// Every server of the host, its address and how it is doing.
    List,

    /// Make a server and start it, with the TES3MP of one that runs, and its mods.
    ///
    /// Its password is read from --password-file or from LEREVAR_SERVER_PASSWORD.
    Add {
        /// Its word in the address: 1 to 32 of a-z, 0-9 and "-". It never changes.
        name: String,

        /// What players see it called.
        #[arg(long, value_name = "TEXT")]
        display_name: String,

        /// The file with its password in it, and nothing else.
        #[arg(long, value_name = "PATH")]
        password_file: Option<PathBuf>,

        /// How many can play at once. As many as on the server that it is made from,
        /// without this.
        #[arg(long, value_name = "N")]
        max_players: Option<u32>,

        /// The server that it is made from. The first, without this.
        #[arg(long, value_name = "NAME")]
        copy_of: Option<String>,

        /// Begin without mods.
        #[arg(long)]
        without_mods: bool,
    },

    /// Stop a server. Players cannot get in any more, and nothing is deleted.
    Remove {
        /// Its word in the address, as `server list` shows it.
        name: String,

        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },

    /// Start a server again that was removed or could not be started.
    Restore {
        /// Its word in the address, as `server list` shows it.
        name: String,
    },

    /// Delete a removed server for good, its world too, which frees its name and
    /// its game port. The host allows it 30 days after the removal, or at once for
    /// a server that was made the same day.
    Purge {
        /// Its word in the address, as `server list` shows it.
        name: String,

        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DownloadPageAction {
    /// Set the link. Players see it from their next sync on, without an apply.
    Set {
        /// The page's address, which starts with `https://`.
        address: String,
    },

    /// Remove the link.
    Remove,
}

#[derive(Subcommand, Debug)]
pub enum LoadOrderAction {
    /// Print the load-order document.
    Get {
        /// Print the staged document waiting for apply instead of the one on
        /// disk. Fails when nothing is staged.
        #[arg(long)]
        pending: bool,
    },

    /// Stage a load-order document read from a file.
    Set {
        /// A JSON file in the same shape `load-order get` prints.
        file: PathBuf,
    },
}
