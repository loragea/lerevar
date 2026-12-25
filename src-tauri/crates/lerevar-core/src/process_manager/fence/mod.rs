//! The fence round a game server on a headless Linux host.
//!
//! Server scripts are programs: TES3MP lets them open any library and so call anything
//! that the user of the daemon may call. A game server that players reach from the internet
//! should also be able to touch as little as possible. So the daemon starts it with
//! `bwrap`, from the package bubblewrap, in namespaces of its own: it sees the programs of
//! the system and its own TES3MP folder ([`view`]), can write its world and its logs, and
//! has the network of the host. A filter of system calls ([`filter`]) leaves it only UDP and
//! keeps it from making namespaces itself.
//!
//! What the fence does not stop is in `docs/headless-hosting.md`.
//!
//! [`Fence::try_out`] finds out whether that works on this host, once. Where it does not, or
//! the owner wants none, servers run without, and [`Fence::why_not`] has the sentence that
//! says why. Once it has worked, no server is started without it.

#[cfg(target_os = "linux")]
mod bwrap;
#[cfg(not(target_os = "linux"))]
#[path = "no_bwrap.rs"]
mod bwrap;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod filter;
mod settings;
#[cfg(target_os = "linux")]
mod view;

use std::path::{Path, PathBuf};
use std::process::Command;

pub use settings::{parse_game_server_fence, FenceSettings};

/// For `/tmp` and for `/dev/shm`, 64 MiB each.
#[cfg(target_os = "linux")]
const SCRATCH_BYTES: &str = "67108864";

/// What a trial start has in the place of what belongs to the real server.
pub(crate) struct TrialFolders {
    /// For `server/data`.
    pub data: PathBuf,
    /// For `profile/`.
    pub profile: PathBuf,
    /// For `tes3mp-server-default.cfg`.
    pub cfg: PathBuf,
}

/// A game server that is to be started.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Running<'a> {
    instance_root: &'a Path,
    exe: &'a Path,
    scripts: Option<&'a Path>,
    trial: Option<&'a TrialFolders>,
}

/// Whether the game servers of this process run in a fence. Without [`Fence::try_out`] they
/// do not, as on the desktop.
#[derive(Debug, Clone)]
pub struct Fence(State);

#[derive(Debug, Clone)]
enum State {
    Up {
        settings: FenceSettings,
        bwrap: PathBuf,
        /// Whether this `bwrap` can limit how much is written to memory.
        limits: bool,
    },
    No {
        why: String,
        /// As the owner of the host wants it.
        wanted: bool,
    },
}

/// What a program gets that is no game server and still reads what strangers wrote.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tool<'a> {
    /// The one folder that it is about, where it is started.
    pub folder: &'a Path,
    /// Whether it may change what is in there.
    pub writes: bool,
    /// What else it may read.
    pub reads: &'a [&'a Path],
    /// The network of the host, TCP and the names of hosts included, or none at all.
    pub network: bool,
}

impl Default for Fence {
    fn default() -> Self {
        Self::no("Only the game servers of lerevar-host run in a fence.")
    }
}

impl Fence {
    fn no(why: impl Into<String>) -> Self {
        Self(State::No {
            why: why.into(),
            wanted: false,
        })
    }

    /// Why game servers run without a fence, in words for the owner of the host, or `None`
    /// when they run in one.
    pub fn why_not(&self) -> Option<&str> {
        match &self.0 {
            State::Up { .. } => None,
            State::No { why, .. } => Some(why),
        }
    }

    /// Whether there is none because the owner of the host has said so.
    pub fn is_unwanted(&self) -> bool {
        matches!(self.0, State::No { wanted: true, .. })
    }

    /// What the owner has opened, in words. `None` for a fence that is as closed as it can
    /// be, and for none.
    pub fn openings(&self) -> Option<String> {
        let State::Up { settings, .. } = &self.0 else {
            return None;
        };
        let folders = settings.write.iter();
        let mut open: Vec<_> = folders.map(|path| path.display().to_string()).collect();
        if settings.tcp {
            open.push("TCP".to_string());
        }
        (!open.is_empty()).then(|| open.join(", "))
    }

    /// Runs a program in the fence that `settings` ask for, to see whether it can be had.
    /// Blocking, for a moment, and for a few seconds at most.
    pub fn try_out(settings: Option<FenceSettings>) -> Self {
        let Some(settings) = settings else {
            return Self(State::No {
                why: "The owner of this host has turned the fence round its game servers off, \
                      with \"gameServerFence\": false in the config."
                    .to_string(),
                wanted: true,
            });
        };
        match bwrap::try_out(&settings) {
            Ok((bwrap, limits)) => Self(State::Up {
                settings,
                bwrap,
                limits,
            }),
            Err(why) => Self::no(why),
        }
    }

    /// The command that runs `exe`, the program of the server in `instance_root`, in the
    /// fence. `None` when servers run without. An error is no reason to do without.
    ///
    /// `scripts` is the folder of the server scripts that co-admins chose. They run in the
    /// fence or not at all.
    pub(super) fn around(
        &self,
        instance_root: &Path,
        exe: &Path,
        scripts: Option<&Path>,
    ) -> Result<Option<Command>, String> {
        let running = Running {
            instance_root,
            exe,
            scripts,
            trial: None,
        };
        match (&self.0, scripts) {
            (State::No { why, .. }, Some(_)) => Err(why.clone()),
            (State::No { .. }, None) => Ok(None),
            _ => self.command(&running).map(Some),
        }
    }

    /// The same for a server that is only to show whether it starts with `scripts`. It has
    /// no network, sees `own` where it would write, and writes nothing else, not even where
    /// the owner has opened the fence.
    pub(super) fn for_trial(
        &self,
        instance_root: &Path,
        exe: &Path,
        scripts: &Path,
        own: &TrialFolders,
    ) -> Result<Command, String> {
        self.command(&Running {
            instance_root,
            exe,
            scripts: Some(scripts),
            trial: Some(own),
        })
    }

    fn command(&self, running: &Running) -> Result<Command, String> {
        match &self.0 {
            State::Up {
                settings,
                bwrap: program,
                limits,
            } => bwrap::around(program, *limits, settings, running),
            State::No { why, .. } => Err(why.clone()),
        }
    }

    /// The command that runs `program`, which is in `/usr`, in a fence of its own kind. An
    /// error where there is no fence. It ends with the thread that starts it.
    pub(crate) fn around_a_tool(&self, program: &Path, tool: &Tool) -> Result<Command, String> {
        match &self.0 {
            State::Up { bwrap, limits, .. } => bwrap::around_a_tool(bwrap, *limits, program, tool),
            State::No { why, .. } => Err(why.clone()),
        }
    }

    /// The links in the server's TES3MP folder that lead to something which the game does
    /// not see in the fence. Its owner may have put them there before there was one.
    /// An error when the server cannot be started in the fence at all.
    pub fn dead_links(&self, instance_root: &Path) -> Result<Vec<PathBuf>, String> {
        match &self.0 {
            State::Up { settings, .. } => bwrap::dead_links(settings, instance_root),
            State::No { .. } => Ok(Vec::new()),
        }
    }
}
